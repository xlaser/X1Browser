//! 状态面板：以同一有效快照驱动总览、趋势、构成和数值进程排行。
//!
//! WKWebView 没有公开的单页内存接口：用私有 `_webProcessIdentifier` 获取每个
//! 标签页的 WebContent PID，优先读取 phys_footprint，失败时退回 RSS。共享的
//! WebContent 进程只计一次；读取失败不会用零填充，也不会追加趋势样本。

#[path = "stats/chart.rs"]
mod chart;
#[path = "stats/model.rs"]
mod model;
#[path = "stats/view.rs"]
mod view;

pub use chart::TrendRange;
pub use model::ProcessSort;

use crate::shell::with_shell;
use model::{
    aggregate_snapshot, CollectError, DashboardState, KernelProcess, MemoryReading, MemorySource,
    MemorySourceSummary, ProcessCategory, ProcessFilter, ProcessFlavor, RawTab, StatsSnapshot,
};
use objc2::rc::Retained;
use objc2::runtime::{Bool, MessageReceiver};
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::NSView;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime};

// ============ 进程内存 ============

/// 进程的实际内存（phys_footprint，与「活动监视器」的内存列一致）。
fn footprint(pid: i32) -> Option<u64> {
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            &mut info as *mut libc::rusage_info_v4 as *mut libc::rusage_info_t,
        )
    };
    if result == 0 {
        Some(info.ri_phys_footprint)
    } else {
        None
    }
}

/// 老系统/权限不足时退回 RSS。
fn rss(pid: i32) -> Option<u64> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    let result = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            &mut info as *mut libc::proc_taskinfo as *mut _,
            size,
        )
    };
    if result == size {
        Some(info.pti_resident_size)
    } else {
        None
    }
}

fn mem(pid: i32) -> Option<MemoryReading> {
    footprint(pid)
        .map(|bytes| MemoryReading {
            bytes,
            source: MemorySource::PhysFootprint,
        })
        .or_else(|| {
            rss(pid).map(|bytes| MemoryReading {
                bytes,
                source: MemorySource::Rss,
            })
        })
}

/// 标签页的 WebContent 进程 PID（私有接口，用 respondsToSelector 防护）。
fn tab_pid(webview: &objc2_web_kit::WKWebView) -> Option<i32> {
    proc_id(webview, sel!(_webProcessIdentifier))
}

/// 读取 WKWebView 的私有进程 PID（GPU / 网络 / 模型等）。
fn proc_id(webview: &objc2_web_kit::WKWebView, selector: objc2::runtime::Sel) -> Option<i32> {
    unsafe {
        let responds: Bool = msg_send![webview, respondsToSelector: selector];
        if !responds.as_bool() {
            return None;
        }
        // 选择器是运行时变量，不能用 msg_send! 的固定选择器语法。
        let pid: i32 = MessageReceiver::send_message(webview, selector, ());
        (pid > 0).then_some(pid)
    }
}

pub fn try_memory_pressure_level() -> Option<i32> {
    let mut value = 1;
    let mut len = std::mem::size_of::<i32>();
    let result = unsafe {
        libc::sysctlbyname(
            b"kern.memorystatus_vm_pressure_level\0".as_ptr() as *const _,
            &mut value as *mut _ as *mut _,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0).then_some(value)
}

/// 休眠逻辑原有的读取失败回退保持不变。
pub fn memory_pressure_level() -> i32 {
    try_memory_pressure_level().unwrap_or(1)
}

/// 所有标签页 WebContent 进程的内存合计（共享进程只算一次）。
/// 该入口仍供休眠预算使用；读取失败按零计入此处的旧预算语义，不写仪表盘状态。
pub fn page_memory_total() -> u64 {
    let mut seen = HashSet::new();
    let mut total = 0u64;
    with_shell(|sh| {
        for tab in sh.tabs.borrow().iter() {
            if let Some(webview) = tab.webview() {
                if let Some(pid) = tab_pid(&webview) {
                    if seen.insert(pid) {
                        total += mem(pid).map(|reading| reading.bytes).unwrap_or(0);
                    }
                }
            }
        }
    });
    total
}

fn collect_snapshot() -> Result<StatsSnapshot, CollectError> {
    // 一次遍历标签：保存完整标题供绘制截断和后续提示使用；休眠标签没有 PID，
    // 不加入读取集合。辅助进程只从首个仍存在的 WebView 查询。
    let (tabs, auxiliary) = with_shell(|sh| {
        let mut tabs = Vec::new();
        let mut auxiliary = Vec::new();
        let mut found_webview = false;
        for (index, tab) in sh.tabs.borrow().iter().enumerate() {
            let title = {
                let title = tab.title.borrow();
                if title.is_empty() {
                    format!("标签 {}", index + 1)
                } else {
                    title.clone()
                }
            };
            let webview = tab.webview();
            let pid = webview.as_ref().and_then(|view| tab_pid(view));
            tabs.push(RawTab { title, pid });
            if !found_webview {
                if let Some(webview) = webview {
                    found_webview = true;
                    for (selector, flavor) in [
                        (sel!(_gpuProcessIdentifier), ProcessFlavor::Gpu),
                        (sel!(_networkProcessIdentifier), ProcessFlavor::Network),
                        (sel!(_modelProcessIdentifier), ProcessFlavor::Model),
                    ] {
                        if let Some(pid) = proc_id(&webview, selector) {
                            auxiliary.push(KernelProcess { pid, flavor });
                        }
                    }
                }
            }
        }
        (tabs, auxiliary)
    })
    .unwrap_or_default();

    let self_pid = unsafe { libc::getpid() } as i32;
    let mut kernel = vec![KernelProcess {
        pid: self_pid,
        flavor: ProcessFlavor::Browser,
    }];
    kernel.extend(auxiliary);
    let mut seen_kernel = HashSet::new();
    kernel.retain(|process| seen_kernel.insert(process.pid));

    // 内核与网页 PID 取并集，每个 PID 最多读取一次。缺失项留给聚合器报告，
    // 以便精确返回 MissingReading(pid)，而不是制造一个虚假的零值快照。
    let required: HashSet<i32> = kernel
        .iter()
        .map(|process| process.pid)
        .chain(tabs.iter().filter_map(|tab| tab.pid))
        .collect();
    let mut readings = HashMap::new();
    for pid in required {
        if let Some(reading) = mem(pid) {
            readings.insert(pid, reading);
        }
    }
    aggregate_snapshot(
        SystemTime::now(),
        kernel,
        tabs,
        &readings,
        try_memory_pressure_level(),
    )
}

// ============ 状态与视图 ============

fn due_at(last: Option<Duration>, elapsed: Duration, visible: bool) -> bool {
    let interval = if visible {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(10)
    };
    match last {
        Some(last) => elapsed.saturating_sub(last) >= interval,
        None => elapsed >= Duration::from_secs(10),
    }
}

struct SamplingSchedule {
    started_at: Instant,
    last_elapsed: Option<Duration>,
}

impl SamplingSchedule {
    fn new() -> Self {
        Self {
            started_at: Instant::now(),
            last_elapsed: None,
        }
    }
}

/// 诊断计数：`batches` 是可见采样批次；其余是各区段实际发出的重绘请求数。
#[derive(Clone, Copy, Default)]
struct RedrawCounters {
    batches: u64,
    summary_trend: u64,
    composition: u64,
    processes: u64,
    /// 进程区收到的全部重绘请求，含交互触发的那部分。
    process_requests: u64,
}

/// 每窗一份状态面板实例与采样状态（多窗口抽屉互不抢视图/状态）
struct StatsPanel {
    stats: RefCell<DashboardState>,
    window: RefCell<Option<view::StatsContent>>,
    schedule: RefCell<SamplingSchedule>,
    counters: Cell<RedrawCounters>,
    /// 屏幕上最后一次呈现所依据的快照。关闭期间的采样不更新它：下次可见时要和
    /// 「画面上已有的内容」比较，而不是和最后一次采样比较。
    presented: RefCell<Option<StatsSnapshot>>,
}
impl Default for StatsPanel {
    fn default() -> Self {
        StatsPanel {
            stats: RefCell::new(DashboardState::default()),
            window: RefCell::new(None),
            schedule: RefCell::new(SamplingSchedule::new()),
            counters: Cell::new(RedrawCounters::default()),
            presented: RefCell::new(None),
        }
    }
}
thread_local! {
    static PANELS: RefCell<std::collections::HashMap<u64, std::rc::Rc<StatsPanel>>> =
        RefCell::new(std::collections::HashMap::new());
    static STATS_CTX: Cell<u64> = const { Cell::new(0) };
}
fn ctx_win() -> u64 { STATS_CTX.with(|c| c.get()) }
pub fn set_context(win: u64) { STATS_CTX.with(|c| c.set(win)); }
fn active_win() -> u64 { crate::shell::with_shell(|sh| sh.id).unwrap_or(0) }
fn with_cur<R>(f: impl FnOnce(&StatsPanel) -> R) -> R {
    let rc = PANELS.with(|m| {
        let mut m = m.borrow_mut();
        m.entry(ctx_win()).or_insert_with(|| std::rc::Rc::new(StatsPanel::default())).clone()
    });
    f(&rc)
}

/// 请求重绘进程区并计数。
fn request_process_redraw(content: &view::StatsContent) {
    count_redraw(|counters| counters.process_requests += 1);
    content.redraw_processes();
}

fn count_redraw(update: impl FnOnce(&mut RedrawCounters)) {
    with_cur(|p| { let cell = &p.counters;
        let mut counters = cell.get();
        update(&mut counters);
        cell.set(counters);
    });
}

#[doc(hidden)]
#[allow(dead_code)] // 由不上屏自检使用；主程序无需读取诊断计数。
fn debug_counters_impl() -> (usize, u64) {
    let samples = with_cur(|p| p.stats.borrow().history.len());
    let batches = with_cur(|p| p.counters.get().batches);
    (samples, batches)
}

/// 依次是总览+趋势、构成、进程的重绘请求数（不含悬停与点击触发的交互重绘）。
#[doc(hidden)]
#[allow(dead_code)] // 由不上屏自检使用。
fn debug_redraw_sections_impl() -> (u64, u64, u64) {
    with_cur(|p| { let cell = &p.counters;
        let counters = cell.get();
        (
            counters.summary_trend,
            counters.composition,
            counters.processes,
        )
    })
}

/// 不上屏自检用：四个区段的实际 frame 是否与按当前状态算出的期望值一致。
#[doc(hidden)]
#[allow(dead_code)] // 由不上屏自检使用。
fn debug_sections_match_layout_impl() -> bool {
    with_cur(|p| { let slot = &p.window;
        slot.borrow()
            .as_ref()
            .is_some_and(|content| content.sections_match_layout())
    })
}

/// 不上屏自检用：进程区累计收到的重绘请求数，交互与采样都算。
/// 不上屏时读不到视图自己的「待重绘」标记，所以用计数来验证交互确实发了请求。
#[doc(hidden)]
#[allow(dead_code)] // 由不上屏自检使用。
fn debug_process_redraw_requests_impl() -> u64 {
    with_cur(|p| p.counters.get().process_requests)
}

/// 不上屏自检的真实主线程离屏预览入口。
#[cfg(debug_assertions)]
#[doc(hidden)]
#[allow(dead_code)] // 仅由 stats_selftest 的 LITE_STATS_PREVIEW=1 模式调用。
fn render_preview_impl() {
    view::preview::render();
}

/// 状态抽屉的内容视图（由 Shell 创建一次）。
#[allow(dead_code)]
pub fn build_content(mtm: MainThreadMarker) -> Retained<NSView> {
    build_content_for(mtm, active_win())
}
pub fn build_content_for(mtm: MainThreadMarker, win: u64) -> Retained<NSView> {
    set_context(win);
    with_cur(|p| { let slot = &p.window;
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(view::StatsContent::new(mtm));
        }
        slot.as_ref().unwrap().root.clone()
    })
}

/// 只同步区段宽高；拖拽调宽时不重新采样进程数据。
fn update_layout_impl() {
    with_cur(|p| { let slot = &p.window;
        if let Some(content) = slot.borrow().as_ref() {
            content.relayout();
        }
    });
}

pub(super) fn set_trend_range(range: TrendRange) {
    if with_cur(|p| p.stats.borrow().trend_range) == range {
        return;
    }
    with_cur(|p| p.stats.borrow_mut().set_trend_range(range));
    with_cur(|p| { let slot = &p.window;
        if let Some(content) = slot.borrow().as_ref() {
            count_redraw(|counters| counters.summary_trend += 1);
            content.redraw_summary_and_trend();
        }
    });
}

pub(super) fn set_trend_hover(x: Option<f64>) {
    with_cur(|p| { let slot = &p.window;
        if let Some(content) = slot.borrow().as_ref() {
            content.set_hover(x);
        }
    });
}

pub(super) fn set_filter(filter: ProcessFilter) {
    with_cur(|p| p.stats.borrow_mut().set_filter(filter));
    update_layout();
    with_cur(|p| { let slot = &p.window;
        if let Some(content) = slot.borrow().as_ref() {
            request_process_redraw(content);
        }
    });
}

pub(super) fn set_sort(sort: ProcessSort) {
    if with_cur(|p| p.stats.borrow().sort) == sort {
        return;
    }
    with_cur(|p| p.stats.borrow_mut().set_sort(sort));
    // 行数不变，布局不用动，只重绘进程区。
    with_cur(|p| { let slot = &p.window;
        if let Some(content) = slot.borrow().as_ref() {
            request_process_redraw(content);
        }
    });
}

pub(super) fn toggle_process_expansion() {
    with_cur(|p| p.stats.borrow_mut().toggle_expanded());
    update_layout();
    with_cur(|p| { let slot = &p.window;
        if let Some(content) = slot.borrow().as_ref() {
            request_process_redraw(content);
        }
    });
}

/// 由现有 0.3 秒轮询驱动：可见时每 2 秒采样并按变化重绘，不可见时每十秒只采样。
fn tick_impl() {
    let visible = with_shell(|sh| !sh.stats_drawer.isHidden()).unwrap_or(false);
    with_cur(|p| { let schedule = &p.schedule;
        let mut schedule = schedule.borrow_mut();
        let elapsed = schedule.started_at.elapsed();
        if !due_at(schedule.last_elapsed, elapsed, visible) {
            return;
        }
        schedule.last_elapsed = Some(elapsed);
        drop(schedule);
        sample_and_maybe_redraw(visible, false);
    });
}

/// 打开抽屉时立即采样并整幅重排重绘，同时重置统一调度时钟的最近采样点。
fn refresh_data_impl() {
    with_cur(|p| { let schedule = &p.schedule;
        let mut schedule = schedule.borrow_mut();
        let elapsed = schedule.started_at.elapsed();
        schedule.last_elapsed = Some(elapsed);
    });
    sample_and_maybe_redraw(true, true);
}

/// `full` 用于打开抽屉：关闭期间画面停在旧内容上，可能与最后一次采样相差多次
/// 变化，所以打开时无条件重排并重绘四个区段。
fn sample_and_maybe_redraw(visible: bool, full: bool) {
    match collect_snapshot() {
        Ok(snapshot) => with_cur(|p| p.stats.borrow_mut().accept(snapshot)),
        Err(_) => with_cur(|p| p.stats.borrow_mut().reject_sample()),
    }
    if !visible {
        return;
    }

    // 以屏幕上已呈现的快照为基准：显示内容没变的区段不必重绘。
    let plan = with_cur(|p| { let presented = &p.presented;
        with_cur(|p| { let slot = &p.stats;
            let state = slot.borrow();
            view::plan_section_redraw(
                presented.borrow().as_ref(),
                state.snapshot.as_ref(),
                state.filter,
                state.expanded,
                state.sort,
                full,
            )
        })
    });
    with_cur(|p| { let slot = &p.presented;
        *slot.borrow_mut() = with_cur(|p| p.stats.borrow().snapshot.clone());
    });
    // 每次可见采样都同步一次布局：吸收滚动条出现/消失、抽屉改宽等外部尺寸变化，
    // 也保证首次打开时按真实行数排版。
    update_layout();
    with_cur(|p| { let slot = &p.window;
        if let Some(content) = slot.borrow().as_ref() {
            count_redraw(|counters| {
                counters.batches += 1;
                counters.summary_trend += 1;
                counters.composition += u64::from(plan.composition);
                counters.processes += u64::from(plan.processes);
            });
            content.redraw_summary_and_trend();
            if plan.composition {
                content.redraw_composition();
            }
            if plan.processes {
                request_process_redraw(content);
            }
        }
    });
}

fn fmt(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    }
}

fn source_name(source: MemorySourceSummary) -> &'static str {
    match source {
        MemorySourceSummary::Actual => "实际内存",
        MemorySourceSummary::Rss => "常驻内存（RSS）",
        MemorySourceSummary::Mixed => "内存（含 RSS 估算）",
    }
}

fn reading_source_name(source: MemorySource) -> &'static str {
    match source {
        MemorySource::PhysFootprint => "phys_footprint",
        MemorySource::Rss => "RSS",
    }
}

/// 自检用：当前报告的文字形式（不上屏、不修改仪表盘历史）。
#[allow(dead_code)]
fn report_text_impl() -> String {
    match collect_snapshot() {
        Err(error) => format!("[读取失败] {error:?}\n"),
        Ok(snapshot) => {
            let mut out = String::new();
            out.push_str(&format!(
                "[内核共享] 合计 {} · {}\n",
                fmt(snapshot.kernel_total),
                source_name(snapshot.memory_source)
            ));
            for process in snapshot
                .processes
                .iter()
                .filter(|process| process.category == ProcessCategory::Kernel)
            {
                out.push_str(&format!(
                    "  {}  {}  (pid {})  [{}]\n",
                    process.display_name,
                    fmt(process.bytes),
                    process.pid,
                    reading_source_name(process.source)
                ));
            }
            out.push_str(&format!("[网页] 合计 {}\n", fmt(snapshot.pages_total)));
            for process in snapshot
                .processes
                .iter()
                .filter(|process| process.category == ProcessCategory::Web)
            {
                let shared = if process.related_tabs.len() > 1 {
                    format!(" · {} 个标签共享", process.related_tabs.len())
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "  {}{}  {}  (pid {})  [{}]\n",
                    process.display_name,
                    shared,
                    fmt(process.bytes),
                    process.pid,
                    reading_source_name(process.source)
                ));
            }
            out
        }
    }
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    #[test]
    fn visible_and_hidden_have_independent_deadlines() {
        assert!(!due_at(None, Duration::from_secs(9), false));
        assert!(due_at(None, Duration::from_secs(10), false));
        let sampled_at_10 = Some(Duration::from_secs(10));
        assert!(!due_at(sampled_at_10, Duration::from_millis(11_900), true));
        assert!(due_at(sampled_at_10, Duration::from_secs(12), true));
        let sampled_at_12 = Some(Duration::from_secs(12));
        assert!(!due_at(sampled_at_12, Duration::from_secs(21), false));
        assert!(due_at(sampled_at_12, Duration::from_secs(22), false));
    }
}

// ============ 多窗口入口 ============
#[allow(dead_code)]
pub fn debug_counters() -> (usize, u64) { set_context(active_win()); debug_counters_impl() }
#[allow(dead_code)]
pub fn debug_counters_for(win: u64) -> (usize, u64) { set_context(win); debug_counters_impl() }
#[allow(dead_code)]
pub fn debug_redraw_sections() -> (u64, u64, u64) { set_context(active_win()); debug_redraw_sections_impl() }
#[allow(dead_code)]
pub fn debug_redraw_sections_for(win: u64) -> (u64, u64, u64) { set_context(win); debug_redraw_sections_impl() }
#[allow(dead_code)]
pub fn debug_sections_match_layout() -> bool { set_context(active_win()); debug_sections_match_layout_impl() }
#[allow(dead_code)]
pub fn debug_sections_match_layout_for(win: u64) -> bool { set_context(win); debug_sections_match_layout_impl() }
#[allow(dead_code)]
pub fn debug_process_redraw_requests() -> u64 { set_context(active_win()); debug_process_redraw_requests_impl() }
#[allow(dead_code)]
pub fn debug_process_redraw_requests_for(win: u64) -> u64 { set_context(win); debug_process_redraw_requests_impl() }
#[cfg(debug_assertions)]
#[doc(hidden)]
#[allow(dead_code)]
pub fn render_preview() { set_context(active_win()); render_preview_impl(); }
#[cfg(debug_assertions)]
#[doc(hidden)]
#[allow(dead_code)]
pub fn render_preview_for(win: u64) { set_context(win); render_preview_impl(); }
#[allow(dead_code)]
pub fn update_layout() { set_context(active_win()); update_layout_impl(); }
#[allow(dead_code)]
pub fn update_layout_for(win: u64) { set_context(win); update_layout_impl(); }
#[allow(dead_code)]
pub fn tick() { set_context(active_win()); tick_impl(); }
#[allow(dead_code)]
pub fn tick_for(win: u64) { set_context(win); tick_impl(); }
#[allow(dead_code)]
pub fn refresh_data() { set_context(active_win()); refresh_data_impl(); }
#[allow(dead_code)]
pub fn refresh_data_for(win: u64) { set_context(win); refresh_data_impl(); }
#[allow(dead_code)]
pub fn report_text() -> String { set_context(active_win()); report_text_impl() }
#[allow(dead_code)]
pub fn report_text_for(win: u64) -> String { set_context(win); report_text_impl() }
