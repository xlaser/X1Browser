//! macOS 壳：NSWindow + 标签栏 + 工具栏 + 内容区，内容区放系统 WKWebView。
//! 多标签：每标签一个 WKWebView，切换 = setHidden（不重载）。
//! 数据存储：隐私模式 nonPersistentDataStore（纯内存零落盘）/ 磁盘模式 defaultDataStore。
//! 布局用 flipped NSView（原点左上）：标签栏 36（兼作标题栏）→ 工具栏 40 → 收藏栏 28 → 内容区。

use crate::download_panel::DownloadButton;
use crate::hover::HoverButton;
use crate::tabbar::{TabBar, TABBAR_H};
use lite_core::bookmarks::Bookmarks;
use lite_core::prefs::SharedPrefs;
pub use lite_core::url::{normalize_input, start_page_html, START_URL};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSBezierPath, NSCellImagePosition, NSColor, NSEventMask,
    NSEventModifierFlags, NSEventType, NSImage, NSImageScaling, NSLineBreakMode, NSMenu,
    NSMenuItem, NSText, NSTextField, NSTextFieldCell, NSView, NSWindow,
    NSWindowDidResizeNotification, NSWindowStyleMask, NSWindowTitleVisibility,
    NSWindowWillCloseNotification, NSTitlebarSeparatorStyle,
};
use objc2_foundation::{
    NSNotificationCenter, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use objc2_web_kit::{
    WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::cell::Cell as StdCell;
use std::time::{Duration, Instant};
use std::rc::Rc;

const TOOLBAR_H: f64 = 40.0;
const BM_BAR_H: f64 = 28.0;
/// 收藏栏「»」按钮的 tag（收藏按钮的 tag 是收藏序号，从 0 起）
const BM_OVERFLOW_TAG: isize = -1;
/// 鼠标离开地址栏/收藏栏后多久收起（0.5 秒）
const BM_HIDE_DELAY: Duration = Duration::from_millis(500);
/// 滑入/滑出时长
const BM_ANIM_SECS: f64 = 0.18;

thread_local! {
    static NEXT_TAB_ID: Cell<u64> = const { Cell::new(1) };
}

/// 标签页：一个 WKWebView + 显示状态。
/// 后台标签休眠时会释放 web view（页面进程退出），切回时重建并重载。
pub struct Tab {
    /// 稳定 ID：拖拽重排、关闭后晚到的异步结果都不能按数组下标认领标签
    pub id: u64,
    pub webview: RefCell<Option<Retained<WKWebView>>>,
    pub title: RefCell<String>,
    pub url: RefCell<String>,
    pub loading: Cell<bool>,
    pub can_go_back: Cell<bool>,
    pub can_go_forward: Cell<bool>,
    /// 当前网站图标；None 时标签栏画系统默认符号
    pub favicon: RefCell<Option<Retained<NSImage>>>,
    /// 实际显示图标的来源（声明地址或 /favicon.ico），也是异步结果的核对依据
    pub favicon_url: RefCell<String>,
    pub favicon_generation: Cell<u64>,
    pub favicon_loading: Cell<bool>,
    /// 已休眠（webview 为 None）
    pub suspended: Cell<bool>,
    /// 最后一次成为当前标签的时间（决定何时休眠）
    pub last_active: Cell<Instant>,
    /// 正在加载的目标 URL：加载完成/提交前，地址栏先显示它，避免被旧 URL 覆盖
    pub pending_url: RefCell<Option<String>>,
    /// 启动或首次启用规则时暂缓的导航/刷新；规则就绪/失败后释放
    pub deferred_url: RefCell<Option<String>>,
}

impl Tab {
    fn new(webview: Retained<WKWebView>, url: String) -> Self {
        let id = NEXT_TAB_ID.with(|next| {
            let id = next.get();
            next.set(id.wrapping_add(1));
            id
        });
        Tab {
            id,
            webview: RefCell::new(Some(webview)),
            title: RefCell::new(String::new()),
            url: RefCell::new(url),
            loading: Cell::new(false),
            can_go_back: Cell::new(false),
            can_go_forward: Cell::new(false),
            favicon: RefCell::new(None),
            favicon_url: RefCell::new(String::new()),
            favicon_generation: Cell::new(0),
            favicon_loading: Cell::new(false),
            suspended: Cell::new(false),
            last_active: Cell::new(Instant::now()),
            pending_url: RefCell::new(None),
            deferred_url: RefCell::new(None),
        }
    }

    /// 当前 web view（休眠时为 None）
    pub fn webview(&self) -> Option<Retained<WKWebView>> {
        self.webview.borrow().as_ref().cloned()
    }
}

pub struct Shell {
    /// 窗口稳定 ID（注册表/活动窗分发用）
    pub id: u64,
    pub window: Retained<NSWindow>,
    pub tabbar: Retained<TabBar>,
    /// 内容区容器（WKWebView 的父视图）
    pub content: Retained<NSView>,
    pub entry: Retained<NSTextField>,
    pub back: Retained<NSButton>,
    pub fwd: Retained<NSButton>,
    pub reload: Retained<NSButton>,
    pub star: Retained<NSButton>,
    pub gear: Retained<NSButton>,
    /// 下载按钮（自绘：向下箭头 + 进行中时的进度环）
    pub download: Retained<DownloadButton>,
    /// 右侧下载抽屉（里面是自绘的记录列表；默认隐藏）
    pub download_drawer: Retained<crate::drawer::DrawerShell>,
    /// 抽屉是否固定（固定时内容区让出右侧空间，不固定时浮在页面上）
    pub drawer_pinned: Cell<bool>,
    /// 设置抽屉
    pub settings_drawer: Retained<crate::drawer::DrawerShell>,
    /// 状态抽屉
    pub stats_drawer: Retained<crate::drawer::DrawerShell>,
    /// 收藏抽屉
    pub bookmarks_drawer: Retained<crate::drawer::DrawerShell>,
    /// 历史抽屉
    pub history_drawer: Retained<crate::drawer::DrawerShell>,
    /// 历史按钮（工具栏）
    pub history_btn: Retained<NSButton>,
    /// 脚本抽屉（用户脚本列表 + 编辑器）
    pub scripts_drawer: Retained<crate::drawer::DrawerShell>,
    /// 脚本按钮（工具栏）
    pub scripts_btn: Retained<NSButton>,
    /// 抽屉左边缘的宽度拖拽手柄/边线
    pub drawer_resize: Retained<crate::drawer::DrawerResizeHandle>,
    /// 拖宽时盖在页面或抽屉上的半透明蒙版
    pub drawer_resize_mask: Retained<crate::drawer::DrawerResizeMask>,
    /// 状态按钮（内存占用面板）
    pub stats_btn: Retained<NSButton>,
    /// 收藏栏的滑动容器（高度 0..BM_BAR_H，clipsToBounds）
    pub bm_container: Retained<NSView>,
    pub bmbar: Retained<NSView>,
    /// 「»」按钮弹出的菜单：放不下的收藏，每项带子菜单
    pub bm_overflow_menu: RefCell<Option<Retained<NSMenu>>>,
    /// 「»」菜单当前列出的收藏序号；这个集合变了才重建菜单
    pub bm_overflow_items: RefCell<Vec<usize>>,
    /// 收藏栏是否已经完全展开
    pub bm_shown: Cell<bool>,
    /// 鼠标离开后计划收起的时刻
    pub bm_hide_at: Cell<Option<Instant>>,
    /// 动画状态：(开始时间, 起始高度, 目标高度)
    pub bm_anim: Cell<Option<(Instant, f64, f64)>>,
    pub bm_timer: RefCell<Option<Retained<objc2_foundation::NSTimer>>>,
    /// 本地鼠标移动监听（用于判断是否在地址栏/收藏栏上）
    pub bm_monitor: RefCell<Option<Retained<objc2::runtime::AnyObject>>>,
    pub status: Retained<NSTextField>,
    pub bookmarks: Rc<Bookmarks>,
    /// 加密历史库；未开启历史记录时为 None（连 history.db 都不创建）
    pub history: RefCell<Option<lite_core::history::History>>,
    /// 最近一次写进历史的 (url, title)：标题稍后才解析出来时补写
    pub last_recorded: RefCell<(String, String)>,
    pub tabs: RefCell<Vec<Rc<Tab>>>,
    pub current: Cell<usize>,
    /// 设置：整个进程共用的一份（见 [`SharedPrefs`]），别的窗口改了这里读到的就是新值
    pub prefs: SharedPrefs,
    /// 当前会话的 data store（隐私=nonPersistent / 磁盘=default）
    pub data_store: Retained<WKWebsiteDataStore>,
    /// 状态轮询定时器（读 title/url/进度/前进后退）
    pub poll_timer: RefCell<Option<Retained<objc2_foundation::NSTimer>>>,
    /// 上一次后台标签休眠检查的时刻：每个窗口各记各的，不然多窗口时一个窗口刚查过，
    /// 别的窗口这一轮就被降频挡掉了
    pub last_sleep_check: Cell<Option<Instant>>,
}

thread_local! {
    /// 多窗口注册表：每个窗口一个 Shell；with_shell 取活动窗口
    static WINDOWS: RefCell<Vec<Rc<Shell>>> = RefCell::new(Vec::new());
    static ACTIVE: Cell<u64> = const { Cell::new(0) };
    static NEXT_WINDOW_ID: Cell<u64> = const { Cell::new(1) };
    /// 进程级共享的内存模式 data store：多窗口共享登录态/缓存（浏览器语义）
    static MEMORY_STORE: RefCell<Option<Retained<WKWebsiteDataStore>>> = const { RefCell::new(None) };
    /// 收藏全进程一份：任一窗口增删，其它窗口的收藏栏刷新即可见
    static GLOBAL_BOOKMARKS: RefCell<Option<Rc<Bookmarks>>> = const { RefCell::new(None) };
    /// 用户脚本全进程一份：任一窗口编辑，所有窗口的注入都跟着变
    static GLOBAL_SCRIPTS: RefCell<Option<Rc<lite_core::scripts::Scripts>>> = const { RefCell::new(None) };
    /// 全局鼠标监听只装一次，按事件所属窗口分发
    static BM_MONITOR: RefCell<Option<Retained<objc2::runtime::AnyObject>>> = const { RefCell::new(None) };
    static COOKIES_LOADED: Cell<bool> = const { Cell::new(false) };
}

/// 全部窗口（后台窗口的轮询/回调用）
pub fn all_shells() -> Vec<Rc<Shell>> {
    WINDOWS.with(|w| w.borrow().clone())
}

/// 进程级共享的用户脚本库（多窗口同一份脚本）
pub fn scripts_store() -> Rc<lite_core::scripts::Scripts> {
    GLOBAL_SCRIPTS.with(|b| {
        b.borrow_mut()
            .get_or_insert_with(lite_core::scripts::Scripts::new)
            .clone()
    })
}

/// localStorage 快照轮询：每 3 秒对「允许持久化」的标签 dump 一次全量 localStorage。
/// 只读 webview 当前真实 origin（暂缓导航的标签 webview 还在 about:blank，不能记到目标域名下）。
pub fn poll_localstorage_snapshots() {
    thread_local! {
        static TICK: Cell<u32> = const { Cell::new(0) };
    }
    let fire = TICK.with(|t| {
        let n = t.get() + 1;
        t.set(n);
        n % 10 == 0
    });
    if !fire {
        return;
    }
    let Some(active) = active_shell() else { return };
    if active.prefs.borrow().cache_backend == "disk" {
        return;
    }
    for sh in all_shells() {
        let tabs: Vec<Rc<Tab>> = sh.tabs.borrow().iter().cloned().collect();
        for t in tabs {
            let url = t.url.borrow().clone();
            let Some(origin) = crate::localstore::origin_of(&url) else { continue };
            if !sh.prefs.borrow().persist_policy(&url).1 {
                continue;
            }
            let Some(w) = t.webview() else { continue };
            let cur = unsafe { w.URL() }
                .and_then(|u| u.absoluteString())
                .map(|s| s.to_string())
                .unwrap_or_default();
            if crate::localstore::origin_of(&cur).as_deref() != Some(origin.as_str()) {
                continue;
            }
            let o = origin.clone();
            let block = block2::RcBlock::new(
                move |val: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
                    if let Some(s) = unsafe { val.as_ref() }.and_then(|v| v.downcast_ref::<NSString>()) {
                        crate::localstore::save_snapshot(&o, &s.to_string());
                    }
                },
            );
            unsafe {
                w.evaluateJavaScript_completionHandler(
                    &NSString::from_str(crate::localstore::DUMP_EXPR),
                    Some(&block),
                );
            }
        }
    }
}

/// 脚本保存/启用/停用/删除后：所有窗口所有标签重建注入（下一次导航生效；
/// 已打开的页面刷新一下立即生效）
pub fn refresh_all_user_scripts() {
    for sh in all_shells() {
        let tabs: Vec<Rc<Tab>> = sh.tabs.borrow().iter().cloned().collect();
        for t in tabs {
            if let Some(w) = t.webview() {
                let url = t.url.borrow().clone();
                sh.rebuild_page_injections(&w, &url);
            }
        }
    }
}

/// 活动窗口的 Shell；没有活动记录时取最近一个
pub fn active_shell() -> Option<Rc<Shell>> {
    WINDOWS.with(|w| {
        let ws = w.borrow();
        let active = ACTIVE.with(|a| a.get());
        ws.iter()
            .find(|s| s.id == active)
            .cloned()
            .or_else(|| ws.last().cloned())
    })
}

/// 面板/工具栏/菜单命令作用于活动窗口。
/// 注意：先 clone 出 Rc 再调闭包——闭包内可能关窗/改注册表，不能持有借用。
pub fn with_shell<R>(f: impl FnOnce(&Shell) -> R) -> Option<R> {
    active_shell().map(|sh| f(&sh))
}

pub fn set_active_window(id: u64) {
    ACTIVE.with(|a| a.set(id));
}

pub fn shell_for_window(win: &NSWindow) -> Option<Rc<Shell>> {
    let p = win as *const NSWindow;
    WINDOWS.with(|w| {
        w.borrow()
            .iter()
            .find(|s| std::ptr::eq(Retained::as_ptr(&s.window), p))
            .cloned()
    })
}

/// 后台窗口的页面回调不能误投活动窗：按 webview 跨窗定位所属 Shell
pub fn shell_for_webview(wv: &WKWebView) -> Option<Rc<Shell>> {
    all_shells()
        .into_iter()
        .find(|sh| sh.tab_for_webview(wv).is_some())
}

pub fn with_shell_for_webview<R>(wv: &WKWebView, f: impl FnOnce(&Shell) -> R) -> Option<R> {
    shell_for_webview(wv).map(|sh| f(&sh))
}

fn register_shell(sh: &Rc<Shell>) {
    WINDOWS.with(|w| w.borrow_mut().push(sh.clone()));
    set_active_window(sh.id);
}

/// 窗口关闭：移出注册表（页面已由 shutdown_pages 停掉）
pub fn unregister_shell(id: u64) {
    WINDOWS.with(|w| w.borrow_mut().retain(|s| s.id != id));
}

/// 读某个已安装应用的真实版本（/Applications 或 ~/Applications 下的 `<app>.app`）；
/// 没装返回 None。只读它的 Info.plist，不会加载或启动它。
fn installed_version(app: &str) -> Option<String> {
    use objc2_foundation::{NSBundle, NSString};
    let home = std::env::var("HOME").ok()?;
    let candidates = [
        format!("/Applications/{app}.app"),
        format!("{home}/Applications/{app}.app"),
    ];
    for path in candidates {
        let Some(bundle) = NSBundle::bundleWithPath(&NSString::from_str(&path)) else {
            continue;
        };
        let Some(version) = bundle.objectForInfoDictionaryKey(&NSString::from_str(
            "CFBundleShortVersionString",
        )) else {
            continue;
        };
        if let Ok(s) = version.downcast::<NSString>() {
            return Some(s.to_string());
        }
    }
    None
}

/// 本机已安装的各浏览器主版本：设置里选"XX 稳定版"时优先用真实版本号
pub(crate) fn installed_browsers() -> lite_core::ua::Installed {
    let major = |app: &str| installed_version(app).and_then(|v| lite_core::ua::parse_major(&v));
    lite_core::ua::Installed {
        chrome: major("Google Chrome"),
        edge: major("Microsoft Edge"),
        firefox: major("Firefox"),
    }
}

/// 虚拟键码 kVK_ANSI_W
const KEY_W: u16 = 0x0D;

/// 是不是 Cmd+W（不带 Shift / Option / Ctrl）。
/// 键码和字符二选一匹配：中文输入法下字符可能取不到，非 US 键盘布局下键码又对不上。
///
/// 只能在**键盘事件**上调用：`keyCode` / `charactersIgnoringModifiers` 对鼠标事件是非法的，
/// 调用会抛 ObjC 异常，这个事件就没了
fn is_cmd_w(flags: NSEventModifierFlags, chars: Option<&str>, key_code: u16) -> bool {
    let extra =
        NSEventModifierFlags::Shift | NSEventModifierFlags::Option | NSEventModifierFlags::Control;
    if !flags.contains(NSEventModifierFlags::Command) || flags.intersects(extra) {
        return false;
    }
    key_code == KEY_W || chars == Some("w")
}

// 主窗口：应用级快捷键在事件入口就处理。
// WKWebView 成为第一响应者时会在响应链里截走 Cmd 组合键，菜单上的快捷键收不到
// （Cmd+W 实测无效），所以这类按键不等菜单——窗口一收到就办。
define_class! {
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    pub struct LiteWindow;

    impl LiteWindow {
        #[unsafe(method(sendEvent:))]
        unsafe fn send_event(&self, event: &objc2_app_kit::NSEvent) {
            // 鼠标按下即切换活动窗：早于视图处理，也早于 becomeKey 通知，
            // 保证点老窗口时 with_shell 立刻作用于老窗口
            if matches!(
                event.r#type(),
                NSEventType::LeftMouseDown
                    | NSEventType::RightMouseDown
                    | NSEventType::OtherMouseDown
            ) {
                if let Some(sh) = shell_for_window(self) {
                    set_active_window(sh.id);
                }
            }
            // 这里经过的是窗口收到的**每一个**事件（各种鼠标、键盘、滚轮…）。
            // 只有 keyDown 才去读 keyCode / charactersIgnoringModifiers：它们对鼠标事件
            // 是非法的，会抛 ObjC 异常，事件随之被吞——曾经因此整个窗口点不动、没有 hover。
            // 这条路径由 examples/event_selftest.rs 守着
            if event.r#type() == NSEventType::KeyDown {
                let chars = event.charactersIgnoringModifiers().map(|s| s.to_string());
                if is_cmd_w(event.modifierFlags(), chars.as_deref(), event.keyCode()) {
                    shell_for_window(self).map(|sh| sh.close_current_tab());
                    return;
                }
            }
            // 兜底：点击落在抽屉/收藏栏范围内、命中测试却落到网页上时，直接吞掉，
            // 避免事件透传到下面页面（日志写到 click-debug.log，便于定位）
            if matches!(
                event.r#type(),
                NSEventType::LeftMouseDown
                    | NSEventType::LeftMouseUp
                    | NSEventType::RightMouseDown
                    | NSEventType::RightMouseUp
                    | NSEventType::OtherMouseDown
                    | NSEventType::OtherMouseUp
                    | NSEventType::ScrollWheel
            ) {
                let p = event.locationInWindow();
                if shell_for_window(self).map(|sh| sh.click_guard(p)).unwrap_or(false) {
                    return;
                }
            }
            // 任一抽屉显示且没固定时，点页面其它区域就收起（三个工具按钮交给它们自己切换）
            if event.r#type() == NSEventType::LeftMouseDown {
                let p = event.locationInWindow();
                let hide = shell_for_window(self).map(|sh| {
                    if sh.drawer_pinned.get() || !sh.any_drawer_visible() {
                        return false;
                    }
                    if !sh.drawer_resize.isHidden() {
                        let rp = sh.drawer_resize.convertPoint_fromView(p, None);
                        let rb = sh.drawer_resize.bounds();
                        if rp.x >= 0.0 && rp.x < rb.size.width && rp.y >= 0.0 && rp.y < rb.size.height {
                            return false;
                        }
                    }
                    for btn in [
                        &sh.star as &NSView,
                        &sh.download as &NSView,
                        &sh.stats_btn as &NSView,
                        &sh.history_btn as &NSView,
                        &sh.scripts_btn as &NSView,
                        &sh.gear as &NSView,
                    ] {
                        let bp = btn.convertPoint_fromView(p, None);
                        let bb = btn.bounds();
                        if bp.x >= 0.0 && bp.x < bb.size.width && bp.y >= 0.0 && bp.y < bb.size.height {
                            return false;
                        }
                    }
                    for d in [
                        &sh.download_drawer as &NSView,
                        &sh.bookmarks_drawer as &NSView,
                        &sh.history_drawer as &NSView,
                        &sh.settings_drawer as &NSView,
                        &sh.stats_drawer as &NSView,
                        &sh.scripts_drawer as &NSView,
                    ] {
                        if d.isHidden() {
                            continue;
                        }
                        let dp = d.convertPoint_fromView(p, None);
                        let db = d.bounds();
                        if dp.x >= 0.0 && dp.x < db.size.width && dp.y >= 0.0 && dp.y < db.size.height {
                            return false;
                        }
                    }
                    true
                })
                .unwrap_or(false);
                if hide {
                    shell_for_window(self).map(|sh| {
                        sh.download_drawer.setHidden(true);
                        sh.bookmarks_drawer.setHidden(true);
                        sh.history_drawer.setHidden(true);
                        sh.settings_drawer.setHidden(true);
                        sh.stats_drawer.setHidden(true);
                        sh.scripts_drawer.setHidden(true);
                        sh.apply_layout();
                    });
                }
            }
            let _: () = msg_send![super(self), sendEvent: event];
        }
    }
}

thread_local! {
    /// 光标设置序号：只有最后一次请求生效
    static CURSOR_SEQ: StdCell<u64> = const { StdCell::new(0) };
    /// 收藏栏内光标锁
    static BAR_CURSOR_TIMER: RefCell<Option<Retained<objc2_foundation::NSTimer>>> = const { RefCell::new(None) };
    /// 指针在抽屉/收藏栏上时，临时摘掉网页的 tracking area（否则网页会继续设光标）
    static WEB_TRACKING_SUSPENDED: StdCell<bool> = const { StdCell::new(false) };
    static WEB_AREAS: RefCell<Vec<(Retained<WKWebView>, Vec<Retained<objc2_app_kit::NSTrackingArea>>)>> =
        const { RefCell::new(Vec::new()) };
}

/// 在本次事件派发结束后设置光标（15ms 后），避免被下面 WKWebView 的
/// 页面光标覆盖，导致手型/箭头/文本光标来回闪。
pub fn set_cursor_after_event(hand: bool) {
    let seq = CURSOR_SEQ.with(|s| {
        let n = s.get().wrapping_add(1);
        s.set(n);
        n
    });
    let block = block2::RcBlock::new(move |_t: NonNull<objc2_foundation::NSTimer>| {
        if CURSOR_SEQ.with(|s| s.get()) != seq {
            return;
        }
        if with_shell(|sh| sh.pointer_over_resize_strip()).unwrap_or(false) {
            crate::drawer::set_resize_cursor();
            return;
        }
        if hand {
            objc2_app_kit::NSCursor::pointingHandCursor().set();
        } else {
            objc2_app_kit::NSCursor::arrowCursor().set();
        }
    });
    unsafe {
        objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
            0.015,
            false,
            &block,
        );
    }
}

fn ensure_bar_cursor_timer() {
    BAR_CURSOR_TIMER.with(|t| {
        if t.borrow().is_some() {
            return;
        }
        let block = block2::RcBlock::new(|_t: NonNull<objc2_foundation::NSTimer>| {
            let hidden = with_shell(|sh| sh.bm_container.isHidden()).unwrap_or(true);
            if hidden {
                stop_bar_cursor_timer();
                return;
            }
            if with_shell(|sh| sh.pointer_over_resize_strip()).unwrap_or(false) {
                crate::drawer::set_resize_cursor();
                return;
            }
            // 当前已是箭头就不再 set（NSCursor.set 有窗口服务器开销，100Hz 空转很浪费）
            let arrow = objc2_app_kit::NSCursor::arrowCursor();
            let cur = objc2_app_kit::NSCursor::currentCursor();
            if std::ptr::eq(Retained::as_ptr(&cur), Retained::as_ptr(&arrow)) {
                return;
            }
            arrow.set();
        });
        let timer = unsafe {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                0.01,
                true,
                &block,
            )
        };
        *t.borrow_mut() = Some(timer);
    });
}

fn stop_bar_cursor_timer() {
    BAR_CURSOR_TIMER.with(|t| {
        if let Some(timer) = t.borrow_mut().take() {
            timer.invalidate();
        }
    });
}

// flipped 容器视图（原点左上，简化自上而下布局）
define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }
    }
}

/// 收藏栏滑动容器：白底 + 底边分隔线，并裁剪溢出的子视图
pub struct BookmarkBarWrapIvars;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BookmarkBarWrapIvars]
    pub struct BookmarkBarWrap;

    impl BookmarkBarWrap {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
            let ta = objc2_app_kit::NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                self.bounds(),
                objc2_app_kit::NSTrackingAreaOptions::MouseEnteredAndExited
                    | objc2_app_kit::NSTrackingAreaOptions::MouseMoved
                    | objc2_app_kit::NSTrackingAreaOptions::ActiveAlways
                    | objc2_app_kit::NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &objc2_app_kit::NSEvent) {
            // 收藏栏下面可能还有抽屉（抽屉盖在收藏栏上方）：只有真正命中收藏栏时才锁光标
            let p = event.locationInWindow();
            let mine = self
                .window()
                .and_then(|w| w.contentView())
                .and_then(|root| root.hitTest(p))
                .map(|hit| {
                    let mut cur = Some(hit);
                    while let Some(v) = cur {
                        if std::ptr::eq(
                            Retained::as_ptr(&v) as *const NSView,
                            self as *const Self as *const NSView,
                        ) {
                            return true;
                        }
                        cur = unsafe { v.superview() };
                    }
                    false
                })
                .unwrap_or(false);
            if mine {
                ensure_bar_cursor_timer();
            } else {
                stop_bar_cursor_timer();
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            stop_bar_cursor_timer();
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            NSColor::whiteColor().setFill();
            NSBezierPath::fillRect(self.bounds());
            NSColor::colorWithSRGBRed_green_blue_alpha(0.90, 0.91, 0.92, 1.0).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(0.0, self.bounds().size.height - 1.0),
                NSSize::new(self.bounds().size.width, 1.0),
            ));
        }
    }

    unsafe impl NSObjectProtocol for BookmarkBarWrap {}
}

impl BookmarkBarWrap {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = BookmarkBarWrap::alloc(mtm).set_ivars(BookmarkBarWrapIvars);
        let v: Retained<Self> = unsafe { msg_send![super(this), init] };
        v.setClipsToBounds(true);
        v
    }
}

impl FlippedView {
    pub fn new(mtm: MainThreadMarker) -> Retained<NSView> {
        let v: Retained<FlippedView> = unsafe { msg_send![FlippedView::alloc(mtm), init] };
        v.into_super()
    }
}

/// SF Symbols 矢量图标
pub fn sf_icon(name: &str) -> Retained<objc2_app_kit::NSImage> {
    objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )
    .expect("SF Symbol 不存在")
}

/// 图标按钮（HoverButton：悬停变蓝，禁用灰），转回 NSButton 存入 Shell 字段
fn icon_btn(icon: &str, action: objc2::runtime::Sel, mtm: MainThreadMarker) -> Retained<NSButton> {
    let b = HoverButton::new(mtm);
    unsafe {
        b.setImage(Some(&sf_icon(icon)));
        b.setAction(Some(action));
    }
    b.into_super()
}

/// 物理内存字节数（hw.memsize），缓存配额百分比换算用
pub fn total_mem_bytes() -> u64 {
    let mut size: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    unsafe {
        libc::sysctlbyname(
            b"hw.memsize\0".as_ptr() as *const _,
            &mut size as *mut _ as *mut _,
            &mut len,
            std::ptr::null_mut(),
            0,
        );
    }
    size
}

/// 地址栏 cell：把文字行盒在 28pt 高的输入框里严格垂直居中。
/// NSTextFieldCell 默认把行画在内容区顶部，下方会留下明显空白。
pub struct AddressFieldCellIvars;

define_class! {
    #[unsafe(super(NSTextFieldCell))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AddressFieldCellIvars]
    struct AddressFieldCell;

    impl AddressFieldCell {
        #[unsafe(method(drawingRectForBounds:))]
        unsafe fn drawing_rect(&self, rect: NSRect) -> NSRect {
            let mut r: NSRect = msg_send![super(self), drawingRectForBounds: rect];
            if let Some(font) = self.font() {
                let line_h = font.ascender() - font.descender() + font.leading();
                if line_h > 0.0 {
                    r.origin.y = rect.origin.y + (rect.size.height - line_h) / 2.0;
                    r.size.height = line_h;
                }
            }
            r
        }

        #[unsafe(method(titleRectForBounds:))]
        unsafe fn title_rect(&self, rect: NSRect) -> NSRect {
            let mut r: NSRect = msg_send![super(self), titleRectForBounds: rect];
            if let Some(font) = self.font() {
                let line_h = font.ascender() - font.descender() + font.leading();
                if line_h > 0.0 {
                    r.origin.y = rect.origin.y + (rect.size.height - line_h) / 2.0;
                    r.size.height = line_h;
                }
            }
            r
        }

        /// 编辑/全选时字段编辑器（NSTextView）的框也要垂直居中
        #[unsafe(method(selectWithFrame:inView:editor:delegate:start:length:))]
        unsafe fn select_frame(
            &self,
            frame: NSRect,
            view: &NSView,
            editor: &NSText,
            delegate: Option<&objc2::runtime::AnyObject>,
            start: isize,
            length: isize,
        ) {
            let f = self.centered_frame(frame);
            let _: () = msg_send![super(self), selectWithFrame: f,
                inView: view,
                editor: editor,
                delegate: delegate,
                start: start,
                length: length];
        }

        #[unsafe(method(editWithFrame:inView:editor:delegate:event:))]
        unsafe fn edit_frame(
            &self,
            frame: NSRect,
            view: &NSView,
            editor: &NSText,
            delegate: Option<&objc2::runtime::AnyObject>,
            event: &objc2_app_kit::NSEvent,
        ) {
            let f = self.centered_frame(frame);
            let _: () = msg_send![super(self), editWithFrame: f,
                inView: view,
                editor: editor,
                delegate: delegate,
                event: event];
        }
    }

    unsafe impl NSObjectProtocol for AddressFieldCell {}
}

impl AddressFieldCell {
    fn centered_frame(&self, frame: NSRect) -> NSRect {
        let mut r = frame;
        if let Some(font) = self.font() {
            let line_h = font.ascender() - font.descender() + font.leading();
            if line_h > 0.0 {
                r.origin.y = frame.origin.y + (frame.size.height - line_h) / 2.0;
                r.size.height = line_h;
            }
        }
        r
    }
}

// 地址栏：聚焦时自动全选；第一次点进来也全选，之后再点是定位光标（像 Chrome）
define_class! {
    #[unsafe(super(NSTextField))]
    #[thread_kind = MainThreadOnly]
    pub struct AddressField;

    impl AddressField {
        #[unsafe(method(becomeFirstResponder))]
        unsafe fn become_first_responder(&self) -> Bool {
            let yes: Bool = msg_send![super(self), becomeFirstResponder];
            if yes.as_bool() {
                self.selectText(None);
            }
            yes
        }

        /// 点一下地址栏。系统的控件是把光标放到点击处，那样第一次点进来「聚焦时全选」就落空了。
        /// 原来没有焦点时补上整段选中：直接输入就是替换。已经在里面时不再全选——像 Chrome，
        /// 不然鼠标没法把光标放到中间。只有地址栏这样，对话框里的输入框不走这里
        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            // 得在交给 super 之前问：super 处理这一下时地址栏就拿得到焦点了
            let was_focused = self.currentEditor().is_some();
            let _: () = msg_send![super(self), mouseDown: event];
            if !was_focused {
                self.selectText(None);
            }
        }
    }
}

impl AddressField {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe {
            let field: Retained<AddressField> = msg_send![AddressField::alloc(mtm), init];
            // 用自定义 cell 替换默认 cell，并复制默认外观属性（字体/边框/颜色等）
            let cell_obj = AddressFieldCell::alloc(mtm).set_ivars(AddressFieldCellIvars);
            let cell: Retained<AddressFieldCell> = msg_send![super(cell_obj), init];
            if let Some(default_cell) = field.cell() {
                let d: &NSTextFieldCell =
                    &*(Retained::as_ptr(&default_cell) as *const NSTextFieldCell);
                cell.setFont(d.font().as_deref());
                cell.setBezeled(d.isBezeled());
                cell.setBezelStyle(d.bezelStyle());
                cell.setDrawsBackground(d.drawsBackground());
                cell.setBackgroundColor(d.backgroundColor().as_deref());
                cell.setTextColor(d.textColor().as_deref());
                cell.setEditable(d.isEditable());
                cell.setSelectable(d.isSelectable());
                cell.setWraps(d.wraps());
                cell.setUsesSingleLineMode(d.usesSingleLineMode());
                cell.setLineBreakMode(d.lineBreakMode());
                cell.setPlaceholderString(d.placeholderString().as_deref());
            }
            field.setCell(Some(&cell));
            field
        }
    }
}

/// 打开网页全屏（Fullscreen API）。WKWebView 默认是关的（SDK 头文件写明默认 NO），要使用方自己
/// 打开。不开的话页面里连 requestFullscreen 都没有，YouTube 点全屏提示"你的浏览器不支持全屏模式"。
/// examples/fullscreen_selftest.rs 守着这条路。
///
/// 这是 macOS 12.3 才有的公开接口，更早的系统上没有这个选择器，只能保持关闭
fn enable_page_fullscreen(config: &WKWebViewConfiguration) {
    unsafe {
        let prefs = config.preferences();
        let responds: Bool =
            msg_send![&prefs, respondsToSelector: sel!(setElementFullscreenEnabled:)];
        if responds.as_bool() {
            prefs.setElementFullscreenEnabled(true);
        }
    }
}

impl Shell {
    /// 建好壳并显示窗口
    pub fn create(initial_url: &str) -> Rc<Shell> {
        let sh = Shell::build(initial_url);
        sh.window.makeKeyAndOrderFront(None);
        sh
    }

    /// 建好壳但窗口不上屏（给不上屏的自检用）。显示窗口那一步留给 create
    pub fn build(initial_url: &str) -> Rc<Shell> {
        Shell::build_at(initial_url, NSPoint::new(0.0, 0.0), NSSize::new(1200.0, 800.0))
    }

    pub fn build_at(initial_url: &str, origin: NSPoint, size: NSSize) -> Rc<Shell> {
        let mtm = MainThreadMarker::new().unwrap();
        // 设置是进程里共用的一份：第一个窗口读文件，后面的窗口接着用
        let prefs = SharedPrefs::shared();
        let window_id = NEXT_WINDOW_ID.with(|n| {
            let id = n.get();
            n.set(id + 1);
            id
        });

        let (w, h) = (size.width, size.height);

        // data store：内存模式缓存仅存内存、重启清空（进程级共享 store）；磁盘模式缓存落盘、重启保留
        let data_store = if prefs.borrow().cache_backend == "memory" {
            MEMORY_STORE.with(|m| {
                let mut slot = m.borrow_mut();
                slot.get_or_insert_with(|| unsafe {
                    WKWebsiteDataStore::nonPersistentDataStore(mtm)
                })
                .clone()
            })
        } else {
            unsafe { WKWebsiteDataStore::defaultDataStore(mtm) }
        };

        let (window, tabbar, content, entry, back, fwd, reload, star, gear, download, stats_btn, drawer, settings_drawer, stats_drawer, bookmarks_drawer, history_drawer, history_btn, scripts_drawer, scripts_btn, drawer_resize, drawer_resize_mask, bm_container, bmbar, status) = unsafe {
            // 子类不自动继承父类的构造方法，按 Objective-C 的写法直接调同一个构造器
            let window: Retained<LiteWindow> = msg_send![
                super(LiteWindow::alloc(mtm).set_ivars(())),
                initWithContentRect: NSRect::new(origin, NSSize::new(w, h)),
                styleMask: NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ];
            let window: Retained<NSWindow> = window.into_super();
            // 窗口对象由 Shell 持有到进程结束。AppKit 默认"关闭即 release"，那会让 Shell 里
            // 留下一个悬垂引用（关窗口后点 dock 图标重开，就是在用已销毁的窗口）
            window.setReleasedWhenClosed(false);
            window.setTitle(&NSString::from_str("X1 Browser"));
            // 工具栏 / 收藏栏露出的就是窗口背景：让它等于激活标签的颜色，页签才和工具栏连成一体
            let bg = crate::tabbar::CHROME_BG;
            window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                bg.0, bg.1, bg.2, 1.0,
            )));
            // 标题栏并入标签栏（Chrome / Safari 的做法）：标题栏透明、不显示标题，
            // 内容顶到窗口上沿，红黄绿按钮浮在标签栏左侧（标签栏留了 LEFT_INSET）。
            // 窗口本身由标签栏空白处拖动，见 TabBar::mouse_down。
            window.setTitlebarAppearsTransparent(true);
            window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
            window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
            // 标签拖拽排序/撕离由 TabBar 自己处理（视图 mouseDownCanMoveWindow=NO
            // 挡住系统自动拖动）；窗体拖动由 TabBar 显式 performWindowDragWithEvent
            // 走系统原生拖拽循环。
            // movable=false：透明标题栏区域不做系统自动拖动（否则截走标签栏
            // 事件、排序/撕离全丢）。窗体拖动由 TabBar 显式 performWindowDragWithEvent
            // 走原生循环——探针验证 movable=false 下该 API 仍进入系统拖拽循环。
            window.setMovable(false);
            window.center();

            let root = FlippedView::new(mtm);
            root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
            root.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            window.setContentView(Some(&root));

            let tabbar = TabBar::new(mtm);
            tabbar.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, TABBAR_H)));
            tabbar.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
            root.addSubview(&tabbar);

            let ty = TABBAR_H + 6.0;
            let back = icon_btn("arrow.left", sel!(liteBack:), mtm);
            back.setFrame(NSRect::new(NSPoint::new(8.0, ty), NSSize::new(32.0, 28.0)));
            let fwd = icon_btn("arrow.right", sel!(liteForward:), mtm);
            fwd.setFrame(NSRect::new(NSPoint::new(44.0, ty), NSSize::new(32.0, 28.0)));
            let reload = icon_btn("arrow.clockwise", sel!(liteReload:), mtm);
            reload.setFrame(NSRect::new(NSPoint::new(80.0, ty), NSSize::new(32.0, 28.0)));

            let entry = AddressField::new(mtm).into_super();
            entry.setFrame(NSRect::new(NSPoint::new(120.0, ty), NSSize::new(w - 352.0, 28.0)));
            entry.setEditable(true);
            entry.setSelectable(true);
            entry.setPlaceholderString(Some(&NSString::from_str("输入网址或搜索词，回车打开")));
            entry.setAction(Some(sel!(liteNavigate:)));
            entry.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);

            let star = icon_btn("star", sel!(liteShowBookmarks:), mtm);
            star.setFrame(NSRect::new(NSPoint::new(w - 152.0, ty), NSSize::new(32.0, 28.0)));
            star.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            let gear = icon_btn("gear", sel!(liteShowSettings:), mtm);
            gear.setFrame(NSRect::new(NSPoint::new(w - 44.0, ty), NSSize::new(32.0, 28.0)));
            gear.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            // 下载按钮：设置齿轮左边，常驻（没有下载记录也可以点开看列表）
            let download = DownloadButton::new(mtm);
            download.setFrame(NSRect::new(NSPoint::new(w - 116.0, ty), NSSize::new(32.0, 28.0)));
            download.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);
            // 状态按钮（内存占用面板）：下载与设置之间
            let stats_btn = icon_btn("gauge", sel!(liteShowStats:), mtm);
            stats_btn.setFrame(NSRect::new(NSPoint::new(w - 80.0, ty), NSSize::new(32.0, 28.0)));
            stats_btn.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            let history_btn = icon_btn("clock.arrow.circlepath", sel!(liteShowHistory:), mtm);
            history_btn.setFrame(NSRect::new(NSPoint::new(w - 188.0, ty), NSSize::new(32.0, 28.0)));
            history_btn.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            // 脚本按钮（用户脚本抽屉）：历史左边
            let scripts_btn = icon_btn("curlybraces", sel!(liteShowScripts:), mtm);
            scripts_btn.setFrame(NSRect::new(NSPoint::new(w - 224.0, ty), NSSize::new(32.0, 28.0)));
            scripts_btn.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            root.addSubview(&back);
            root.addSubview(&fwd);
            root.addSubview(&reload);
            root.addSubview(&entry);
            root.addSubview(&star);
            root.addSubview(&download);
            root.addSubview(&stats_btn);
            root.addSubview(&history_btn);
            root.addSubview(&scripts_btn);
            root.addSubview(&gear);

            let bmbar = FlippedView::new(mtm);
            let by = TABBAR_H + TOOLBAR_H;
            bmbar.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, BM_BAR_H)));
            bmbar.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);

            let content = FlippedView::new(mtm);
            let cy = TABBAR_H + TOOLBAR_H;
            content.setFrame(NSRect::new(NSPoint::new(0.0, cy), NSSize::new(w, h - cy)));
            root.addSubview(&content);

            // 收藏栏浮在页面顶部（滑出时覆盖内容，不挤压页面）
            let bm_container = BookmarkBarWrap::new(mtm);
            bm_container.setFrame(NSRect::new(NSPoint::new(0.0, by), NSSize::new(w, 0.0)));
            bm_container.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
            bm_container.addSubview(&bmbar);
            bm_container.setHidden(true);
            root.addSubview(&bm_container);

            // 右侧下载抽屉：和下面的抽屉同一个容器（标题栏固定在顶部），内容是卡片列表；
            // 默认隐藏，点下载按钮开/关
            let drawer = crate::drawer::DrawerShell::new(mtm, "下载记录");
            drawer.set_show_clear(true);
            let drawer_w = crate::drawer::DRAWER_W;
            drawer.setFrame(NSRect::new(
                NSPoint::new(w - drawer_w, cy),
                NSSize::new(drawer_w, h - cy),
            ));
            drawer.setHidden(true);
            root.addSubview(&drawer);

            // 设置 / 状态：同样的右侧抽屉，内容分别是设置表单与内存面板
            let settings_drawer = crate::drawer::DrawerShell::new(mtm, "设置");
            settings_drawer.setFrame(NSRect::new(
                NSPoint::new(w - crate::drawer::DRAWER_W, cy),
                NSSize::new(crate::drawer::DRAWER_W, h - cy),
            ));
            settings_drawer.setHidden(true);
            root.addSubview(&settings_drawer);

            let stats_drawer = crate::drawer::DrawerShell::new(mtm, "状态");
            stats_drawer.setFrame(NSRect::new(
                NSPoint::new(w - crate::drawer::DRAWER_W, cy),
                NSSize::new(crate::drawer::DRAWER_W, h - cy),
            ));
            stats_drawer.setHidden(true);
            root.addSubview(&stats_drawer);

            let bookmarks_drawer = crate::drawer::DrawerShell::new(mtm, "收藏");
            bookmarks_drawer.setFrame(NSRect::new(
                NSPoint::new(w - crate::drawer::DRAWER_W, cy),
                NSSize::new(crate::drawer::DRAWER_W, h - cy),
            ));
            bookmarks_drawer.setHidden(true);
            root.addSubview(&bookmarks_drawer);

            let history_drawer = crate::drawer::DrawerShell::new(mtm, "历史");
            history_drawer.setFrame(NSRect::new(
                NSPoint::new(w - crate::drawer::DRAWER_W, cy),
                NSSize::new(crate::drawer::DRAWER_W, h - cy),
            ));
            history_drawer.setHidden(true);
            root.addSubview(&history_drawer);

            let scripts_drawer = crate::drawer::DrawerShell::new(mtm, "脚本");
            scripts_drawer.setFrame(NSRect::new(
                NSPoint::new(w - crate::drawer::DRAWER_W, cy),
                NSSize::new(crate::drawer::DRAWER_W, h - cy),
            ));
            scripts_drawer.setHidden(true);
            root.addSubview(&scripts_drawer);

            let drawer_resize = crate::drawer::DrawerResizeHandle::new(mtm);
            root.addSubview(&drawer_resize);

            let drawer_resize_mask = crate::drawer::DrawerResizeMask::new(mtm);
            drawer_resize_mask.setHidden(true);
            root.addSubview(&drawer_resize_mask);

            let status = NSTextField::new(mtm);
            status.setFrame(NSRect::new(NSPoint::new(w - 280.0, h - 30.0), NSSize::new(270.0, 22.0)));
            status.setEditable(false);
            status.setBezeled(false);
            status.setDrawsBackground(false);
            status.setHidden(true);
            status.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewMinYMargin,
            );
            root.addSubview(&status);

            (window, tabbar, content, entry, back, fwd, reload, star, gear, download, stats_btn, drawer, settings_drawer, stats_drawer, bookmarks_drawer, history_drawer, history_btn, scripts_drawer, scripts_btn, drawer_resize, drawer_resize_mask, bm_container, bmbar, status)
        };

        let history = if prefs.borrow().history_enabled {
            lite_core::history::History::open().ok()
        } else {
            None
        };
        let sh = Rc::new(Shell {
            id: window_id,
            window,
            tabbar,
            content,
            entry,
            back,
            fwd,
            reload,
            star,
            gear,
            download,
            stats_btn,
            download_drawer: drawer,
            drawer_pinned: Cell::new(false),
            settings_drawer,
            stats_drawer,
            bookmarks_drawer,
            history_drawer,
            history_btn,
            scripts_drawer,
            scripts_btn,
            drawer_resize,
            drawer_resize_mask,
            bm_container: bm_container.into_super(),
            bmbar,
            bm_overflow_menu: RefCell::new(None),
            bm_overflow_items: RefCell::new(Vec::new()),
            bm_shown: Cell::new(false),
            bm_hide_at: Cell::new(None),
            bm_anim: Cell::new(None),
            bm_timer: RefCell::new(None),
            bm_monitor: RefCell::new(None),
            status,
            bookmarks: GLOBAL_BOOKMARKS.with(|b| {
                b.borrow_mut().get_or_insert_with(Bookmarks::new).clone()
            }),
            history: RefCell::new(history),
            last_recorded: RefCell::new((String::new(), String::new())),
            tabs: RefCell::new(Vec::new()),
            current: Cell::new(0),
            prefs,
            data_store,
            poll_timer: RefCell::new(None),
            last_sleep_check: Cell::new(None),
        });
        register_shell(&sh);

        // 内存缓存模式下把上次加密保存的 Cookie 灌回去，再开始加载页面
        // 共享 store 只需首窗导入一次；撕离/后续窗口跳过阻塞导入（关键路径提速）
        if !COOKIES_LOADED.with(|f| f.get()) {
            crate::cookies::import_blocking(&sh.data_store);
            // 磁盘模式启动时按三档策略清掉不允许持久化的域（黑名单/关开关的常规域）
            crate::cookies::enforce_disk_policy(&sh.data_store);
            COOKIES_LOADED.with(|f| f.set(true));
        }
        crate::cookies::start(&sh.data_store);
        sh.install_bm_monitor();

        sh.wire_targets();
        sh.apply_layout();
        sh.refresh_bookmark_bar();
        crate::adblock::init();
        // 空 url = 撕离出的空壳：标签由移交方放入，不新建
        if !initial_url.is_empty() {
            sh.new_tab(initial_url);
        }
        sh.start_polling();
        sh
    }

    /// 把第 idx 个标签撕离成独立窗口：归属/两侧 current 由通用引擎决策，
    /// WKWebView 同实例移交给新窗口（不重载、保页面状态）。
    /// 返回新窗口；页面全屏中拒绝（全屏占用宿主窗口）。
    pub fn tear_off_tab(&self, idx: usize, grab_dx: f64, at: NSPoint) -> Option<Rc<Shell>> {
        if self
            .window
            .styleMask()
            .contains(objc2_app_kit::NSWindowStyleMask::FullScreen)
        {
            return None;
        }
        let tab = self.tabs.borrow().get(idx).cloned()?;
        let snapshot: Vec<(u64, String)> = self
            .tabs
            .borrow()
            .iter()
            .map(|t| (t.id, t.url.borrow().clone()))
            .collect();
        let engine = lite_core::session::Engine::new();
        let src = engine.window_from(&snapshot, self.current.get());
        let dst = engine.tear_off(tab.id, src.id)?;

        // 写回源窗：移除标签 + 引擎修正后的 current
        self.tabs.borrow_mut().remove(idx);
        let src_cur = src.current.get();
        if self.tabs.borrow().is_empty() {
            // 最后一个标签被拖走：源窗关闭（注册表收尾）
            self.dispose();
            self.window.close();
        } else {
            self.switch_tab(src_cur);
            self.apply_layout();
            self.tabbar.setNeedsDisplay(true);
        }

        // 新窗口尺寸同源窗；位置稍后用 setFrameOrigin 精确定（contentRect 与
        // frame 之间有标题栏换算差，直接设 frame 原点最可靠）
        let size = self.window.frame().size;
        let sh = Shell::build_at("", NSPoint::new(0.0, 0.0), size);
        sh.tabs.borrow_mut().push(tab.clone());
        if let Some(w) = tab.webview() {
            w.removeFromSuperview();
            sh.content.addSubview(&w);
        }
        tab.last_active.set(std::time::Instant::now());
        sh.switch_tab(0);
        sh.apply_layout();
        // 被拖标签的抓取点正好落在松手处：新窗 tab0 左缘 = TAB_START，
        // 抓取点 = 左缘 + grab_dx；标签栏垂直中心对准鼠标
        let fh = sh.window.frame().size.height;
        sh.window.setFrameOrigin(NSPoint::new(
            at.x - crate::tabbar::TAB_START - grab_dx,
            at.y - fh + crate::tabbar::TABBAR_H / 2.0,
        ));
        if self.window.isVisible() {
            // 强制前端激活：不能被老窗口挡住，否则用户无法判断是否分离成功
            sh.window.makeKeyAndOrderFront(None);
            sh.window.orderFrontRegardless();
            objc2_app_kit::NSApp(MainThreadMarker::new().unwrap()).activate();
            // 事件流结束后再断言一次前端（mouseUp 后续处理可能把老窗压回来）
            let win = sh.window.clone();
            let block = block2::RcBlock::new(move |_t: NonNull<objc2_foundation::NSTimer>| {
                win.makeKeyAndOrderFront(None);
                win.orderFrontRegardless();
            });
            unsafe {
                objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                    0.05, false, &block,
                );
            }
        }
        let _ = dst; // 会话快照仅用于决策，视图状态以壳为准
        Some(sh)
    }

    /// 工具栏/地址栏 target 指向 NSApp.delegate()
    fn wire_targets(&self) {
        let mtm = MainThreadMarker::new().unwrap();
        let app = objc2_app_kit::NSApp(mtm);
        let Some(delegate) = app.delegate() else { return };
        // 窗口 delegate：becomeKey 时切活动窗（sendEvent 之外的兜底路径）。
        // delegate 静态类型是 dyn NSApplicationDelegate，按 ObjC 消息设置
        unsafe {
            let _: () = msg_send![&self.window, setDelegate: &*delegate];
        }
        unsafe {
            let target: &objc2::runtime::AnyObject = delegate.as_ref();
            self.back.setTarget(Some(target));
            self.fwd.setTarget(Some(target));
            self.reload.setTarget(Some(target));
            self.entry.setTarget(Some(target));
            self.star.setTarget(Some(target));
            self.gear.setTarget(Some(target));
            self.stats_btn.setTarget(Some(target));
            self.history_btn.setTarget(Some(target));
            self.scripts_btn.setTarget(Some(target));
            // 关主窗口 = 退出应用（处理在 mac.rs 的 liteWindowWillClose:）
            let window: &objc2::runtime::AnyObject =
                &*(Retained::as_ptr(&self.window) as *const objc2::runtime::AnyObject);
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                target,
                sel!(liteWindowWillClose:),
                Some(NSWindowWillCloseNotification),
                Some(window),
            );
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                target,
                sel!(liteWindowDidResize:),
                Some(NSWindowDidResizeNotification),
                Some(window),
            );
        }
    }

    /// 新建标签并加载 URL（about:start → 内置起始页 HTML）
    pub fn new_tab(&self, url: &str) {
        let url = if url == START_URL { self.prefs.borrow().homepage.clone() } else { url.to_string() };
        // 例如启动时过滤关闭、之后在设置里开启：新建页面也要触发读取已有缓存
        crate::adblock::init();
        let mtm = MainThreadMarker::new().unwrap();
        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe { config.setWebsiteDataStore(&self.data_store) };
        // 广告过滤规则要在创建 webview 之前挂到配置上（WebKit 创建时会复制配置）
        crate::adblock::apply_to(&config);
        enable_page_fullscreen(&config);
        let webview = self.make_webview(&config);
        let tab = Rc::new(Tab::new(webview.clone(), url.clone()));
        let idx = self.attach_tab(tab.clone());
        self.load_in(&tab, &url);
        self.settle_tab(idx, &tab);
    }

    /// 显式新建标签（加号按钮 / Cmd+T）：建好后焦点落地址栏，直接可输入。
    /// 只有新标签真正切到前台才聚焦（尊重「自动切换新标签」偏好）；
    /// 收藏/历史/链接开新标签走 new_tab，不抢焦点。
    pub fn new_tab_focused(&self, url: &str) {
        let idx = self.tabs.borrow().len();
        self.new_tab(url);
        if self.current.get() == idx {
            self.focus_address();
        }
    }

    /// 焦点落地址栏（AddressField 聚焦时自动全选，可直接覆盖输入）
    pub fn focus_address(&self) {
        self.window.makeFirstResponder(Some(&self.entry));
    }

    /// 规则就绪（或失败）后释放暂缓的导航/刷新。先给既有 WebView 同步规则，再发请求。
    pub fn load_deferred_tabs(&self) {
        let tabs: Vec<Rc<Tab>> = self.tabs.borrow().iter().cloned().collect();
        for tab in tabs {
            let Some(url) = tab.deferred_url.borrow_mut().take() else {
                continue;
            };
            let Some(webview) = tab.webview() else {
                *tab.deferred_url.borrow_mut() = Some(url);
                continue;
            };
            crate::adblock::apply_to_webview(&webview);
            self.load_in(&tab, &url);
        }
    }

    /// 新窗口导航（target=_blank、window.open() 等）：建一个新标签，把它的 web view 交给 WebKit 去加载。
    /// 这里不能 loadRequest——WebKit 会在返回的 web view 里继续这次导航。
    /// configuration 必须原样拿来建 web view（WebKit 的要求；它是源标签配置的副本，
    /// data store 已带着）
    pub fn new_tab_for_navigation(
        &self,
        configuration: &WKWebViewConfiguration,
        url: &str,
    ) -> Retained<WKWebView> {
        let webview = self.make_webview(configuration);
        self.apply_ua_for_navigation(&webview, url);
        let tab = Rc::new(Tab::new(webview.clone(), url.to_string()));
        // 交出去之后 WebKit 立刻开始导航，didStart 回调可能赶不在这里设之前
        tab.loading.set(true);
        let idx = self.attach_tab(tab.clone());
        self.settle_tab(idx, &tab);
        webview
    }

    /// 把建好的标签放进内容区，返回它的序号
    fn attach_tab(&self, tab: Rc<Tab>) -> usize {
        let idx = self.tabs.borrow().len();
        self.tabs.borrow_mut().push(tab.clone());
        if let Some(w) = tab.webview() {
            self.content.addSubview(&w);
        }
        self.layout_webviews();
        idx
    }

    /// 新标签是否切到前台：第一个标签，或设置了自动切换；否则先隐藏
    fn settle_tab(&self, idx: usize, tab: &Rc<Tab>) {
        let first = idx == 0;
        let switch = first || self.prefs.borrow().auto_switch_new_tab;
        if switch {
            self.switch_tab(idx);
        } else {
            if let Some(w) = tab.webview() {
                w.setHidden(true);
            }
        }
        self.tabbar.setNeedsDisplay(true);
    }

    /// 创建配置好 delegate 的 WKWebView。config 由调用方给：普通标签是自建的（带 data store），
    /// 新窗口标签是 WebKit 传入的
    fn make_webview(&self, config: &WKWebViewConfiguration) -> Retained<WKWebView> {
        let mtm = MainThreadMarker::new().unwrap();
        unsafe {
            let b = self.content.bounds();
            let webview = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), b.size),
                config,
            );
            webview.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            // 浏览器标识按设置来（见 lite_core::ua）。默认声明成 Chrome：WKWebView 默认的
            // Safari 形态 UA 会被 bilibili 等站点判为"版本过低"。
            let ua = self.user_agent().map(|s| NSString::from_str(&s));
            webview.setCustomUserAgent(ua.as_deref());
            let nav = crate::delegates::shared_navigation_delegate();
            webview.setNavigationDelegate(Some(&nav));
            // 新窗口导航（target=_blank 等）要由 UI delegate 提供新 web view，否则 WebKit 取消导航
            let ui = crate::delegates::shared_ui_delegate();
            webview.setUIDelegate(Some(&ui));
            webview
        }
    }

    /// 当前设置对应的浏览器标识；None = 不伪装（用系统 WebView 默认的 UA）
    fn user_agent(&self) -> Option<String> {
        let preset = {
            let p = self.prefs.borrow();
            lite_core::ua::Preset::from_key(&p.ua_preset, p.ua_custom_major)
        };
        lite_core::ua::resolve_now(preset, &installed_browsers())
    }

    /// 某个 URL 应使用的标识：兼容站点强制用系统 WebView 标识（None），其余按设置
    fn user_agent_for_url(&self, url: &str) -> Option<String> {
        let (preset, sites) = {
            let p = self.prefs.borrow();
            (
                lite_core::ua::Preset::from_key(&p.ua_preset, p.ua_custom_major),
                p.ua_system_sites.clone(),
            )
        };
        if lite_core::ua::url_needs_system_ua(url, &sites) {
            None
        } else {
            lite_core::ua::resolve_now(preset, &installed_browsers())
        }
    }

    /// 地址栏是否正在编辑（field editor 存在即视为编辑中，含选中未输入）。
    /// 编辑中时轮询与导航回调都不得覆盖用户正在输入的文字。
    fn address_editing(&self) -> bool {
        self.entry.currentEditor().is_some()
    }

    /// 导航提交：立即把提交后的真实 URL 写进地址栏（重定向也能实时显示）
    pub fn sync_url_now(&self, webview: &WKWebView) {
        let Some(t) = self.tab_for_webview(webview) else { return };
        *t.pending_url.borrow_mut() = None;
        let Some(u) = (unsafe { webview.URL() }) else { return };
        let s = u.absoluteString().map(|s| s.to_string()).unwrap_or_default();
        let shown = if s.starts_with("data:") || s.starts_with("about:blank") {
            START_URL.to_string()
        } else {
            s
        };
        *t.url.borrow_mut() = shown.clone();
        let current = self
            .current_tab()
            .map(|c| Rc::ptr_eq(&c, &t))
            .unwrap_or(false);
        if current {
            if !self.address_editing() {
                self.entry.setStringValue(&NSString::from_str(&shown));
            }
            self.update_star();
        }
    }

    /// 主框架导航前按目标站点切换标识（兼容站点 ↔ 普通站点）
    pub fn apply_ua_for_navigation(&self, webview: &WKWebView, url: &str) {
        let ua = self.user_agent_for_url(url).map(|s| NSString::from_str(&s));
        unsafe { webview.setCustomUserAgent(ua.as_deref()) };
    }

    /// 导航前按三档策略恢复 localStorage（仅内存模式；磁盘模式 WebKit 自己持久化）。
    /// 只注入主框架：跨域 iframe 的 localStorage 属于它自己的 origin，不能灌父页快照。
    pub fn apply_localstorage_restore(&self, webview: &WKWebView, url: &str) {
        if self.prefs.borrow().cache_backend == "disk" {
            return;
        }
        if !self.prefs.borrow().persist_policy(url).1 {
            return;
        }
        let Some(origin) = crate::localstore::origin_of(url) else { return };
        let Some(src) = crate::localstore::restore_script(&origin) else { return };
        let mtm = MainThreadMarker::new().unwrap();
        unsafe {
            let us = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &NSString::from_str(&src),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
            );
            webview.configuration().userContentController().addUserScript(&us);
        }
    }

    /// 按目标 URL 重建用户脚本注入（主框架导航前调用）。
    /// configuration() 返回的是副本，但 userContentController 是同一个对象，
    /// 在这里增删脚本对该 webview 的后续导航生效。
    /// forMainFrameOnly=false：学习视频常嵌在 iframe 里，子框架也要注入。
    /// 统一重建页面注入（导航前调用）：用户脚本 + localStorage 恢复 + 自动化清单 + 临时注入。
    /// 一次 removeAll 后整体装配，避免多来源互相清除。
    pub fn rebuild_page_injections(&self, webview: &WKWebView, url: &str) {
        unsafe {
            webview.configuration().userContentController().removeAllUserScripts();
        }
        self.add_user_scripts(webview, url);
        self.apply_localstorage_restore(webview, url);
        crate::automation_bridge::add_manifest_scripts(webview, url);
        crate::automation_bridge::add_adhoc(webview);
    }

    /// 装配用户脚本（不清除；清除由 rebuild_page_injections 统一做）
    fn add_user_scripts(&self, webview: &WKWebView, url: &str) {
        let scripts = scripts_store().matching(url);
        let mtm = MainThreadMarker::new().unwrap();
        unsafe {
            let controller = webview.configuration().userContentController();
            for s in scripts {
                let time = match s.run_at {
                    lite_core::scripts::RunAt::Start => WKUserScriptInjectionTime::AtDocumentStart,
                    lite_core::scripts::RunAt::End => WKUserScriptInjectionTime::AtDocumentEnd,
                };
                let us = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(&s.code),
                    time,
                    false,
                );
                controller.addUserScript(&us);
            }
        }
    }

    /// 给所有已开标签换上当前标识（设置保存后调用；对后续请求生效，不重载页面）
    pub fn apply_user_agent_all(&self) {
        for t in self.tabs.borrow().iter() {
            let url = t.url.borrow().clone();
            if let Some(w) = t.webview() {
                self.apply_ua_for_navigation(&w, &url);
            }
        }
    }

    /// 抽屉的显示/固定状态或窗口尺寸变化后重新布局：
    /// 固定时内容区让出右侧抽屉的宽度（页面重新排版），未固定时抽屉浮在内容上。
    pub fn apply_layout(&self) {
        // 真正重排时蒙版必须收走：它只是拖动中的示意，不能留在新页面上
        self.drawer_resize_mask.hide();
        let Some(root) = self.window.contentView() else { return };
        let b = root.bounds();
        let (bm_visible, bm_auto_hide) = {
            let p = self.prefs.borrow();
            (p.bookmark_bar_visible, p.bookmark_bar_auto_hide)
        };
        // 常显（显示收藏栏 + 关自动隐藏）：收藏栏占据布局空间，页面下移，不遮挡内容；
        // 自动隐藏开：覆盖层，不挤压页面，悬停滑出、离开收起。
        let bm_pinned = bm_visible && !bm_auto_hide;
        let cy = TABBAR_H + TOOLBAR_H + if bm_pinned { BM_BAR_H } else { 0.0 };
        if bm_pinned {
            self.bm_hide_at.set(None);
            self.bm_anim.set(None);
            self.stop_bm_anim();
            self.bm_shown.set(true);
            self.bm_container.setHidden(false);
            self.set_bm_height(BM_BAR_H);
        }
        // 收藏栏是覆盖层（自动隐藏时）：布局只更新容器宽度/位置，不挤压页面
        if !bm_visible {
            self.bm_hide_at.set(None);
            self.bm_shown.set(false);
            self.bm_anim.set(None);
            self.stop_bm_anim();
            self.bm_container.setHidden(true);
            self.set_bm_height(0.0);
        } else if !bm_pinned {
            let bh = self.bm_container.frame().size.height;
            self.bm_container.setFrame(NSRect::new(
                NSPoint::new(0.0, cy),
                NSSize::new(b.size.width, bh),
            ));
        }
        let visible_kind = self.visible_drawer_kind();
        let drawer_w = visible_kind
            .map(|k| self.drawer_width(k))
            .unwrap_or(crate::drawer::DRAWER_W)
            .min(b.size.width);
        let docked = visible_kind.is_some() && self.drawer_pinned.get();
        let content_w = if docked {
            (b.size.width - drawer_w).max(0.0)
        } else {
            b.size.width
        };
        self.content.setFrame(NSRect::new(
            NSPoint::new(0.0, cy),
            NSSize::new(content_w, (b.size.height - cy).max(0.0)),
        ));
        let dh = (b.size.height - cy).max(0.0);
        for (view, kind) in [
            (&self.download_drawer, crate::drawer::Drawer::Downloads),
            (&self.bookmarks_drawer, crate::drawer::Drawer::Bookmarks),
            (&self.history_drawer, crate::drawer::Drawer::History),
            (&self.settings_drawer, crate::drawer::Drawer::Settings),
            (&self.stats_drawer, crate::drawer::Drawer::Stats),
            (&self.scripts_drawer, crate::drawer::Drawer::Scripts),
        ] {
            let w = self.drawer_width(kind).min(b.size.width);
            view.setFrame(NSRect::new(
                NSPoint::new(b.size.width - w, cy),
                NSSize::new(w, dh),
            ));
            view.layout_content();
        }
        // 左边缘拖拽/边线：放在抽屉左侧的页面区域，避免和条目 hover 跟踪区重叠
        if let Some(kind) = visible_kind {
            let w = self.drawer_width(kind).min(b.size.width);
            let x = (b.size.width - w - crate::drawer::RESIZE_EDGE).max(0.0);
            self.drawer_resize.setFrame(NSRect::new(
                NSPoint::new(x, cy),
                NSSize::new(crate::drawer::RESIZE_EDGE, dh),
            ));
            self.drawer_resize.setHidden(false);
        } else {
            self.drawer_resize.setHidden(true);
        }
        self.layout_webviews();
        crate::download_panel::relayout();
        // 收藏栏宽度跟着窗口变：放不下的按钮要收进「»」，或者从「»」里放回来
        self.layout_bookmark_bar();
        // 所有抽屉/收藏栏都收起后，恢复网页的 tracking（否则指针不再移动时网页悬停会一直失效）
        if !self.any_drawer_visible()
            && (self.bm_container.isHidden() || self.bm_container.frame().size.height <= 1.0)
        {
            self.resume_web_tracking();
        }
    }

    pub fn visible_drawer_kind(&self) -> Option<crate::drawer::Drawer> {
        if !self.download_drawer.isHidden() {
            Some(crate::drawer::Drawer::Downloads)
        } else if !self.bookmarks_drawer.isHidden() {
            Some(crate::drawer::Drawer::Bookmarks)
        } else if !self.history_drawer.isHidden() {
            Some(crate::drawer::Drawer::History)
        } else if !self.settings_drawer.isHidden() {
            Some(crate::drawer::Drawer::Settings)
        } else if !self.stats_drawer.isHidden() {
            Some(crate::drawer::Drawer::Stats)
        } else if !self.scripts_drawer.isHidden() {
            Some(crate::drawer::Drawer::Scripts)
        } else {
            None
        }
    }

    /// 每个抽屉各自的宽度（设置里有最小宽度限制）
    pub fn drawer_width(&self, kind: crate::drawer::Drawer) -> f64 {
        let p = self.prefs.borrow();
        (match kind {
            crate::drawer::Drawer::Downloads => p.drawer_downloads_w,
            crate::drawer::Drawer::Bookmarks => p.drawer_bookmarks_w,
            crate::drawer::Drawer::History => p.drawer_history_w,
            crate::drawer::Drawer::Settings => p.drawer_settings_w,
            crate::drawer::Drawer::Stats => p.drawer_stats_w,
            crate::drawer::Drawer::Scripts => p.drawer_scripts_w,
        }) as f64
    }

    /// 指针是否正压在抽屉左侧的调宽条上。
    /// 各列表的 10ms 光标定时器据此让位，否则会把 resize 光标改回箭头造成闪烁。
    pub fn pointer_over_resize_strip(&self) -> bool {
        if crate::drawer::resizing() {
            return true;
        }
        if self.drawer_resize.isHidden() {
            return false;
        }
        let p = self.window.mouseLocationOutsideOfEventStream();
        let rp = self.drawer_resize.convertPoint_fromView(p, None);
        let b = self.drawer_resize.bounds();
        rp.x >= 0.0 && rp.x < b.size.width && rp.y >= 0.0 && rp.y < b.size.height
    }

    /// 当前实际显示宽度（窗口比持久化宽度窄时会被裁到窗口宽）
    pub fn drawer_visible_width(&self, kind: crate::drawer::Drawer) -> f64 {
        let win_w = self
            .window
            .contentView()
            .map(|v| v.bounds().size.width)
            .unwrap_or(f64::MAX);
        self.drawer_width(kind).min(win_w)
    }

    fn drawer_min_width(kind: crate::drawer::Drawer) -> f64 {
        match kind {
            // 设置表单按 440 排版，窄了会裁控件
            crate::drawer::Drawer::Settings => 440.0,
            // 脚本编辑区（名称/规则/代码）窄了没法写
            crate::drawer::Drawer::Scripts => 380.0,
            _ => 320.0,
        }
    }

    /// 拖宽的目标宽度收在合理范围里：不窄于这类抽屉的最小宽度，给页面至少留 160
    fn clamped_resize_width(&self, kind: crate::drawer::Drawer, width: f64) -> f64 {
        let Some(root) = self.window.contentView() else { return width };
        let win_w = root.bounds().size.width;
        let min = Self::drawer_min_width(kind);
        let max = (win_w - 160.0).max(min);
        width.clamp(min, max).round()
    }

    /// 拖宽中只摆蒙版：拉宽盖蓝（抽屉左边多出来的那条），变窄盖红（抽屉最左边要去掉的那条）。
    /// 不改设置、不调用 apply_layout；返回夹取后的目标宽度，由拖柄记着，松手时一次应用
    pub fn preview_drawer_resize(&self, kind: crate::drawer::Drawer, start_w: f64, want: f64) -> f64 {
        let target = self.clamped_resize_width(kind, want);
        let drawer = match kind {
            crate::drawer::Drawer::Downloads => &self.download_drawer,
            crate::drawer::Drawer::Bookmarks => &self.bookmarks_drawer,
            crate::drawer::Drawer::History => &self.history_drawer,
            crate::drawer::Drawer::Settings => &self.settings_drawer,
            crate::drawer::Drawer::Stats => &self.stats_drawer,
            crate::drawer::Drawer::Scripts => &self.scripts_drawer,
        };
        let frame = drawer.frame();
        match lite_core::drawer_resize::mask(
            frame.origin.x as f32,
            frame.origin.y as f32,
            frame.size.height as f32,
            start_w as f32,
            target as f32,
        ) {
            Some((strip, mask)) => self.drawer_resize_mask.show(strip, mask),
            None => self.drawer_resize_mask.hide(),
        }
        target
    }

    /// 拖宽结束：按目标宽度更新内存、重排抽屉和页面；调用方随后写盘。
    /// 自检也用它直接设置宽度
    pub fn set_drawer_width_live(&self, kind: crate::drawer::Drawer, width: f64) {
        let width = self.clamped_resize_width(kind, width) as i32;
        {
            let mut p = self.prefs.borrow_mut();
            match kind {
                crate::drawer::Drawer::Downloads => p.drawer_downloads_w = width,
                crate::drawer::Drawer::Bookmarks => p.drawer_bookmarks_w = width,
                crate::drawer::Drawer::History => p.drawer_history_w = width,
                crate::drawer::Drawer::Settings => p.drawer_settings_w = width,
                crate::drawer::Drawer::Stats => p.drawer_stats_w = width,
                crate::drawer::Drawer::Scripts => p.drawer_scripts_w = width,
            }
        }
        self.apply_layout();
        match kind {
            crate::drawer::Drawer::Downloads => crate::download_panel::relayout_width(),
            crate::drawer::Drawer::Bookmarks => crate::bookmarks_panel::relayout_width_for(self.id),
            crate::drawer::Drawer::History => crate::history_panel::relayout_width_for(self.id),
            crate::drawer::Drawer::Stats => crate::stats::update_layout(),
            crate::drawer::Drawer::Scripts => crate::scripts_panel::relayout_width_for(self.id),
            // 设置页由 SettingsRoot 的布局回调 + autoresizing 适配宽度
            crate::drawer::Drawer::Settings => {}
        }
    }

    /// 松开拖拽后持久化宽度
    pub fn save_drawer_widths(&self) {
        self.prefs.borrow().save();
    }

    pub fn any_drawer_visible(&self) -> bool {
        !self.download_drawer.isHidden()
            || !self.bookmarks_drawer.isHidden()
            || !self.history_drawer.isHidden()
            || !self.settings_drawer.isHidden()
            || !self.stats_drawer.isHidden()
            || !self.scripts_drawer.isHidden()
    }

    /// 显示某个抽屉（隐藏其它两个），并重新布局
    /// 抽屉内容懒加载：首次打开才构建面板（撕离/建窗关键路径不背面板构建开销）
    fn ensure_drawer_content(&self, which: crate::drawer::Drawer) {
        use crate::drawer::Drawer;
        let mtm = MainThreadMarker::new().unwrap();
        let drawer = match which {
            Drawer::Downloads => &self.download_drawer,
            Drawer::Bookmarks => &self.bookmarks_drawer,
            Drawer::History => &self.history_drawer,
            Drawer::Settings => &self.settings_drawer,
            Drawer::Stats => &self.stats_drawer,
            Drawer::Scripts => &self.scripts_drawer,
        };
        if drawer.has_content() {
            return;
        }
        let view = match which {
            Drawer::Downloads => crate::download_panel::build_content(mtm),
            Drawer::Bookmarks => crate::bookmarks_panel::build_content_for(mtm, self.id),
            Drawer::History => crate::history_panel::build_content_for(mtm, self.id),
            Drawer::Settings => crate::settings::build_content_for(mtm, self.id),
            Drawer::Stats => crate::stats::build_content_for(mtm, self.id),
            Drawer::Scripts => crate::scripts_panel::build_content_for(mtm, self.id),
        };
        drawer.set_content(&view);
    }

    pub fn show_drawer(&self, which: crate::drawer::Drawer) {
        self.ensure_drawer_content(which);
        self.download_drawer.setHidden(true);
        self.bookmarks_drawer.setHidden(true);
        self.history_drawer.setHidden(true);
        self.settings_drawer.setHidden(true);
        self.stats_drawer.setHidden(true);
        self.scripts_drawer.setHidden(true);
        match which {
            crate::drawer::Drawer::Downloads => {
                self.download_drawer.setHidden(false);
                crate::download_panel::refresh();
            }
            crate::drawer::Drawer::Bookmarks => {
                self.bookmarks_drawer.setHidden(false);
                crate::bookmarks_panel::reset_editing_for(self.id);
                crate::bookmarks_panel::refresh_for(self.id);
            }
            crate::drawer::Drawer::History => {
                self.history_drawer.setHidden(false);
                crate::history_panel::reset_editing_for(self.id);
                crate::history_panel::refresh_for(self.id);
            }
            crate::drawer::Drawer::Settings => {
                self.settings_drawer.setHidden(false);
                crate::settings::refresh_values_for(self.id);
            }
            crate::drawer::Drawer::Stats => {
                self.stats_drawer.setHidden(false);
                crate::stats::refresh_data();
            }
            crate::drawer::Drawer::Scripts => {
                self.scripts_drawer.setHidden(false);
                crate::scripts_panel::refresh_for(self.id);
            }
        }
        self.apply_layout();
    }

    pub fn hide_drawer(&self, which: crate::drawer::Drawer) {
        match which {
            crate::drawer::Drawer::Downloads => self.download_drawer.setHidden(true),
            crate::drawer::Drawer::Bookmarks => self.bookmarks_drawer.setHidden(true),
            crate::drawer::Drawer::History => self.history_drawer.setHidden(true),
            crate::drawer::Drawer::Settings => self.settings_drawer.setHidden(true),
            crate::drawer::Drawer::Stats => self.stats_drawer.setHidden(true),
            crate::drawer::Drawer::Scripts => self.scripts_drawer.setHidden(true),
        }
        self.apply_layout();
    }

    pub fn toggle_drawer(&self, which: crate::drawer::Drawer) {
        let visible = match which {
            crate::drawer::Drawer::Downloads => !self.download_drawer.isHidden(),
            crate::drawer::Drawer::Bookmarks => !self.bookmarks_drawer.isHidden(),
            crate::drawer::Drawer::History => !self.history_drawer.isHidden(),
            crate::drawer::Drawer::Settings => !self.settings_drawer.isHidden(),
            crate::drawer::Drawer::Stats => !self.stats_drawer.isHidden(),
            crate::drawer::Drawer::Scripts => !self.scripts_drawer.isHidden(),
        };
        if visible {
            self.hide_drawer(which);
        } else {
            self.show_drawer(which);
        }
    }

    /// 内容区所有 webview 同步到 content bounds（含新建/切换）
    fn layout_webviews(&self) {
        let b = self.content.bounds();
        for t in self.tabs.borrow().iter() {
            if let Some(w) = t.webview() {
                // 页面全屏期间 WebKit 把这个 web view 挪进了它自己的容器（原位留一张占位视图），
                // 那里的尺寸由 WebKit 管，不能再按内容区去摆
                let in_content = unsafe {
                    w.superview().is_some_and(|s| {
                        std::ptr::eq(Retained::as_ptr(&s), Retained::as_ptr(&self.content))
                    })
                };
                if in_content {
                    w.setFrame(b);
                }
            }
        }
    }

    fn load_in(&self, tab: &Rc<Tab>, url: &str) {
        let target = normalize_input(url, self.prefs.borrow().search_prefix(), env!("CARGO_PKG_VERSION"));
        if crate::adblock::should_defer(&target) {
            // 所有地址栏/收藏/历史导航共用这道门：网络页不能绕过启动规则等待
            *tab.deferred_url.borrow_mut() = Some(target.clone());
            *tab.pending_url.borrow_mut() = Some(target.clone());
            *tab.url.borrow_mut() = target.clone();
            tab.loading.set(false);
            if let Some(w) = tab.webview() {
                unsafe { w.stopLoading(); };
            }
            if self.current_tab().is_some_and(|current| Rc::ptr_eq(&current, tab)) {
                self.entry.setStringValue(&NSString::from_str(&target));
            }
            return;
        }
        // 显式导航也要清掉旧等待，避免规则就绪时把更早的 about:blank 再加载回来
        *tab.deferred_url.borrow_mut() = None;
        if let Some(w) = tab.webview() {
            unsafe {
                let ua = self
                    .user_agent_for_url(&target)
                    .map(|s| NSString::from_str(&s));
                w.setCustomUserAgent(ua.as_deref());
                if url == START_URL || target == START_URL {
                    let html = NSString::from_str(&start_page_html("Cmd", env!("CARGO_PKG_VERSION")));
                    w.loadHTMLString_baseURL(&html, None);
                } else if let Some(nsurl) = NSURL::URLWithString(&NSString::from_str(&target)) {
                    let req = NSURLRequest::requestWithURL(&nsurl);
                    w.loadRequest(&req);
                }
                *tab.pending_url.borrow_mut() = Some(target.clone());
                *tab.url.borrow_mut() = target.clone();
                tab.loading.set(true);
            }
        }
        // 当前标签：点击收藏/历史等导航时，地址栏立刻显示目标，不等轮询
        let is_current = self
            .current_tab()
            .map(|c| Rc::ptr_eq(&c, tab))
            .unwrap_or(false);
        if is_current {
            let shown = if target == START_URL || target.starts_with("data:") {
                START_URL.to_string()
            } else {
                target
            };
            self.entry.setStringValue(&NSString::from_str(&shown));
        }
    }

    /// 拖拽排序：把 from 位置的标签移到 to（保持当前激活的仍是同一个标签）
    pub fn move_tab(&self, from: usize, to: usize) {
        let len = self.tabs.borrow().len();
        if from >= len || to >= len || from == to {
            return;
        }
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.remove(from);
            tabs.insert(to, tab);
        }
        let cur = self.current.get();
        let new_cur = if cur == from {
            to
        } else if from < cur && to >= cur {
            cur - 1
        } else if from > cur && to <= cur {
            cur + 1
        } else {
            cur
        };
        self.current.set(new_cur);
        self.tabbar.setNeedsDisplay(true);
    }

    /// 切换标签：旧视图隐藏、新视图显示（不重载），同步工具栏
    pub fn switch_tab(&self, idx: usize) {
        let new = {
            let tabs = self.tabs.borrow();
            let Some(new) = tabs.get(idx).cloned() else { return };
            let old = tabs.get(self.current.get()).cloned();
            (new, old)
        };
        let (new, old) = new;
        // 切回休眠的标签：重建 web view 并重载
        if new.suspended.get() {
            self.restore_tab(idx);
        }
        if let Some(old) = old {
            if let Some(w) = old.webview() {
                w.setHidden(true);
            }
            old.last_active.set(Instant::now());
        }
        if let Some(w) = new.webview() {
            w.setHidden(false);
        }
        new.last_active.set(Instant::now());
        self.current.set(idx);
        let url = new.url.borrow().clone();
        let shown = if url == START_URL || url.starts_with("data:") { START_URL } else { &url };
        self.entry.setStringValue(&NSString::from_str(shown));
        let title = new.title.borrow().clone();
        let shown = if title.is_empty() { "X1 Browser" } else { &title };
        self.window.setTitle(&NSString::from_str(shown));
        self.back.setEnabled(new.can_go_back.get());
        self.fwd.setEnabled(new.can_go_forward.get());
        self.tabbar.setNeedsDisplay(true);
        self.update_star();
    }

    /// 地址栏输入 → 规范化 → 当前标签导航
    pub fn navigate(&self, text: &str) {
        let url = normalize_input(text, self.prefs.borrow().search_prefix(), env!("CARGO_PKG_VERSION"));
        let Some(tab) = self.current_tab() else { return };
        // 「新标签打开」开关：地址栏回车保留当前页面；空白起始页则直接复用
        let new_tab_pref = self.prefs.borrow().new_tab_links;
        let blank = self.current_tab_is_new_page();
        if new_tab_pref && !blank && url != START_URL && !url.starts_with("data:text/html") {
            self.new_tab(&url);
            // 地址栏回车必须看到结果：即使用户关了「自动切换新标签」，这里也切过去
            let idx = self.tabs.borrow().len().saturating_sub(1);
            if self.current.get() != idx {
                self.switch_tab(idx);
            }
            self.entry.setStringValue(&NSString::from_str(&url));
            return;
        }
        if url == START_URL || url.starts_with("data:text/html") {
            self.load_in(&tab, START_URL);
        } else {
            self.load_in(&tab, &url);
        }
        let shown = if url == START_URL || url.starts_with("data:") { START_URL } else { &url };
        self.entry.setStringValue(&NSString::from_str(shown));
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        self.tabs.borrow().get(self.current.get()).cloned()
    }

    pub fn current_go_back(&self) {
        if let Some(w) = self.current_tab().and_then(|t| t.webview()) {
            unsafe { w.goBack(); }
        }
    }

    pub fn current_go_forward(&self) {
        if let Some(w) = self.current_tab().and_then(|t| t.webview()) {
            unsafe { w.goForward(); }
        }
    }

    pub fn current_reload(&self) {
        let Some(tab) = self.current_tab() else { return };
        let Some(w) = tab.webview() else { return };
        crate::adblock::init();
        let url = tab.url.borrow().clone();
        if crate::adblock::should_defer(&url) {
            // 冷启动后刚开启过滤：本次刷新等已有规则就绪，而不是再放行一次无规则页面
            if tab.deferred_url.borrow().is_none() {
                *tab.deferred_url.borrow_mut() = Some(url);
            }
            return;
        }
        // WKWebView 不会因全局编译了新列表就自动换掉已有规则；刷新前同步一次
        crate::adblock::apply_to_webview(&w);
        if let Some(url) = tab.deferred_url.borrow_mut().take() {
            // 等待期间用户关闭了过滤，或要刷新一个仍在等待的页面：按当前开关放行
            self.load_in(&tab, &url);
            return;
        }
        unsafe { w.reload(); }
    }

    /// 按偏移循环切换标签（Ctrl+Tab / Ctrl+Shift+Tab）
    pub fn cycle_tab(&self, delta: i32) {
        let n = self.tabs.borrow().len();
        if n < 2 { return; }
        let cur = self.current.get() as i32;
        let next = ((cur + delta).rem_euclid(n as i32)) as usize;
        self.switch_tab(next);
    }

    pub fn close_current_tab(&self) {
        self.close_tab(self.current.get());
    }

    /// 关闭指定标签：关掉页面、移除 webview，选相邻标签，最后一个关闭则退出
    pub fn close_tab(&self, idx: usize) {
        let mut tabs = self.tabs.borrow_mut();
        if idx >= tabs.len() { return; }
        let removed = tabs.remove(idx);
        drop(tabs);
        if let Some(w) = removed.webview() {
            unsafe {
                // 先断开回调：关闭过程中的回调不该再打到壳里（tab_for_webview 已经找不到它了）
                w.setNavigationDelegate(None);
                w.stopLoading();
                w.removeFromSuperview();
                // 最后关页面：关完之后不再给这个视图发任何消息
                Self::shut_down_page(&w);
            }
        }
        let tabs = self.tabs.borrow();
        if tabs.is_empty() {
            drop(tabs);
            // 多窗口：关本窗而不是退进程；若这是最后一个窗口则退出应用
            // （与红按钮路径的 ShouldTerminateAfterLastWindowClosed 语义一致，
            // 且不依赖 delegate 在场——exit_selftest 的子进程不装 delegate）
            self.dispose();
            if all_shells().is_empty() {
                objc2_app_kit::NSApp(MainThreadMarker::new().unwrap()).terminate(None);
            } else {
                self.window.close();
            }
            return;
        }
        let next = idx.min(tabs.len() - 1);
        drop(tabs);
        self.switch_tab(next);
    }

    /// 自检用：历史抽屉的热力条视图
    #[allow(dead_code)]
    pub fn history_drawer_heat_for_test(&self) -> Retained<NSView> {
        crate::history_panel::debug_heat_view()
    }

    /// 合并：把第 idx 个标签移入现有目标窗的 index 处（Chrome 拼合）。
    /// 归属/两侧 current 由通用引擎决策；WKWebView 同实例移交不重载。
    /// 源窗变空则关闭；目标窗成为活动窗。全屏窗拒绝。
    pub fn merge_tab_into(&self, idx: usize, target_id: u64, index: usize) -> bool {
        let fs = objc2_app_kit::NSWindowStyleMask::FullScreen;
        if self.window.styleMask().contains(fs) {
            return false;
        }
        let Some(target) = all_shells().into_iter().find(|s| s.id == target_id) else {
            return false;
        };
        if target.window.styleMask().contains(fs) || target.id == self.id {
            return false;
        }
        let Some(tab) = self.tabs.borrow().get(idx).cloned() else {
            return false;
        };
        let snap = |sh: &Shell| -> Vec<(u64, String)> {
            sh.tabs
                .borrow()
                .iter()
                .map(|t| (t.id, t.url.borrow().clone()))
                .collect()
        };
        let engine = lite_core::session::Engine::new();
        let src = engine.window_from(&snap(self), self.current.get());
        let dst = engine.window_from(&snap(&target), target.current.get());
        let Some(out) = engine.merge_tab(tab.id, src.id, dst.id, index) else {
            return false;
        };
        // 写回源窗
        self.tabs.borrow_mut().remove(idx);
        if out.source_empty {
            self.dispose();
            self.window.close();
        } else {
            self.switch_tab(out.source_current);
            self.apply_layout();
            self.tabbar.setNeedsDisplay(true);
        }
        // 写回目标窗 + 视图移交
        let at = out.target_current;
        target.tabs.borrow_mut().insert(at, tab.clone());
        if let Some(w) = tab.webview() {
            w.removeFromSuperview();
            target.content.addSubview(&w);
        }
        tab.last_active.set(std::time::Instant::now());
        target.switch_tab(at);
        target.apply_layout();
        target.tabbar.setNeedsDisplay(true);
        if target.window.isVisible() {
            target.window.makeKeyAndOrderFront(None);
        }
        true
    }

    /// 窗口销毁清理（幂等）：停页面、落盘 Cookie、移出注册表。
    /// 关最后标签与用户点红按钮两条路径共用；offscreen 窗口 close()
    /// 不发 willClose 通知，所以不能只依赖通知做清理。
    pub fn dispose(&self) {
        self.shutdown_pages();
        self.tabs.borrow_mut().clear();
        crate::cookies::flush_blocking(&self.data_store);
        unregister_shell(self.id);
    }

    /// 窗口关闭时停掉它全部标签的页面（后台窗口的音视频不能继续播）
    pub fn shutdown_pages(&self) {
        let tabs: Vec<Rc<Tab>> = self.tabs.borrow().clone();
        for t in tabs {
            if let Some(w) = t.webview() {
                unsafe {
                    w.setNavigationDelegate(None);
                    w.stopLoading();
                    w.removeFromSuperview();
                    Self::shut_down_page(&w);
                }
            }
        }
    }

    /// 关掉一个标签的页面。
    ///
    /// 这一步不能省：光把 web view 从视图里移走、再丢掉自己的引用，页面并不会跟着停——它什么时候
    /// 停，取决于 WKWebView 对象什么时候被销毁，而那不由壳决定（自动释放池、AppKit 在事件处理
    /// 期间的临时引用都会让它多活一阵）。2026-12-04 用户报「bilibili 播放视频时关掉那个标签，
    /// 视频还在后台继续播放」，就是这个原因。examples/close_tab_selftest.rs 守着这条路。
    ///
    /// 用 WebKit 的 _close：直接关闭页面、放掉页面进程，Safari 关标签页走的就是它。这是私有接口，
    /// 系统上没有的话退回到「导航到空白页」——旧页面同样会被卸载，只是页面进程要等视图对象
    /// 销毁才释放
    fn shut_down_page(webview: &WKWebView) {
        unsafe {
            let responds: objc2::runtime::Bool = msg_send![webview, respondsToSelector: sel!(_close)];
            if responds.as_bool() {
                let _: () = msg_send![webview, _close];
            } else {
                webview.loadHTMLString_baseURL(&NSString::from_str(""), None);
            }
        }
    }

    /// 后台标签休眠检查（由 0.3 秒轮询调用）：规则和 Windows 版共用（见 `lite_core::tab_sleep::plan`）。
    /// 非当前、超过设定时间（设置里 5 分钟～24 小时，或永不休眠）没看、且不在播放音视频的标签释放 web view；
    /// 内存紧张时不等到时间：系统内存有压力（10 秒），或者页面进程的占用超过预算（60 秒），先休眠最久没看的那个
    fn maybe_suspend_inactive(&self) {
        let minutes = self.prefs.borrow().tab_sleep_minutes;
        if minutes <= 0 {
            return;
        }
        // 降频到 5s：休眠粒度是 10s/60s/几分钟，没必要每 0.3s 做一次
        // sysctl(内存压力) + 每个标签一次 proc_pid_rusage(内存占用)。
        // 时刻记在这个窗口的壳上：多个窗口的定时器轮流进这里，共用一个时刻的话后到的窗口总被挡掉
        let now = Instant::now();
        if let Some(last) = self.last_sleep_check.get() {
            if now.duration_since(last) < lite_core::tab_sleep::CHECK_INTERVAL {
                return;
            }
        }
        self.last_sleep_check.set(Some(now));
        let current = self.current.get();
        // 系统内存压力（1 正常 / 2 警告 / 4 严重）与网页进程总占用：
        // 压力大或总占用超过预算时，不等设定时间就休眠最久没看的后台标签
        let pressure = crate::stats::memory_pressure_level();
        let budget = (total_mem_bytes() / 4).clamp(
            512 * 1024 * 1024,
            8 * 1024 * 1024 * 1024,
        );
        let over_budget = crate::stats::page_memory_total() > budget;
        let tabs = self.tabs.borrow();
        let status: Vec<lite_core::tab_sleep::TabStatus> = tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| lite_core::tab_sleep::TabStatus {
                current: i == current,
                suspended: tab.suspended.get(),
                loading: tab.loading.get(),
                idle: now.saturating_duration_since(tab.last_active.get()),
            })
            .collect();
        let plan = lite_core::tab_sleep::plan(minutes, pressure, over_budget, &status, |i| {
            tabs[i].webview().is_some_and(|w| is_playing_audio(&w))
        });
        for i in plan.defer {
            // 正在播放：顺延，等播放结束再考虑
            tabs[i].last_active.set(now);
        }
        if let Some(i) = plan.suspend {
            drop(tabs);
            self.suspend_tab(i);
        }
    }

    /// 休眠标签：关掉页面进程并释放 web view（保留标题/地址，切回时重载）
    fn suspend_tab(&self, idx: usize) {
        let tab = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.get(idx).cloned() else { return };
            tab
        };
        let Some(w) = tab.webview() else { return };
        unsafe {
            w.setNavigationDelegate(None);
            w.stopLoading();
            w.removeFromSuperview();
            Self::shut_down_page(&w);
        }
        *tab.webview.borrow_mut() = None;
        tab.suspended.set(true);
        tab.loading.set(false);
        self.tabbar.setNeedsDisplay(true);
    }

    /// 不上屏自检用：通过既有安全休眠路径制造当前标签无 WebView 的轮询状态。
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    #[allow(dead_code)] // 仅由不上屏 stats_selftest 调用，主程序不提供此测试入口。
    pub fn debug_suspend_current_tab(&self) {
        self.suspend_tab(self.current.get());
    }

    /// 恢复休眠标签：重建 web view 并按原地址重载
    fn restore_tab(&self, idx: usize) {
        let tab = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.get(idx).cloned() else { return };
            tab
        };
        if !tab.suspended.get() {
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe { config.setWebsiteDataStore(&self.data_store) };
        crate::adblock::apply_to(&config);
        enable_page_fullscreen(&config);
        let webview = self.make_webview(&config);
        webview.setHidden(true);
        *tab.webview.borrow_mut() = Some(webview.clone());
        tab.suspended.set(false);
        self.content.addSubview(&webview);
        self.layout_webviews();
        let url = tab.url.borrow().clone();
        if url.is_empty() || url == START_URL {
            self.load_in(&tab, START_URL);
        } else {
            self.load_in(&tab, &url);
        }
        self.set_status(Some("↻ 标签已从休眠中恢复"));
    }

    /// 按 webview 指针找标签（delegates 回调用）
    pub fn tab_for_webview(&self, webview: &WKWebView) -> Option<Rc<Tab>> {
        let p = webview as *const WKWebView;
        self.tabs
            .borrow()
            .iter()
            .find(|t| {
                t.webview
                    .borrow()
                    .as_ref()
                    .is_some_and(|w| std::ptr::eq(Retained::as_ptr(w), p))
            })
            .cloned()
    }

    /// 状态轮询：读 title/url/前进后退，同步 UI（当前标签）
    pub fn poll_current(&self) {
        // 后台标签的图标也可能已完成下载，不能等切到那个标签才处理结果
        crate::favicon::poll();
        crate::stats::tick();
        let Some(t) = self.current_tab() else { return };
        let Some(w) = t.webview() else { return };
        unsafe {
            let title = w.title().map(|s| s.to_string()).unwrap_or_default();
            if title != *t.title.borrow() {
                *t.title.borrow_mut() = title.clone();
                let shown = if title.is_empty() { "X1 Browser" } else { &title };
                self.window.setTitle(&NSString::from_str(shown));
                self.tabbar.setNeedsDisplay(true);
            }
            if let Some(u) = w.URL() {
                let s = u.absoluteString().map(|s| s.to_string()).unwrap_or_default();
                let mut shown = if s.starts_with("data:") || s.starts_with("about:blank") {
                    START_URL.to_string()
                } else {
                    s
                };
                // 暂缓期间 WebView 仍是 about:blank；地址栏和标签状态要继续显示真正目标
                if let Some(deferred) = t.deferred_url.borrow().clone() {
                    shown = deferred;
                }
                let loading = w.isLoading();
                let pending = t.pending_url.borrow().clone();
                let mut allow_update = true;
                if let Some(p) = pending {
                    if shown == p || !loading {
                        *t.pending_url.borrow_mut() = None;
                    } else {
                        // 还在加载、webview 仍报旧 URL：保持地址栏显示用户目标
                        allow_update = false;
                    }
                }
                if allow_update {
                    if shown != *t.url.borrow() {
                        *t.url.borrow_mut() = shown.clone();
                        self.update_star();
                    }
                    // 正在编辑地址栏时不覆盖用户输入（否则每 0.3s 清空正在输入的字符）
                    if !self.address_editing() && self.entry.stringValue().to_string() != shown {
                        self.entry.setStringValue(&NSString::from_str(&shown));
                    }
                }
            }
            let loading = w.isLoading();
            if loading != t.loading.get() {
                t.loading.set(loading);
                self.reload.setImage(Some(&sf_icon(if loading { "xmark" } else { "arrow.clockwise" })));
            }
            let cb = w.canGoBack();
            let cf = w.canGoForward();
            if cb != t.can_go_back.get() { t.can_go_back.set(cb); self.back.setEnabled(cb); }
            if cf != t.can_go_forward.get() { t.can_go_forward.set(cf); self.fwd.setEnabled(cf); }
        }
        // 下载进度：读进行中下载的进度值（变了才重绘按钮与列表）
        if crate::downloads::poll() {
            crate::download_panel::refresh();
        }
        // 广告过滤：后台转换/下载完成后在这里编译并挂载
        crate::adblock::poll();
        crate::settings::refresh_adblock_status_for(self.id);
        // 标题晚于 didFinish 到达时，补写历史标题（History 去重）。
        // 只补当前这条记录，不因为切换标签就把旧页面重新记一遍。
        if !t.loading.get() {
            let url = t.url.borrow().clone();
            let title = t.title.borrow().clone();
            let same = {
                let last = self.last_recorded.borrow();
                last.0 == url
            };
            if same {
                self.record_url_title(url, title);
            }
        }
        // 鼠标离开收藏栏/地址栏超过 2 秒 → 滑回收起
        if let Some(deadline) = self.bm_hide_at.get() {
            if Instant::now() >= deadline {
                self.bm_hide_at.set(None);
                if self.bm_shown.get() || self.bm_anim.get().is_some() {
                    self.animate_bookmark_bar(false);
                }
            }
        }
        // 后台标签休眠（超过设定时长没看、且不在播放音视频）
        self.maybe_suspend_inactive();
        // Cookie 变化（登录/退出）合并写盘
        crate::cookies::poll(&self.data_store);
    }

    fn start_polling(&self) {
        let mtm = MainThreadMarker::new().unwrap();
        let app = objc2_app_kit::NSApp(mtm);
        let Some(delegate) = app.delegate() else { return };
        let timer = unsafe {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.3, delegate.as_ref(), sel!(litePoll:), None, true,
            )
        };
        *self.poll_timer.borrow_mut() = Some(timer);
    }

    /// 点击兜底：点落在可见抽屉/收藏栏范围内，但命中测试落到其它地方（网页）时返回 true。
    /// 正常命中抽屉子视图时返回 false，让按钮/列表正常工作。
    pub fn click_guard(&self, p_window: NSPoint) -> bool {
        let Some(root) = self.window.contentView() else {
            return false;
        };
        // 拖拽条本身是有效控件：它位于抽屉外侧，不能被当成“点到了网页”吞掉
        if !self.drawer_resize.isHidden() {
            let sp = self.drawer_resize.convertPoint_fromView(p_window, None);
            let b = self.drawer_resize.bounds();
            if sp.x >= 0.0 && sp.x < b.size.width && sp.y >= 0.0 && sp.y < b.size.height {
                return false;
            }
        }
        let mut surfaces: Vec<&NSView> = Vec::new();
        for d in [
            &self.download_drawer as &NSView,
            &self.bookmarks_drawer as &NSView,
            &self.history_drawer as &NSView,
            &self.settings_drawer as &NSView,
            &self.stats_drawer as &NSView,
        ] {
            if !d.isHidden() {
                surfaces.push(d);
            }
        }
        if !self.bm_container.isHidden() && self.bm_container.frame().size.height > 1.0 {
            surfaces.push(&self.bm_container);
        }
        let hit: Option<Retained<NSView>> = root.hitTest(p_window);
        for surface in surfaces {
            let sp = surface.convertPoint_fromView(p_window, None);
            let b = surface.bounds();
            if sp.x < 0.0 || sp.x >= b.size.width || sp.y < 0.0 || sp.y >= b.size.height {
                continue;
            }
            // 命中视图是抽屉/收藏栏自身或它的子视图 → 正常
            let mut cur = hit.clone();
            while let Some(v) = cur {
                if std::ptr::eq(Retained::as_ptr(&v) as *const NSView, surface as *const NSView) {
                    return false;
                }
                cur = unsafe { v.superview() };
            }
            // 落在抽屉范围内却没命中抽屉 → 吞掉这次事件
            let class = hit
                .as_ref()
                .map(|v| unsafe {
                    let cls: &objc2::runtime::AnyClass = msg_send![&**v, class];
                    cls.name().to_string_lossy().to_string()
                })
                .unwrap_or_else(|| "(nil)".to_string());
            self.log_click_guard(p_window, &class);
            return true;
        }
        false
    }

    fn log_click_guard(&self, p: NSPoint, hit: &str) {
        // 默认不写盘；需要排查点击透传时用 LITE_CLICK_DEBUG=1 打开
        if std::env::var_os("LITE_CLICK_DEBUG").is_none() {
            return;
        }
        let path = lite_core::paths::config_dir().join("click-debug.log");
        if std::fs::metadata(&path).map(|m| m.len() > 200_000).unwrap_or(false) {
            let _ = std::fs::remove_file(&path);
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(f, "{secs} swallow p=({:.1},{:.1}) hit={}", p.x, p.y, hit);
        }
    }

    // ---- 收藏栏自动展开/收起 ----

    /// 本地鼠标移动监听：不依赖窗口子视图（鼠标在网页上也能收到）
    pub fn install_bm_monitor(&self) {
        // 监听是进程级的：只装一次，按事件所属窗口分发（多窗口各自调度收藏栏）
        if BM_MONITOR.with(|m| m.borrow().is_some()) {
            return;
        }
        let block = block2::RcBlock::new(|event: NonNull<objc2_app_kit::NSEvent>| {
            let e = unsafe { event.as_ref() };
            if e.r#type() == NSEventType::MouseMoved {
                let p = e.locationInWindow();
                let mtm = MainThreadMarker::new().unwrap();
                if let Some(win) = e.window(mtm) {
                    shell_for_window(&win).map(|sh| sh.note_mouse_position(p));
                }
            }
            event.as_ptr()
        });
        let token = unsafe {
            objc2_app_kit::NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::MouseMoved,
                &block,
            )
        };
        *self.bm_monitor.borrow_mut() = token.clone();
        BM_MONITOR.with(|m| *m.borrow_mut() = token);
    }

    /// 根据鼠标位置决定收藏栏展开/保持/计划收起
    pub fn note_mouse_position(&self, p_window: NSPoint) {
        let Some(root) = self.window.contentView() else { return };
        let p = root.convertPoint_fromView(p_window, None);
        // 指针在抽屉/收藏栏上时，暂停网页的 tracking（光标/悬停），离开后恢复
        if self.point_over_surface(p) {
            self.suspend_web_tracking();
        } else {
            self.resume_web_tracking();
        }
        if !self.prefs.borrow().bookmark_bar_visible {
            return;
        }
        if !self.prefs.borrow().bookmark_bar_auto_hide {
            return; // 常显：不做展开/收起调度
        }
        let ef = self.entry.frame();
        let in_address = p.x >= ef.origin.x - 6.0
            && p.x < ef.origin.x + ef.size.width + 6.0
            && p.y >= TABBAR_H
            && p.y < TABBAR_H + TOOLBAR_H;
        let cf = self.bm_container.frame();
        let in_bar = !self.bm_container.isHidden()
            && cf.size.height > 0.5
            && p.x >= 0.0
            && p.x < root.bounds().size.width
            && p.y >= cf.origin.y - 1.0
            && p.y < cf.origin.y + cf.size.height + 1.0;
        if in_address || in_bar {
            self.bm_hide_at.set(None);
            let showing = self.bm_shown.get()
                || self
                    .bm_anim
                    .get()
                    .map(|(_, _, to)| to > 1.0)
                    .unwrap_or(false);
            if !showing {
                self.animate_bookmark_bar(true);
            }
        } else if self.bm_shown.get() || self.bm_anim.get().is_some() {
            if self.bm_hide_at.get().is_none() {
                self.bm_hide_at.set(Some(Instant::now() + BM_HIDE_DELAY));
            }
        }
    }

    fn point_over_surface(&self, p_root: NSPoint) -> bool {
        for d in [
            &self.download_drawer as &NSView,
            &self.bookmarks_drawer as &NSView,
            &self.history_drawer as &NSView,
            &self.settings_drawer as &NSView,
            &self.stats_drawer as &NSView,
        ] {
            if d.isHidden() {
                continue;
            }
            let f = d.frame();
            if p_root.x >= f.origin.x
                && p_root.x < f.origin.x + f.size.width
                && p_root.y >= f.origin.y
                && p_root.y < f.origin.y + f.size.height
            {
                return true;
            }
        }
        if !self.bm_container.isHidden() && self.bm_container.frame().size.height > 1.0 {
            let f = self.bm_container.frame();
            if p_root.x >= f.origin.x
                && p_root.x < f.origin.x + f.size.width
                && p_root.y >= f.origin.y
                && p_root.y < f.origin.y + f.size.height
            {
                return true;
            }
        }
        if !self.drawer_resize.isHidden() {
            let f = self.drawer_resize.frame();
            if p_root.x >= f.origin.x
                && p_root.x < f.origin.x + f.size.width
                && p_root.y >= f.origin.y
                && p_root.y < f.origin.y + f.size.height
            {
                return true;
            }
        }
        false
    }

    fn suspend_web_tracking(&self) {
        if WEB_TRACKING_SUSPENDED.with(|s| s.get()) {
            return;
        }
        let mut saved: Vec<(Retained<WKWebView>, Vec<Retained<objc2_app_kit::NSTrackingArea>>)> =
            Vec::new();
        for tab in self.tabs.borrow().iter() {
            let Some(w) = tab.webview() else { continue };
            let mut removed = Vec::new();
            for ta in w.trackingAreas().iter() {
                let opts = ta.options().0;
                // MouseMoved(0x2) | CursorUpdate(0x4)：网页靠它们改光标/悬停
                if opts & (0x2 | 0x4) != 0 {
                    w.removeTrackingArea(&ta);
                    removed.push(ta);
                }
            }
            if !removed.is_empty() {
                saved.push((w, removed));
            }
        }
        WEB_AREAS.with(|a| *a.borrow_mut() = saved);
        WEB_TRACKING_SUSPENDED.with(|s| s.set(true));
    }

    fn resume_web_tracking(&self) {
        if !WEB_TRACKING_SUSPENDED.with(|s| s.get()) {
            return;
        }
        WEB_AREAS.with(|a| {
            for (w, areas) in a.borrow_mut().drain(..) {
                for ta in areas {
                    w.addTrackingArea(&ta);
                }
            }
        });
        WEB_TRACKING_SUSPENDED.with(|s| s.set(false));
    }

    fn set_bm_height(&self, h: f64) {
        let Some(root) = self.window.contentView() else { return };
        let w = root.bounds().size.width;
        let h = h.clamp(0.0, BM_BAR_H);
        self.bm_container.setFrame(NSRect::new(
            NSPoint::new(0.0, TABBAR_H + TOOLBAR_H),
            NSSize::new(w, h),
        ));
        // 让收藏栏跟着容器下边缘一起下移，视觉上是「从地址栏下方滑出」，
        // 而不是把内容从上往下「卷开」。
        self.bmbar.setFrame(NSRect::new(
            NSPoint::new(0.0, h - BM_BAR_H),
            NSSize::new(w, BM_BAR_H),
        ));
    }

    fn animate_bookmark_bar(&self, show: bool) {
        if show && !self.prefs.borrow().bookmark_bar_visible {
            return;
        }
        let from = self.bm_container.frame().size.height;
        let to = if show { BM_BAR_H } else { 0.0 };
        if show {
            self.bm_container.setHidden(false);
        }
        self.bm_anim.set(Some((Instant::now(), from, to)));
        self.ensure_bm_anim();
    }

    fn ensure_bm_anim(&self) {
        if self.bm_timer.borrow().is_some() {
            return;
        }
        let win = self.window.clone();
        let block = block2::RcBlock::new(move |_timer: NonNull<objc2_foundation::NSTimer>| {
            shell_for_window(&win).map(|sh| sh.tick_bookmark_bar_anim());
        });
        let timer = unsafe {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                1.0 / 60.0,
                true,
                &block,
            )
        };
        *self.bm_timer.borrow_mut() = Some(timer);
    }

    fn stop_bm_anim(&self) {
        if let Some(timer) = self.bm_timer.borrow_mut().take() {
            timer.invalidate();
        }
    }

    /// 动画定时器（60Hz，只有滑动期间运行）
    pub fn tick_bookmark_bar_anim(&self) {
        let Some((start, from, to)) = self.bm_anim.get() else {
            self.stop_bm_anim();
            return;
        };
        let t = ((Instant::now().saturating_duration_since(start)).as_secs_f64() / BM_ANIM_SECS)
            .min(1.0);
        let eased = 1.0 - (1.0 - t) * (1.0 - t);
        self.set_bm_height(from + (to - from) * eased);
        if t >= 1.0 {
            self.bm_anim.set(None);
            self.bm_shown.set(to > 1.0);
            if to <= 0.0 {
                self.bm_container.setHidden(true);
                if !self.any_drawer_visible() {
                    self.resume_web_tracking();
                }
            }
            self.stop_bm_anim();
        }
    }

    // ---- 历史 ----

    /// 导航完成后记录（加密存 SQLite；内部页不记）。标题可能稍后才解析出来，
    /// 由 `poll_current` 在标题变化时再补写一次（History 自带 60 秒去重）。
    pub fn record_visit(&self, webview: &WKWebView) {
        self.record_url_title(
            unsafe {
                webview
                    .URL()
                    .and_then(|u| u.absoluteString())
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            },
            unsafe { webview.title().map(|s| s.to_string()).unwrap_or_default() },
        );
        // 历史新增：标脏历史面板缓存（下次 refresh 重查；翻页不受影响）
        crate::history_panel::invalidate_for(self.id);
    }

    pub fn record_url_title(&self, url: String, title: String) {
        // 开关、内部页、历史黑名单由 lite-core 统一判定（与 Windows 壳共用）
        if !self.prefs.borrow().should_record_history(&url) {
            return;
        }
        {
            let mut last = self.last_recorded.borrow_mut();
            if last.0 == url && last.1 == title {
                return;
            }
            *last = (url.clone(), title.clone());
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some(h) = self.history.borrow().as_ref() {
            h.add(&url, &title, ts);
        }
    }

    /// 这个站点是否在收藏夹里（图标库在关闭历史记录时只保留收藏的站点）
    pub fn site_is_bookmarked(&self, site: &str) -> bool {
        self.bookmarks
            .all()
            .iter()
            .any(|b| lite_core::icons::site_key(&b.url).as_deref() == Some(site))
    }

    /// 清空历史；返回白名单保留的条数（0 表示全清或没有白名单）。
    /// 图标库也是一份「去过哪些站」的记录：不在收藏夹、也不在白名单里的站点一并清掉。
    pub fn clear_history(&self) -> usize {
        let rules = lite_core::whitelist::parse(&self.prefs.borrow().clear_whitelist);
        let kept = match self.history.borrow().as_ref() {
            Some(h) => h.clear_except(&rules).1,
            None => 0,
        };
        crate::favicon::retain_sites(|site| {
            lite_core::whitelist::url_allowed(site, &rules) || self.site_is_bookmarked(site)
        });
        kept
    }

    /// 开关历史记录：打开时惰性创建加密库；关闭时释放句柄（已有记录保留）
    pub fn set_history_enabled(&self, on: bool) {
        let mut slot = self.history.borrow_mut();
        if on && slot.is_none() {
            *slot = lite_core::history::History::open().ok();
        } else if !on {
            slot.take();
            // 关掉历史记录后，磁盘与内存里的图标只保留收藏夹里的站点
            crate::favicon::retain_sites(|site| self.site_is_bookmarked(site));
        }
    }

    /// 清空网页数据：磁盘模式清缓存 + Cookie；内存模式清内存 Cookie。
    /// 无论哪种模式都删掉持久化的 cookies.enc。
    pub fn clear_site_data(&self, include_cache: bool) {
        crate::cookies::clear_all(&self.data_store);
        // localStorage 快照：白名单保留（不受清理影响），其余删除；
        // 已开标签的活 localStorage 也即时清掉（白名单域跳过）
        let wl = lite_core::whitelist::parse(&self.prefs.borrow().clear_whitelist);
        crate::localstore::clear_except(&wl);
        for sh in all_shells() {
            let tabs: Vec<Rc<Tab>> = sh.tabs.borrow().iter().cloned().collect();
            for t in tabs {
                let url = t.url.borrow().clone();
                if lite_core::whitelist::url_allowed(&url, &wl) {
                    continue;
                }
                if let Some(w) = t.webview() {
                    unsafe {
                        w.evaluateJavaScript_completionHandler(
                            &NSString::from_str(crate::localstore::CLEAR_EXPR),
                            None,
                        );
                    }
                }
            }
        }
        if include_cache {
            use objc2_foundation::{NSArray, NSDate, NSMutableArray, NSSet, NSString};
            let arr = NSMutableArray::<NSString>::array();
            for t in unsafe {
                [
                    objc2_web_kit::WKWebsiteDataTypeDiskCache,
                    objc2_web_kit::WKWebsiteDataTypeMemoryCache,
                    objc2_web_kit::WKWebsiteDataTypeOfflineWebApplicationCache,
                ]
            } {
                arr.addObject(t);
            }
            let arr_ref: &NSArray<NSString> =
                unsafe { &*(Retained::as_ptr(&arr) as *const NSArray<NSString>) };
            let set = NSSet::setWithArray(arr_ref);
            let rules = lite_core::whitelist::parse(&self.prefs.borrow().clear_whitelist);
            if rules.is_empty() {
                let since = NSDate::dateWithTimeIntervalSince1970(0.0);
                let block = block2::RcBlock::new(|| {});
                unsafe {
                    self.data_store
                        .removeDataOfTypes_modifiedSince_completionHandler(&set, &since, &block);
                }
            } else {
                // 有白名单：按记录域名逐条保留（displayName 即站点域名）
                let store = self.data_store.clone();
                let set2 = set.clone();
                let block = block2::RcBlock::new(
                    move |records: std::ptr::NonNull<objc2_foundation::NSArray<objc2_web_kit::WKWebsiteDataRecord>>| {
                        let records = unsafe { records.as_ref() };
                        let remove = NSMutableArray::<objc2_web_kit::WKWebsiteDataRecord>::array();
                        for r in records.iter() {
                            let name = unsafe { r.displayName() }.to_string();
                            if !lite_core::whitelist::host_allowed(&name, &rules) {
                                remove.addObject(&r);
                            }
                        }
                        if remove.count() > 0 {
                            let arr_ref: &NSArray<objc2_web_kit::WKWebsiteDataRecord> = &remove;
                            let done = block2::RcBlock::new(|| {});
                            unsafe {
                                store.removeDataOfTypes_forDataRecords_completionHandler(
                                    &set2, arr_ref, &done,
                                );
                            }
                        }
                    },
                );
                unsafe { self.data_store.fetchDataRecordsOfTypes_completionHandler(&set, &block) };
            }
        }
    }

    // ---- 收藏夹 ----

    /// 把当前页加入收藏（已存在则不动）
    pub fn add_bookmark_current(&self) {
        let Some(t) = self.current_tab() else { return };
        let url = t.url.borrow().clone();
        let title = t.title.borrow().clone();
        if url.is_empty() || url == START_URL || url.starts_with("data:") {
            return;
        }
        if self.bookmarks.add(&url, &title) {
            self.refresh_bookmark_bar();
            self.update_star();
        }
    }

    pub fn toggle_bookmark_current(&self) {
        let Some(t) = self.current_tab() else { return };
        let url = t.url.borrow().clone();
        let title = t.title.borrow().clone();
        if url.is_empty() || url == START_URL || url.starts_with("data:") {
            return;
        }
        self.bookmarks.toggle(&url, &title);
        self.refresh_bookmark_bar();
        self.update_star();
    }

    pub fn update_star(&self) {
        let url = self.current_tab().map(|t| t.url.borrow().clone()).unwrap_or_default();
        let marked = self.bookmarks.contains(&url);
        self.star.setImage(Some(&sf_icon(if marked { "star.fill" } else { "star" })));
    }

    /// 显示/隐藏横向收藏栏（隐藏只影响布局，不删任何数据）
    pub fn set_bookmark_bar_visible(&self, visible: bool) {
        {
            let mut p = self.prefs.borrow_mut();
            p.bookmark_bar_visible = visible;
            p.save();
        }
        if !visible {
            self.bm_shown.set(false);
            self.bm_hide_at.set(None);
            self.bm_anim.set(None);
            self.stop_bm_anim();
            self.bm_container.setHidden(true);
            self.set_bm_height(0.0);
        }
        if visible {
            self.refresh_bookmark_bar();
        }
        self.apply_layout();
    }

    pub fn refresh_bookmark_bar(&self) {
        if !self.prefs.borrow().bookmark_bar_visible {
            self.update_star();
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        let app = objc2_app_kit::NSApp(mtm);
        let delegate = app.delegate();
        let target: Option<&objc2::runtime::AnyObject> = delegate.as_ref().map(|d| d.as_ref());
        unsafe {
            for sub in self.bmbar.subviews().iter() {
                sub.removeFromSuperview();
            }
            let items = self.bookmarks.all();
            for (i, b) in items.iter().enumerate() {
                let shown: String = b.title.chars().take(20).collect();
                let hb = HoverButton::new(mtm);
                hb.setImage(Some(&crate::favicon::site_icon_or_globe(&b.url)));
                hb.setImagePosition(NSCellImagePosition::ImageLeading);
                hb.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                hb.setTitle(&NSString::from_str(&shown));
                hb.setAction(Some(sel!(liteOpenBookmark:)));
                let btn: Retained<NSButton> = hb.into_super();
                // 标题长过宽度上限时在末尾加省略号（默认是居中裁切，两头都被切）
                if let Some(cell) = btn.cell() {
                    cell.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                }
                // 按系统按钮量出的内容宽度排版（图标 + 文字）。图标固定 16pt，地球换成真图标时宽度不变
                let content_w = btn.cell().map_or(0.0, |cell| cell.cellSize().width);
                let w = crate::bookmark_bar::button_width(content_w);
                btn.setFrame(NSRect::new(
                    NSPoint::new(crate::bookmark_bar::START_X, 2.0),
                    NSSize::new(w, BM_BAR_H - 4.0),
                ));
                btn.setTag(i as isize);
                btn.setTarget(target);
                btn.setToolTip(Some(&NSString::from_str(&format!("{}\n{}", b.title, b.url))));
                let menu = NSMenu::new(mtm);
                let mk = |title: &str, action: objc2::runtime::Sel| {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm), &NSString::from_str(title), Some(action), &NSString::from_str(""));
                    item.setTag(i as isize);
                    item.setTarget(target);
                    menu.addItem(&item);
                };
                mk("在新标签页打开", sel!(liteBookmarkNewTab:));
                mk("编辑…", sel!(liteBookmarkRename:));
                mk("删除", sel!(liteBookmarkDelete:));
                btn.setMenu(Some(&menu));
                self.bmbar.addSubview(&btn);
            }
            // 放不下的收藏收进右端的「»」；全部放得下时隐藏（位置由 layout_bookmark_bar 定）
            let more = icon_btn("chevron.right.2", sel!(liteBookmarkOverflow:), mtm);
            more.setFrame(NSRect::new(
                NSPoint::new(0.0, 2.0),
                NSSize::new(crate::bookmark_bar::OVERFLOW_W, BM_BAR_H - 4.0),
            ));
            more.setTag(BM_OVERFLOW_TAG);
            more.setTarget(target);
            more.setToolTip(Some(&NSString::from_str("更多收藏")));
            more.setHidden(true);
            self.bmbar.addSubview(&more);
        }
        *self.bm_overflow_menu.borrow_mut() = None;
        self.bm_overflow_items.borrow_mut().clear();
        self.update_star();
        self.layout_bookmark_bar();
    }

    /// 收藏栏里的按钮：(收藏按钮，按收藏序号排好), 「»」。按 tag 区分。
    fn bookmark_bar_views(&self) -> (Vec<Retained<NSButton>>, Option<Retained<NSButton>>) {
        let mut buttons: Vec<(isize, Retained<NSButton>)> = Vec::new();
        let mut more = None;
        for sub in self.bmbar.subviews().iter() {
            let Ok(btn) = Retained::downcast::<NSButton>(sub.clone()) else {
                continue;
            };
            if btn.tag() == BM_OVERFLOW_TAG {
                more = Some(btn);
            } else {
                buttons.push((btn.tag(), btn));
            }
        }
        buttons.sort_by_key(|(tag, _)| *tag);
        (buttons.into_iter().map(|(_, btn)| btn).collect(), more)
    }

    /// 按收藏栏现在的宽度排按钮：放得下的显示，放不下的收进「»」。
    /// 收藏增删改、窗口宽度变化、收藏栏显示时调用。
    pub fn layout_bookmark_bar(&self) {
        if !self.prefs.borrow().bookmark_bar_visible {
            return;
        }
        let (buttons, more) = self.bookmark_bar_views();
        let widths: Vec<f64> = buttons.iter().map(|btn| btn.frame().size.width).collect();
        let lay = crate::bookmark_bar::layout(&widths, self.bmbar.frame().size.width);
        for (btn, &(_, x)) in buttons.iter().zip(&lay.visible) {
            btn.setFrameOrigin(NSPoint::new(x, 2.0));
            btn.setHidden(false);
        }
        for btn in buttons.iter().skip(lay.visible.len()) {
            btn.setHidden(true);
        }
        let Some(more) = more else { return };
        match lay.overflow_x {
            Some(x) => {
                more.setFrameOrigin(NSPoint::new(x, 2.0));
                more.setHidden(false);
                let hidden: Vec<usize> = (lay.visible.len()..buttons.len()).collect();
                self.sync_overflow_menu(&hidden);
            }
            None => more.setHidden(true),
        }
    }

    /// 「»」的菜单：放不下的收藏，每项带子菜单（打开 / 在新标签页打开 / 编辑… / 删除）。
    /// 放不下的集合没变就不重建。
    fn sync_overflow_menu(&self, hidden: &[usize]) {
        if *self.bm_overflow_items.borrow() == hidden {
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        let app = objc2_app_kit::NSApp(mtm);
        let delegate = app.delegate();
        let target: Option<&objc2::runtime::AnyObject> = delegate.as_ref().map(|d| d.as_ref());
        let items = self.bookmarks.all();
        let menu = NSMenu::new(mtm);
        unsafe {
            for &i in hidden {
                let Some(b) = items.get(i) else { continue };
                let empty = NSString::from_str("");
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&b.title),
                    None,
                    &empty,
                );
                item.setImage(Some(&crate::favicon::site_icon_or_globe(&b.url)));
                item.setTag(i as isize);
                let sub = NSMenu::new(mtm);
                for (title, action) in [
                    ("打开", sel!(liteOpenBookmark:)),
                    ("在新标签页打开", sel!(liteBookmarkNewTab:)),
                    ("编辑…", sel!(liteBookmarkRename:)),
                    ("删除", sel!(liteBookmarkDelete:)),
                ] {
                    let sub_item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(action),
                        &empty,
                    );
                    sub_item.setTag(i as isize);
                    sub_item.setTarget(target);
                    sub.addItem(&sub_item);
                }
                item.setSubmenu(Some(&sub));
                menu.addItem(&item);
            }
        }
        *self.bm_overflow_menu.borrow_mut() = Some(menu);
        *self.bm_overflow_items.borrow_mut() = hidden.to_vec();
    }

    /// 站点图标到了：收藏栏按钮与「»」菜单项换上新图标。图标都是 16pt，按钮宽度不变。
    pub fn update_bookmark_bar_icons(&self) {
        let items = self.bookmarks.all();
        let (buttons, _) = self.bookmark_bar_views();
        for (btn, b) in buttons.iter().zip(&items) {
            btn.setImage(Some(&crate::favicon::site_icon_or_globe(&b.url)));
        }
        let menu = self.bm_overflow_menu.borrow().clone();
        if let Some(menu) = menu {
            for k in 0..menu.numberOfItems() {
                let Some(item) = menu.itemAtIndex(k) else { continue };
                let Some(b) = items.get(item.tag() as usize) else { continue };
                item.setImage(Some(&crate::favicon::site_icon_or_globe(&b.url)));
            }
        }
    }

    /// 「»」：弹出放不下的收藏。菜单左上角贴着按钮的左下角，往下展开
    pub fn show_bookmark_overflow(&self, sender: &NSView) {
        let Some(menu) = self.bm_overflow_menu.borrow().clone() else { return };
        if menu.numberOfItems() == 0 {
            return;
        }
        let location = crate::bookmark_bar::menu_anchor(sender.bounds(), sender.isFlipped());
        menu.popUpMenuPositioningItem_atLocation_inView(None, location, Some(sender));
    }

    /// 打开一个外部地址（历史/收藏用）：new_tab=false 时在当前标签打开
    pub fn open_url(&self, url: &str, new_tab: bool) {
        if new_tab {
            self.new_tab(url);
        } else if let Some(t) = self.current_tab() {
            self.load_in(&t, url);
            self.entry.setStringValue(&NSString::from_str(url));
        }
    }

    /// 当前标签是否是刚新建、还没访问过实际网页的空白页
    pub fn current_tab_is_new_page(&self) -> bool {
        let Some(t) = self.current_tab() else { return false };
        let url = t.url.borrow();
        if url.is_empty()
            || *url == START_URL
            || url.starts_with("about:")
            || url.starts_with("data:")
        {
            return true;
        }
        // 自定义主页的新标签：当前地址是主页、且没有前进后退历史，也算「新标签页」
        let homepage = self.prefs.borrow().homepage.clone();
        *url == homepage && !t.can_go_back.get() && !t.can_go_forward.get()
    }

    /// 按收藏设置打开：空白新标签优先复用当前标签；其它情况看「新标签打开」开关
    pub fn open_bookmark_by_pref(&self, idx: usize) {
        let new_tab = self.prefs.borrow().new_tab_links && !self.current_tab_is_new_page();
        self.open_bookmark(idx, new_tab);
    }

    pub fn open_bookmark(&self, idx: usize, new_tab: bool) {
        let items = self.bookmarks.all();
        let Some(b) = items.get(idx) else { return };
        if new_tab {
            self.new_tab(&b.url);
        } else if let Some(t) = self.current_tab() {
            self.load_in(&t, &b.url);
        }
    }

    pub fn rename_bookmark_dialog(&self, idx: usize) {
        let items = self.bookmarks.all();
        let Some(b) = items.get(idx) else { return };
        let mtm = MainThreadMarker::new().unwrap();
        let alert = objc2_app_kit::NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str("编辑收藏"));
        alert.setInformativeText(&NSString::from_str("可以修改标题和网址"));

        let accessory = FlippedView::new(mtm);
        accessory.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(360.0, 92.0)));
        let mk_label = |text: &str, y: f64| {
            let f = NSTextField::new(mtm);
            f.setFrame(NSRect::new(NSPoint::new(0.0, y), NSSize::new(40.0, 20.0)));
            f.setStringValue(&NSString::from_str(text));
            f.setEditable(false);
            f.setBezeled(false);
            f.setDrawsBackground(false);
            accessory.addSubview(&f);
        };
        // 容器是翻转坐标（y 向下）：小 y 在上。标题行在上、网址行在下
        mk_label("标题", 30.0);
        mk_label("网址", 68.0);
        let title_field = NSTextField::new(mtm);
        title_field.setFrame(NSRect::new(NSPoint::new(44.0, 26.0), NSSize::new(300.0, 24.0)));
        title_field.setStringValue(&NSString::from_str(&b.title));
        accessory.addSubview(&title_field);
        let url_field = NSTextField::new(mtm);
        url_field.setFrame(NSRect::new(NSPoint::new(44.0, 64.0), NSSize::new(300.0, 24.0)));
        url_field.setStringValue(&NSString::from_str(&b.url));
        accessory.addSubview(&url_field);
        alert.setAccessoryView(Some(&accessory));

        alert.addButtonWithTitle(&NSString::from_str("确定"));
        alert.addButtonWithTitle(&NSString::from_str("取消"));
        if alert.runModal() != 1000 {
            return;
        }
        let mut url = url_field.stringValue().to_string();
        url = url.trim().to_string();
        if url.is_empty() {
            url = b.url.clone();
        } else if !url.contains("://")
            && !url.starts_with("about:")
            && !url.starts_with("file:")
            && !url.starts_with("data:")
        {
            url = format!("https://{url}");
        }
        let title = title_field.stringValue().to_string();
        match self.bookmarks.update(&b.url, &url, &title) {
            Ok(()) => {
                self.refresh_bookmark_bar();
                self.update_star();
                crate::bookmarks_panel::refresh_for(self.id);
            }
            Err(msg) => {
                let warn = objc2_app_kit::NSAlert::new(mtm);
                warn.setMessageText(&NSString::from_str(msg));
                warn.addButtonWithTitle(&NSString::from_str("好"));
                warn.runModal();
            }
        }
    }

    // ---- 缩放 / 状态 ----

    /// 缩放：delta=0 重置为 1.0，否则在当前 pageZoom 上叠加
    pub fn zoom_by(&self, delta: f64) {
        let Some(w) = self.current_tab().and_then(|t| t.webview()) else {
            return;
        };
        unsafe {
            let z = if delta == 0.0 {
                1.0
            } else {
                (w.pageZoom() + delta).clamp(0.3, 3.0)
            };
            w.setPageZoom(z);
        }
    }

    pub fn set_status(&self, msg: Option<&str>) {
        unsafe {
            match msg {
                Some(m) => {
                    self.status.setStringValue(&NSString::from_str(m));
                    self.status.setHidden(false);
                    let mtm = MainThreadMarker::new().unwrap();
                    let app = objc2_app_kit::NSApp(mtm);
                    if let Some(delegate) = app.delegate() {
                        objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                            3.0, delegate.as_ref(), sel!(liteClearStatus:), None, false);
                    }
                }
                None => self.status.setHidden(true),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_bare_cmd_w_matches() {
        use objc2_app_kit::{NSEventModifierFlags as F};
        const KEY_T: u16 = 0x11;
        let (cmd, none) = (F::Command, F::empty());
        // Cmd+W：按字符或按虚拟键码（中文输入法下字符可能取不到）都认
        assert!(super::is_cmd_w(cmd, Some("w"), 0));
        assert!(super::is_cmd_w(cmd, None, super::KEY_W));
        // 不带 Cmd / 带 Shift / 是别的键 / 多个字符：都不算
        assert!(!super::is_cmd_w(none, Some("w"), super::KEY_W));
        assert!(!super::is_cmd_w(cmd | F::Shift, Some("W"), super::KEY_W));
        assert!(!super::is_cmd_w(cmd, Some("t"), KEY_T));
        assert!(!super::is_cmd_w(cmd, Some("ww"), 0));
    }

    /// 本机装了的浏览器应能从它们的 Info.plist 读到真实版本（只读元数据，不启动它们），
    /// 且能解析出主版本；没装的为 None。无论装没装、装的哪款，各预设置出的标识都得可用。
    #[test]
    fn reads_installed_browsers_and_resolves_presets() {
        use lite_core::ua::Preset;
        let installed = objc2::rc::autoreleasepool(|_| super::installed_browsers());
        eprintln!("本机已装浏览器主版本: {installed:?}");
        assert!([installed.chrome, installed.edge, installed.firefox]
            .into_iter()
            .flatten()
            .all(|m| m >= 1));

        for key in ["chrome", "edge", "firefox", "custom"] {
            let ua = lite_core::ua::resolve_now(Preset::from_key(key, 0), &installed);
            assert!(ua.is_some_and(|u| u.starts_with("Mozilla/5.0")), "{key}");
        }
        // "不伪装"预设不产生 UA
        assert!(lite_core::ua::resolve_now(Preset::System, &installed).is_none());
    }
}
/// 页面是否正在播放音视频（WebKit 私有接口，取不到就按未播放处理）
fn is_playing_audio(webview: &WKWebView) -> bool {
    unsafe {
        let responds: Bool = msg_send![webview, respondsToSelector: sel!(_isPlayingAudio)];
        if !responds.as_bool() {
            return false;
        }
        let playing: Bool = msg_send![webview, _isPlayingAudio];
        playing.as_bool()
    }
}
