//! 状态面板：以同一份有效快照驱动总览、趋势、构成和进程排行。
//!
//! 页面引擎的进程让 WebView2 自己列（主进程、页面、GPU、辅助），内存读各进程的专用提交
//! （GetProcessMemoryInfo 的 PrivateUsage，任务管理器「提交大小」是同一个数）。
//! 列出来之后已经退出的进程不计；还在却读不出来算读取失败——整次采样作废，不用零去凑合计，
//! 也不追加趋势样本。WebView2 不公开页面进程属于哪个标签，面板里的页面进程只有编号。

mod chart;
mod model;
mod view;

pub use chart::TrendRange;
pub use model::{ProcessFilter, ProcessSort, ProcessSortKey};
/// 给自检程序用的入口（examples/stats_selftest.rs）。正常运行的代码不碰这里
#[doc(hidden)]
pub use view::testing;

use crate::drawer::Drawer;
use crate::shell;
use model::{
    aggregate_snapshot, CollectError, DashboardState, KernelProcess, ProcessCategory, ProcessFlavor,
    StatsSnapshot,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::core::{HRESULT, Interface};
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

// ============ 进程内存 ============

/// 页面引擎的一个进程是干什么的
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// 页面引擎的主进程
    Browser,
    /// 渲染网页的进程
    Renderer,
    /// 网络、存储、音频这一类辅助进程
    Utility,
    SandboxHelper,
    Gpu,
}

/// 页面引擎的一个进程
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Proc {
    pub pid: u32,
    pub kind: Kind,
    /// 私有提交的字节数
    pub bytes: u64,
}

/// 一个进程的内存没读成的原因
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Unreadable {
    /// 列出来之后它已经退出了
    Gone,
    /// 还在，可是打不开、问不出来
    Denied,
}

/// 一个进程的私有提交（字节）
fn private_bytes(pid: u32) -> Result<u64, Unreadable> {
    unsafe {
        let process = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(process) => process,
            // 拒绝访问说明进程还在；别的错误（编号不存在）说明它已经没了
            Err(e) if e.code() == HRESULT::from_win32(ERROR_ACCESS_DENIED.0) => return Err(Unreadable::Denied),
            Err(_) => return Err(Unreadable::Gone),
        };
        let mut info = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let read = GetProcessMemoryInfo(process, &mut info as *mut _ as *mut _, info.cb).is_ok();
        let _ = CloseHandle(process);
        if read {
            Ok(info.PrivateUsage as u64)
        } else {
            Err(Unreadable::Denied)
        }
    }
}

fn kind_of(kind: COREWEBVIEW2_PROCESS_KIND) -> Kind {
    if kind == COREWEBVIEW2_PROCESS_KIND_RENDERER {
        Kind::Renderer
    } else if kind == COREWEBVIEW2_PROCESS_KIND_GPU {
        Kind::Gpu
    } else if kind == COREWEBVIEW2_PROCESS_KIND_UTILITY {
        Kind::Utility
    } else if kind == COREWEBVIEW2_PROCESS_KIND_SANDBOX_HELPER {
        Kind::SandboxHelper
    } else {
        Kind::Browser
    }
}

/// 页面引擎此刻列出来的进程（编号、种类）。环境还没建好、或者问不出来时是空的
fn listed() -> Vec<(u32, Kind)> {
    let Some(env) = crate::webview::environment() else {
        return Vec::new();
    };
    let Ok(env8) = env.cast::<ICoreWebView2Environment8>() else {
        return Vec::new();
    };
    let Ok(list) = (unsafe { env8.GetProcessInfos() }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    unsafe {
        let mut count = 0u32;
        if list.Count(&mut count).is_err() {
            return out;
        }
        for i in 0..count {
            let Ok(info) = list.GetValueAtIndex(i) else {
                continue;
            };
            let (mut pid, mut kind) = (0i32, COREWEBVIEW2_PROCESS_KIND_BROWSER);
            if info.ProcessId(&mut pid).is_err() || info.Kind(&mut kind).is_err() || pid <= 0 {
                continue;
            }
            out.push((pid as u32, kind_of(kind)));
        }
    }
    out
}
/// 页面引擎此刻的进程和各自的内存占用。读不出来的进程不在里面（休眠预算用；
/// 面板走 [`collect_snapshot`]，那边的读失败是整次作废）
pub fn processes() -> Vec<Proc> {
    let mut seen = HashSet::new();
    listed()
        .into_iter()
        .filter(|(pid, _)| seen.insert(*pid))
        .filter_map(|(pid, kind)| private_bytes(pid).ok().map(|bytes| Proc { pid, kind, bytes }))
        .collect()
}

/// 系统内存压力：1 正常 / 2 警告 / 4 严重（取值和 macOS 版对齐）。
/// 按已经用掉的物理内存算：过 75% 警告，过 90% 严重。问不到是 None
pub fn try_memory_pressure_level() -> Option<i32> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() || status.ullTotalPhys == 0 {
        return None;
    }
    Some(pressure_from_load(status.dwMemoryLoad))
}

/// 休眠逻辑原有的读取失败回退保持不变。
pub fn memory_pressure_level() -> i32 {
    try_memory_pressure_level().unwrap_or(1)
}

/// 已用掉的物理内存占百分之几 → 压力等级
fn pressure_from_load(load: u32) -> i32 {
    match load {
        90.. => 4,
        75.. => 2,
        _ => 1,
    }
}

/// 页面进程（渲染网页的那些）的内存合计。休眠预算用；读不到的进程不计
pub fn page_memory_total() -> u64 {
    processes().into_iter().filter(|proc| proc.kind == Kind::Renderer).map(|proc| proc.bytes).sum()
}

fn collect_snapshot() -> Result<StatsSnapshot, CollectError> {
    // 壳自己算共用的第一个；页面引擎列出来的按种类分给共用 / 页面两类
    let mut kernel = vec![KernelProcess { pid: unsafe { GetCurrentProcessId() }, flavor: ProcessFlavor::Shell }];
    let mut pages = Vec::new();
    let mut seen = HashSet::new();
    for (pid, kind) in listed() {
        if !seen.insert(pid) {
            continue;
        }
        let flavor = match kind {
            Kind::Renderer => {
                pages.push(pid);
                continue;
            }
            Kind::Browser => ProcessFlavor::Browser,
            Kind::Gpu => ProcessFlavor::Gpu,
            Kind::Utility => ProcessFlavor::Utility,
            Kind::SandboxHelper => ProcessFlavor::SandboxHelper,
        };
        kernel.push(KernelProcess { pid, flavor });
    }
    // 每个编号最多读一次。已经退出的是真的没了、内存为零，从这一行去掉；
    // 还在却读不出来的交给聚合器报告（MissingReading），不制造一个虚假的零值快照
    let required: Vec<u32> = kernel.iter().map(|process| process.pid).chain(pages.iter().copied()).collect();
    let mut readings = HashMap::new();
    for pid in required {
        match private_bytes(pid) {
            Ok(bytes) => {
                readings.insert(pid, bytes);
            }
            Err(Unreadable::Gone) => {
                kernel.retain(|process| process.pid != pid);
                pages.retain(|page| *page != pid);
            }
            Err(Unreadable::Denied) => return Err(CollectError::MissingReading(pid)),
        }
    }
    aggregate_snapshot(SystemTime::now(), kernel, pages, &readings, try_memory_pressure_level())
}
// ============ 状态与视图 ============

/// 状态抽屉此刻是不是显示着的（全屏期间界面上只有页面，不算）
fn drawer_visible() -> bool {
    !crate::window::fullscreen() && shell::visible_drawer() == Some(Drawer::Stats)
}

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
    started_at: std::time::Instant,
    last_elapsed: Option<Duration>,
}

impl SamplingSchedule {
    fn new() -> Self {
        Self {
            started_at: std::time::Instant::now(),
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

thread_local! {
    static STATS: RefCell<DashboardState> = RefCell::new(DashboardState::default());
    static SCHEDULE: RefCell<SamplingSchedule> = RefCell::new(SamplingSchedule::new());
    static REDRAW_COUNTERS: Cell<RedrawCounters> = Cell::new(RedrawCounters::default());
    /// 屏幕上最后一次呈现所依据的快照。关闭期间的采样不更新它：下次可见时要和
    /// 「画面上已有的内容」比较，而不是和最后一次采样比较。
    static PRESENTED: RefCell<Option<StatsSnapshot>> = const { RefCell::new(None) };
}

/// 请求重绘进程区并计数。
fn request_process_redraw() {
    count_redraw(|counters| counters.process_requests += 1);
    view::redraw_processes();
}

fn count_redraw(update: impl FnOnce(&mut RedrawCounters)) {
    REDRAW_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        update(&mut counters);
        cell.set(counters);
    });
}

/// 不上屏自检用：(历史里的样本数, 可见采样批次)。由自检读取，主程序不用
#[doc(hidden)]
pub fn debug_counters() -> (usize, u64) {
    let samples = STATS.with(|slot| slot.borrow().history.len());
    let batches = REDRAW_COUNTERS.with(|cell| cell.get().batches);
    (samples, batches)
}

/// 依次是总览+趋势、构成、进程的重绘请求数（不含悬停与点击触发的交互重绘）。
#[doc(hidden)]
pub fn debug_redraw_sections() -> (u64, u64, u64) {
    REDRAW_COUNTERS.with(|cell| {
        let counters = cell.get();
        (counters.summary_trend, counters.composition, counters.processes)
    })
}

/// 不上屏自检用：四个区段此刻的排法是否与按当前状态算出的期望值一致。
#[doc(hidden)]
pub fn debug_sections_match_layout() -> bool {
    view::sections_match_layout()
}

/// 不上屏自检用：进程区累计收到的重绘请求数，交互与采样都算。
#[doc(hidden)]
pub fn debug_process_redraw_requests() -> u64 {
    REDRAW_COUNTERS.with(|cell| cell.get().process_requests)
}
/// 只同步区段宽高：拖拽调宽时不重新采样进程数据。
pub fn update_layout() {
    view::relayout();
}

/// 状态抽屉里的面板（drawer 按抽屉种类取）
pub fn panel() -> &'static dyn crate::drawer::Panel {
    view::panel()
}

pub(super) fn set_trend_range(range: TrendRange) {
    if STATS.with(|slot| slot.borrow().trend_range) == range {
        return;
    }
    STATS.with(|slot| slot.borrow_mut().set_trend_range(range));
    count_redraw(|counters| counters.summary_trend += 1);
    view::redraw_summary_and_trend();
}

pub(super) fn set_filter(filter: model::ProcessFilter) {
    STATS.with(|slot| slot.borrow_mut().set_filter(filter));
    update_layout();
    request_process_redraw();
}

pub(super) fn set_sort(sort: ProcessSort) {
    if STATS.with(|slot| slot.borrow().sort) == sort {
        return;
    }
    STATS.with(|slot| slot.borrow_mut().set_sort(sort));
    // 行数不变，布局不用动，只重绘进程区。
    request_process_redraw();
}

pub(super) fn toggle_process_expansion() {
    STATS.with(|slot| slot.borrow_mut().toggle_expanded());
    update_layout();
    request_process_redraw();
}

/// 由现有 0.3 秒轮询驱动：可见时每 2 秒采样并按变化重绘，不可见时每十秒只采样。
pub fn tick() {
    let visible = drawer_visible();
    SCHEDULE.with(|schedule| {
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
pub fn refresh_data() {
    SCHEDULE.with(|schedule| {
        let mut schedule = schedule.borrow_mut();
        schedule.last_elapsed = Some(schedule.started_at.elapsed());
    });
    sample_and_maybe_redraw(true, true);
}

/// `full` 用于打开抽屉：关闭期间画面停在旧内容上，可能与最后一次采样相差多次
/// 变化，所以打开时无条件重排并重绘四个区段。
fn sample_and_maybe_redraw(visible: bool, full: bool) {
    match collect_snapshot() {
        Ok(snapshot) => STATS.with(|slot| slot.borrow_mut().accept(snapshot)),
        Err(_) => STATS.with(|slot| slot.borrow_mut().reject_sample()),
    }
    if !visible {
        return;
    }

    // 以屏幕上已呈现的快照为基准：显示内容没变的区段不必重绘。
    let plan = PRESENTED.with(|presented| {
        STATS.with(|slot| {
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
    PRESENTED.with(|slot| {
        *slot.borrow_mut() = STATS.with(|slot| slot.borrow().snapshot.clone());
    });
    // 每次可见采样都同步一次布局：吸收滚动条出现/消失、抽屉改宽等外部尺寸变化，
    // 也保证首次打开时按真实行数排版。
    update_layout();
    count_redraw(|counters| {
        counters.batches += 1;
        counters.summary_trend += 1;
        counters.composition += u64::from(plan.composition);
        counters.processes += u64::from(plan.processes);
    });
    view::redraw_summary_and_trend();
    if plan.composition {
        view::redraw_composition();
    }
    if plan.processes {
        request_process_redraw();
    }
}

fn fmt(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    }
}

/// 自检用：当前报告的文字形式（不上屏、不修改面板记着的历史）。
#[doc(hidden)]
pub fn report_text() -> String {
    match collect_snapshot() {
        Err(CollectError::MissingReading(pid)) => {
            format!("[读取失败] 进程 {pid} 还在，内存却读不出来\n")
        }
        Ok(snapshot) => {
            let mut out = String::new();
            out.push_str(&format!("[共享] 合计 {} · 专用提交\n", fmt(snapshot.kernel_total)));
            for process in snapshot
                .processes
                .iter()
                .filter(|process| process.category == ProcessCategory::Kernel)
            {
                out.push_str(&format!(
                    "  {}  {}  (pid {})\n",
                    process.display_name,
                    fmt(process.bytes),
                    process.pid
                ));
            }
            out.push_str(&format!("[网页] 合计 {}\n", fmt(snapshot.pages_total)));
            for process in snapshot
                .processes
                .iter()
                .filter(|process| process.category == ProcessCategory::Web)
            {
                out.push_str(&format!(
                    "  {}  {}  (pid {})\n",
                    process.display_name,
                    fmt(process.bytes),
                    process.pid
                ));
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn pressure_levels_follow_the_used_share() {
        assert_eq!((pressure_from_load(0), pressure_from_load(74), pressure_from_load(75)), (1, 1, 2));
        assert_eq!((pressure_from_load(89), pressure_from_load(90), pressure_from_load(100)), (2, 4, 4));
    }

    #[test]
    fn process_kinds_map_one_to_one() {
        assert_eq!(kind_of(COREWEBVIEW2_PROCESS_KIND_BROWSER), Kind::Browser);
        assert_eq!(kind_of(COREWEBVIEW2_PROCESS_KIND_RENDERER), Kind::Renderer);
        assert_eq!(kind_of(COREWEBVIEW2_PROCESS_KIND_UTILITY), Kind::Utility);
        assert_eq!(kind_of(COREWEBVIEW2_PROCESS_KIND_SANDBOX_HELPER), Kind::SandboxHelper);
        assert_eq!(kind_of(COREWEBVIEW2_PROCESS_KIND_GPU), Kind::Gpu);
        // 不认识的编号当成主进程，别丢
        assert_eq!(kind_of(COREWEBVIEW2_PROCESS_KIND(99)), Kind::Browser);
    }

    #[test]
    fn vanished_processes_are_gone_not_denied() {
        // 0 是空闲进程，打不开；不存在的编号也打不开：都算「已经没了」
        assert_eq!(private_bytes(0), Err(Unreadable::Gone));
        assert_eq!(private_bytes(u32::MAX - 1), Err(Unreadable::Gone));
    }

    #[test]
    fn bytes_are_formatted_with_two_units() {
        assert_eq!(fmt(512 * 1024 * 1024), "512.0 MB");
        assert_eq!(fmt(3 << 30), "3.00 GB");
    }
}
