//! 状态面板：浏览器内核与网页两部分的内存占用（常驻内存），顶部标签卡切换，
//! 内容区可滚动。
//!
//! WKWebView 没有公开的单页内存接口：用私有 `_webProcessIdentifier` 拿到每个标签页
//! 的 WebContent 进程 pid，再从 `proc_pidinfo` 读 RSS；网络/GPU 等进程按可执行路径
//! 过滤列出。缓存大小没有公开接口，这里统计的是各进程的常驻内存。

mod chart;
mod model;

use crate::shell::with_shell;
use objc2::rc::Retained;
use objc2::runtime::{Bool, MessageReceiver, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBezierPath, NSBorderType, NSColor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSScrollView, NSView, NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::time::{Duration, Instant};

// ============ 进程内存 ============

/// 进程的实际内存（phys_footprint，与「活动监视器」的内存列一致）。
/// RSS 会把共享的框架/字体等只读页也算进去，往往比实际占用大很多，面板不用它。
fn footprint(pid: i32) -> Option<u64> {
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            &mut info as *mut libc::rusage_info_v4 as *mut libc::rusage_info_t,
        )
    };
    if r == 0 {
        Some(info.ri_phys_footprint)
    } else {
        None
    }
}

/// 老系统/权限不足时退回 RSS
fn rss(pid: i32) -> Option<u64> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    let r = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            &mut info as *mut libc::proc_taskinfo as *mut _,
            size,
        )
    };
    if r == size {
        Some(info.pti_resident_size)
    } else {
        None
    }
}

fn mem(pid: i32) -> u64 {
    footprint(pid).or_else(|| rss(pid)).unwrap_or(0)
}

/// 标签页的 WebContent 进程 pid（私有接口，用 respondsToSelector 防护）
fn tab_pid(webview: &objc2_web_kit::WKWebView) -> Option<i32> {
    proc_id(webview, sel!(_webProcessIdentifier))
}

/// 读取 WKWebView 的私有进程 pid（GPU / 网络 / 模型等）
fn proc_id(webview: &objc2_web_kit::WKWebView, sel: objc2::runtime::Sel) -> Option<i32> {
    unsafe {
        let responds: Bool = msg_send![webview, respondsToSelector: sel];
        if !responds.as_bool() {
            return None;
        }
        // 选择器是运行时变量，不能用 msg_send! 的固定选择器语法
        let pid: i32 = MessageReceiver::send_message(webview, sel, ());
        (pid > 0).then_some(pid)
    }
}

/// 系统内存压力：1 正常、2 警告、4 严重（私有 sysctl；读不到按正常处理）
pub fn memory_pressure_level() -> i32 {
    let mut v: i32 = 1;
    let mut len = std::mem::size_of::<i32>();
    let r = unsafe {
        libc::sysctlbyname(
            b"kern.memorystatus_vm_pressure_level\0".as_ptr() as *const _,
            &mut v as *mut _ as *mut _,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r == 0 {
        v
    } else {
        1
    }
}

/// 所有标签页 WebContent 进程的 footprint 合计（共享进程只算一次）
pub fn page_memory_total() -> u64 {
    let mut seen = HashSet::new();
    let mut total = 0u64;
    with_shell(|sh| {
        for tab in sh.tabs.borrow().iter() {
            if let Some(w) = tab.webview() {
                if let Some(pid) = tab_pid(&w) {
                    if seen.insert(pid) {
                        total += mem(pid);
                    }
                }
            }
        }
    });
    total
}

fn fmt(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

// ============ 数据 ============

struct Row {
    label: String,
    value: String,
}

struct StatsState {
    /// 0 = 浏览器内核，1 = 网页
    tab: usize,
    kernel: Vec<Row>,
    kernel_total: u64,
    pages: Vec<Row>,
    pages_total: u64,
}

impl StatsState {
    fn empty() -> Self {
        StatsState {
            tab: 0,
            kernel: Vec::new(),
            kernel_total: 0,
            pages: Vec::new(),
            pages_total: 0,
        }
    }
}

fn build_reports() -> StatsState {
    let mut tab_rows: Vec<(String, Option<i32>, u64)> = Vec::new();
    let (mut gpu_pid, mut net_pid, mut model_pid) = (None, None, None);
    with_shell(|sh| {
        for (i, tab) in sh.tabs.borrow().iter().enumerate() {
            let title = {
                let t = tab.title.borrow();
                if t.is_empty() {
                    format!("标签 {}", i + 1)
                } else {
                    t.clone()
                }
            };
            let title = truncate(&title, 26);
            let webview = tab.webview();
            let pid = webview.as_ref().and_then(|w| tab_pid(w));
            if let Some(w) = webview.as_ref() {
                // 这些进程属于本应用的 WebKit 进程池（不是全系统所有 WebKit 进程）
                if gpu_pid.is_none() {
                    gpu_pid = proc_id(w, sel!(_gpuProcessIdentifier));
                }
                if net_pid.is_none() {
                    net_pid = proc_id(w, sel!(_networkProcessIdentifier));
                }
                if model_pid.is_none() {
                    model_pid = proc_id(w, sel!(_modelProcessIdentifier));
                }
            }
            let m = pid.map(mem).unwrap_or(0);
            tab_rows.push((title, pid, m));
        }
    });

    let self_pid = unsafe { libc::getpid() } as i32;
    let self_mem = mem(self_pid);
    let mut kernel = vec![Row {
        label: "X1Browser（本体）".to_string(),
        value: fmt(self_mem),
    }];
    let mut kernel_total = self_mem;
    let mut counted: HashSet<i32> = HashSet::new();
    counted.insert(self_pid);
    for (label, pid) in [
        ("GPU", gpu_pid),
        ("Networking", net_pid),
        ("Model", model_pid),
    ] {
        if let Some(pid) = pid {
            if pid > 0 && counted.insert(pid) {
                let m = mem(pid);
                kernel_total += m;
                kernel.push(Row {
                    label: format!("com.apple.WebKit.{label}（共享）  (pid {pid})"),
                    value: fmt(m),
                });
            }
        }
    }

    // 同一 WebContent 进程可能被多个标签共享：内存只算一次，后续行标「共享」
    let mut pid_count: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
    for (_, pid, _) in &tab_rows {
        if let Some(pid) = pid {
            *pid_count.entry(*pid).or_insert(0) += 1;
        }
    }
    let mut pages = Vec::new();
    let mut pages_total = 0u64;
    let mut seen = HashSet::new();
    for (title, pid, m) in &tab_rows {
        match pid {
            Some(pid) => {
                let shared = pid_count.get(pid).copied().unwrap_or(0) > 1;
                if seen.insert(*pid) {
                    pages_total += m;
                    pages.push(Row {
                        label: format!(
                            "{title}  (pid {pid}{})",
                            if shared { "，共享" } else { "" }
                        ),
                        value: fmt(*m),
                    });
                } else {
                    pages.push(Row {
                        label: format!("{title}  (pid {pid}，共享)"),
                        value: "—".to_string(),
                    });
                }
            }
            None => pages.push(Row {
                label: title.clone(),
                value: "—".to_string(),
            }),
        }
    }
    if pages.is_empty() {
        pages.push(Row {
            label: "（没有打开的标签）".to_string(),
            value: String::new(),
        });
    }

    StatsState {
        tab: 0,
        kernel,
        kernel_total,
        pages,
        pages_total,
    }
}

// ============ 绘制 ============

const ROW_H: f64 = 23.0;
const TAB_H: f64 = 52.0;

unsafe fn gray(v: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(v, v, v, 1.0)
}

unsafe fn blue() -> Retained<NSColor> {
    NSColor::systemBlueColor()
}

fn text_width(s: &str, size: f64) -> f64 {
    s.chars()
        .map(|c| if c.is_ascii() { size * 0.55 } else { size })
        .sum()
}

unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let text = NSString::from_str(s);
    let values: [&objc2::runtime::AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}

/// 画顶部两个标签卡（浏览器内核 / 网页）
unsafe fn render_tabs(tab: usize, kernel_total: u64, pages_total: u64, bounds: NSRect) {
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);
    let w = bounds.size.width / 2.0;
    for i in 0..2 {
        let x = bounds.origin.x + i as f64 * w;
        let selected = tab == i;
        let (title, total) = if i == 0 {
            ("内核共享", kernel_total)
        } else {
            ("网页独占", pages_total)
        };
        let title_color = if selected { blue() } else { gray(0.35) };
        draw_text(title, x + 18.0, bounds.origin.y + 8.0, 13.0, selected, &title_color);
        draw_text(
            &format!("{} · 实际内存", fmt(total)),
            x + 18.0,
            bounds.origin.y + 27.0,
            11.0,
            false,
            &gray(0.5),
        );
        if selected {
            blue().setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(x + 14.0, bounds.origin.y + TAB_H - 3.0),
                NSSize::new(w - 28.0, 2.0),
            ));
        }
    }
    gray(0.88).setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(bounds.origin.x, bounds.origin.y + TAB_H - 1.0),
        NSSize::new(bounds.size.width, 1.0),
    ));
}

/// 画当前标签卡对应的行列表（滚动视图的 documentView 用它）
unsafe fn render_rows(rows: &[Row], bounds: NSRect) {
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);
    let mut y = bounds.origin.y + 10.0;
    for row in rows {
        draw_text(
            &row.label,
            bounds.origin.x + 18.0,
            y + 4.0,
            12.0,
            false,
            &gray(0.28),
        );
        if !row.value.is_empty() {
            let tw = text_width(&row.value, 12.0);
            draw_text(
                &row.value,
                bounds.origin.x + bounds.size.width - 22.0 - tw,
                y + 4.0,
                12.0,
                false,
                &gray(0.15),
            );
        }
        y += ROW_H;
    }
}

// ============ 视图 ============

pub struct TabsIvars;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TabsIvars]
    pub struct StatsTabs;

    impl StatsTabs {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let (tab, kt, pt) = STATS.with(|s| {
                let s = s.borrow();
                (s.tab, s.kernel_total, s.pages_total)
            });
            render_tabs(tab, kt, pt, self.bounds());
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let w = self.bounds().size.width / 2.0;
            switch_tab(if p.x < w { 0 } else { 1 });
        }
    }

    unsafe impl NSObjectProtocol for StatsTabs {}
}

impl StatsTabs {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = StatsTabs::alloc(mtm).set_ivars(TabsIvars);
        unsafe { msg_send![super(this), init] }
    }
}

pub struct ListIvars;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ListIvars]
    pub struct StatsList;

    impl StatsList {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            STATS.with(|s| {
                let s = s.borrow();
                let rows = if s.tab == 0 { &s.kernel } else { &s.pages };
                render_rows(rows, self.bounds());
            });
        }
    }

    unsafe impl NSObjectProtocol for StatsList {}
}

impl StatsList {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = StatsList::alloc(mtm).set_ivars(ListIvars);
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    static STATS: RefCell<StatsState> = RefCell::new(StatsState::empty());
}

pub struct StatsContent {
    pub root: Retained<NSView>,
    tabs: Retained<StatsTabs>,
    list: Retained<StatsList>,
    scroll: Retained<NSScrollView>,
}

thread_local! {
    static WINDOW: RefCell<Option<StatsContent>> = const { RefCell::new(None) };
    static LAST_REFRESH: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn row_count() -> usize {
    STATS.with(|s| {
        let s = s.borrow();
        if s.tab == 0 {
            s.kernel.len()
        } else {
            s.pages.len()
        }
    })
}

/// 切换标签卡：更新列表高度（内容可滚动）并重绘
fn switch_tab(tab: usize) {
    STATS.with(|s| s.borrow_mut().tab = tab);
    update_layout();
    WINDOW.with(|w| {
        if let Some(sw) = w.borrow().as_ref() {
            sw.tabs.setNeedsDisplay(true);
            sw.list.setNeedsDisplay(true);
        }
    });
}

/// 只同步列表宽高（拖拽调宽时用；不重新采样进程数据）
pub fn update_layout() {
    WINDOW.with(|w| {
        if let Some(sw) = w.borrow().as_ref() {
            let h = (row_count() as f64 * ROW_H + 20.0).max(sw.scroll.bounds().size.height);
            sw.list.setFrame(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(sw.scroll.bounds().size.width, h),
            ));
            sw.list.setNeedsDisplay(true);
        }
    });
}

fn build(mtm: MainThreadMarker) -> StatsContent {
        let (w, h) = (440.0, 520.0);
        let root = crate::shell::FlippedView::new(mtm);
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
        root.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let tabs = StatsTabs::new(mtm);
        tabs.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, TAB_H)));
        tabs.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
        root.addSubview(&tabs);

        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, TAB_H), NSSize::new(w, h - TAB_H)),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&NSColor::whiteColor());
        scroll.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        root.addSubview(&scroll);

        let list = StatsList::new(mtm);
        list.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(w, h - TAB_H),
        ));
        list.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&list));

    StatsContent {
        root,
        tabs,
        list,
        scroll,
    }
}

/// 状态抽屉的内容视图（由 Shell 创建一次）
pub fn build_content(mtm: MainThreadMarker) -> Retained<NSView> {
    WINDOW.with(|w| {
        let mut slot = w.borrow_mut();
        if slot.is_none() {
            *slot = Some(build(mtm));
        }
        slot.as_ref().unwrap().root.clone()
    })
}

/// 只刷新数据（不动抽屉显隐）
pub fn refresh_data() {
    refresh();
}

/// 自检用：当前报告的文字形式（不上屏）
#[allow(dead_code)]
pub fn report_text() -> String {
    let state = build_reports();
    let mut out = String::new();
    out.push_str(&format!("[内核共享] 合计 {}\n", fmt(state.kernel_total)));
    for row in &state.kernel {
        out.push_str(&format!("  {}  {}\n", row.label, row.value));
    }
    out.push_str(&format!("[网页独占] 合计 {}\n", fmt(state.pages_total)));
    for row in &state.pages {
        out.push_str(&format!("  {}  {}\n", row.label, row.value));
    }
    out
}

/// 刷新数据（窗口开着时；由 0.3 秒轮询调用，节流到 1 秒）
pub fn refresh_if_open() {
    let visible = with_shell(|sh| !sh.stats_drawer.isHidden()).unwrap_or(false);
    if !visible {
        return;
    }
    if let Some(last) = LAST_REFRESH.with(|l| l.get()) {
        if last.elapsed() < Duration::from_secs(1) {
            return;
        }
    }
    LAST_REFRESH.with(|l| l.set(Some(Instant::now())));
    refresh();
}

fn refresh() {
    let state = build_reports();
    STATS.with(|s| {
        let mut s = s.borrow_mut();
        let tab = s.tab;
        *s = state;
        s.tab = tab;
    });
    update_layout();
    WINDOW.with(|w| {
        if let Some(sw) = w.borrow().as_ref() {
            sw.tabs.setNeedsDisplay(true);
            sw.list.setNeedsDisplay(true);
        }
    });
    LAST_REFRESH.with(|l| l.set(Some(Instant::now())));
}

/// 离屏把状态面板画成 PNG（不创建窗口）：
///   cargo test -p shell-macos -- --ignored render_preview_png --nocapture
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore]
    fn render_preview_png() {
        use objc2::AnyThread;
        use objc2_app_kit::{NSBitmapImageRep, NSBitmapImageFileType, NSImage};
        objc2::rc::autoreleasepool(|_| unsafe {
            let kernel: Vec<Row> = vec![
                Row { label: "X1Browser".into(), value: "509.3 MB".into() },
                Row { label: "com.apple.WebKit.GPU  (pid 90156)".into(), value: "156.1 MB".into() },
                Row { label: "com.apple.WebKit.Networking  (pid 90157)".into(), value: "68.0 MB".into() },
                Row { label: "com.apple.WebKit.WebContent.EnhancedSecurity  (pid 5471)".into(), value: "37.2 MB".into() },
            ];
            let pages: Vec<Row> = vec![
                Row { label: "网易  (pid 90158)".into(), value: "389.9 MB".into() },
                Row { label: "首页 - 洛谷  (pid 90272)".into(), value: "192.2 MB".into() },
                Row { label: "登录 - Genisis Online Judge  (pid 90273)".into(), value: "243.2 MB".into() },
                Row { label: "登录 - Genisis Online Judge  (pid 90344)".into(), value: "231.6 MB".into() },
                Row { label: "首页 - 洛谷  (pid 90346)".into(), value: "185.5 MB".into() },
                Row { label: "首页 - 洛谷  (pid 90347)".into(), value: "179.0 MB".into() },
                Row { label: "首页 - 洛谷  (pid 90348)".into(), value: "186.1 MB".into() },
                Row { label: "哔哩哔哩  (pid 90349)".into(), value: "444.9 MB".into() },
            ];
            let w = 440.0;
            let k_h = kernel.len() as f64 * ROW_H + 20.0;
            let p_h = pages.len() as f64 * ROW_H + 20.0;
            let gap = 18.0;
            let total = TAB_H + k_h + gap + TAB_H + p_h;
            #[allow(deprecated)]
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, total));
            #[allow(deprecated)]
            image.lockFocusFlipped(true);
            let (kt, pt) = (509_300_000u64, 2_052_400_000u64);
            render_tabs(0, kt, pt, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, TAB_H)));
            render_rows(&kernel, NSRect::new(NSPoint::new(0.0, TAB_H), NSSize::new(w, k_h)));
            gray(0.8).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(0.0, TAB_H + k_h + gap / 2.0),
                NSSize::new(w, 1.0),
            ));
            let y2 = TAB_H + k_h + gap;
            render_tabs(1, kt, pt, NSRect::new(NSPoint::new(0.0, y2), NSSize::new(w, TAB_H)));
            render_rows(&pages, NSRect::new(NSPoint::new(0.0, y2 + TAB_H), NSSize::new(w, p_h)));
            #[allow(deprecated)]
            image.unlockFocus();

            let tiff = image.TIFFRepresentation().expect("TIFF");
            let rep = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
            let props: Retained<NSDictionary<_, _>> = NSDictionary::new();
            let png = rep
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
                .expect("PNG");
            let path = "/tmp/lite-stats-preview.png";
            assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
            eprintln!("预览图: {path}  {}×{} px", rep.pixelsWide(), rep.pixelsHigh());
        });
    }
}
