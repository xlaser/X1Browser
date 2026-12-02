//! macOS 壳：NSWindow + 标签栏 + 工具栏 + 内容区，内容区放系统 WKWebView。
//! 多标签：每标签一个 WKWebView，切换 = setHidden（不重载）。
//! 数据存储：隐私模式 nonPersistentDataStore（纯内存零落盘）/ 磁盘模式 defaultDataStore。
//! 布局用 flipped NSView（原点左上）：标签栏 36（兼作标题栏）→ 工具栏 40 → 收藏栏 28 → 内容区。

use crate::hover::HoverButton;
use crate::tabbar::{TabBar, TABBAR_H};
use lite_core::bookmarks::Bookmarks;
use lite_core::prefs::Prefs;
pub use lite_core::url::{normalize_input, start_page_html, START_URL};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSColor, NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem,
    NSTextField, NSView, NSWindow, NSWindowStyleMask, NSWindowWillCloseNotification,
    NSWindowTitleVisibility, NSTitlebarSeparatorStyle,
};
use objc2_foundation::{
    NSNotificationCenter, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub use lite_core::url::start_page_uri;

const TOOLBAR_H: f64 = 40.0;
const BM_BAR_H: f64 = 28.0;

/// 标签页：一个 WKWebView + 显示状态
pub struct Tab {
    pub webview: Retained<WKWebView>,
    pub title: RefCell<String>,
    pub url: RefCell<String>,
    pub loading: Cell<bool>,
    pub can_go_back: Cell<bool>,
    pub can_go_forward: Cell<bool>,
}

impl Tab {
    fn new(webview: Retained<WKWebView>, url: String) -> Self {
        Tab {
            webview,
            title: RefCell::new(String::new()),
            url: RefCell::new(url),
            loading: Cell::new(false),
            can_go_back: Cell::new(false),
            can_go_forward: Cell::new(false),
        }
    }
}

pub struct Shell {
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
    pub bmbar: Retained<NSView>,
    pub status: Retained<NSTextField>,
    pub bookmarks: Rc<Bookmarks>,
    pub tabs: RefCell<Vec<Rc<Tab>>>,
    pub current: Cell<usize>,
    pub prefs: RefCell<Prefs>,
    /// 当前会话的 data store（隐私=nonPersistent / 磁盘=default）
    pub data_store: Retained<WKWebsiteDataStore>,
    /// 状态轮询定时器（读 title/url/进度/前进后退）
    pub poll_timer: RefCell<Option<Retained<objc2_foundation::NSTimer>>>,
}

thread_local! {
    pub static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

pub fn with_shell<R>(f: impl FnOnce(&Shell) -> R) -> Option<R> {
    SHELL.with(|s| s.borrow().as_deref().map(f))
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

/// 主窗口：应用级快捷键在事件入口就处理。
/// WKWebView 成为第一响应者时会在响应链里截走 Cmd 组合键，菜单上的快捷键收不到
/// （Cmd+W 实测无效），所以这类按键不等菜单——窗口一收到就办。
define_class! {
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    pub struct LiteWindow;

    impl LiteWindow {
        #[unsafe(method(sendEvent:))]
        unsafe fn send_event(&self, event: &objc2_app_kit::NSEvent) {
            // 这里经过的是窗口收到的**每一个**事件（各种鼠标、键盘、滚轮…）。
            // 只有 keyDown 才去读 keyCode / charactersIgnoringModifiers：它们对鼠标事件
            // 是非法的，会抛 ObjC 异常，事件随之被吞——曾经因此整个窗口点不动、没有 hover。
            // 这条路径由 examples/event_selftest.rs 守着
            if event.r#type() == NSEventType::KeyDown {
                let chars = event.charactersIgnoringModifiers().map(|s| s.to_string());
                if is_cmd_w(event.modifierFlags(), chars.as_deref(), event.keyCode()) {
                    with_shell(|sh| sh.close_current_tab());
                    return;
                }
            }
            let _: () = msg_send![super(self), sendEvent: event];
        }
    }
}

/// flipped 容器视图（原点左上，简化自上而下布局）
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

impl FlippedView {
    pub fn new(mtm: MainThreadMarker) -> Retained<NSView> {
        let v: Retained<FlippedView> = unsafe { msg_send![FlippedView::alloc(mtm), init] };
        v.into_super()
    }
}

/// SF Symbols 矢量图标
pub fn sf_icon(name: &str) -> Retained<objc2_app_kit::NSImage> {
    unsafe {
        objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            None,
        )
        .expect("SF Symbol 不存在")
    }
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

/// 地址栏：聚焦时自动全选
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

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let _: () = msg_send![super(self), mouseDown: event];
            self.selectText(None);
        }
    }
}

impl AddressField {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![AddressField::alloc(mtm), init] }
    }
}

impl Shell {
    pub fn create(initial_url: &str) -> Rc<Shell> {
        let mtm = MainThreadMarker::new().unwrap();
        let prefs = Prefs::load();
        let (w, h) = (1200.0, 800.0);

        // data store：隐私模式纯内存零落盘；磁盘模式保留登录态
        let data_store = if prefs.cache_backend == "memory" {
            unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) }
        } else {
            unsafe { WKWebsiteDataStore::defaultDataStore(mtm) }
        };

        let (window, tabbar, content, entry, back, fwd, reload, star, gear, bmbar, status) = unsafe {
            // 子类不自动继承父类的构造方法，按 Objective-C 的写法直接调同一个构造器
            let window: Retained<LiteWindow> = msg_send![
                super(LiteWindow::alloc(mtm).set_ivars(())),
                initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)),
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
            entry.setFrame(NSRect::new(NSPoint::new(120.0, ty), NSSize::new(w - 260.0, 28.0)));
            entry.setEditable(true);
            entry.setSelectable(true);
            entry.setPlaceholderString(Some(&NSString::from_str("输入网址或搜索词，回车打开")));
            entry.setAction(Some(sel!(liteNavigate:)));
            entry.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);

            let star = icon_btn("star", sel!(liteToggleBookmark:), mtm);
            star.setFrame(NSRect::new(NSPoint::new(w - 132.0, ty), NSSize::new(32.0, 28.0)));
            star.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            let gear = icon_btn("gear", sel!(liteShowSettings:), mtm);
            gear.setFrame(NSRect::new(NSPoint::new(w - 96.0, ty), NSSize::new(32.0, 28.0)));
            gear.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            root.addSubview(&back);
            root.addSubview(&fwd);
            root.addSubview(&reload);
            root.addSubview(&entry);
            root.addSubview(&star);
            root.addSubview(&gear);

            let bmbar = FlippedView::new(mtm);
            let by = TABBAR_H + TOOLBAR_H;
            bmbar.setFrame(NSRect::new(NSPoint::new(0.0, by), NSSize::new(w, BM_BAR_H)));
            bmbar.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
            root.addSubview(&bmbar);

            let content = FlippedView::new(mtm);
            let cy = TABBAR_H + TOOLBAR_H + BM_BAR_H;
            content.setFrame(NSRect::new(NSPoint::new(0.0, cy), NSSize::new(w, h - cy)));
            content.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            root.addSubview(&content);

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

            (window, tabbar, content, entry, back, fwd, reload, star, gear, bmbar, status)
        };

        let sh = Rc::new(Shell {
            window,
            tabbar,
            content,
            entry,
            back,
            fwd,
            reload,
            star,
            gear,
            bmbar,
            status,
            bookmarks: Bookmarks::new(),
            tabs: RefCell::new(Vec::new()),
            current: Cell::new(0),
            prefs: RefCell::new(prefs),
            data_store,
            poll_timer: RefCell::new(None),
        });
        SHELL.with(|s| *s.borrow_mut() = Some(sh.clone()));

        sh.wire_targets();
        sh.refresh_bookmark_bar();
        sh.new_tab(initial_url);
        sh.start_polling();
        sh.window.makeKeyAndOrderFront(None);
        sh
    }

    /// 工具栏/地址栏 target 指向 NSApp.delegate()
    fn wire_targets(&self) {
        let mtm = MainThreadMarker::new().unwrap();
        let app = unsafe { objc2_app_kit::NSApp(mtm) };
        let Some(delegate) = app.delegate() else { return };
        unsafe {
            let target: &objc2::runtime::AnyObject = delegate.as_ref();
            self.back.setTarget(Some(target));
            self.fwd.setTarget(Some(target));
            self.reload.setTarget(Some(target));
            self.entry.setTarget(Some(target));
            self.star.setTarget(Some(target));
            self.gear.setTarget(Some(target));
            // 关主窗口 = 退出应用（处理在 mac.rs 的 liteWindowWillClose:）
            let window: &objc2::runtime::AnyObject =
                &*(Retained::as_ptr(&self.window) as *const objc2::runtime::AnyObject);
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                target,
                sel!(liteWindowWillClose:),
                Some(NSWindowWillCloseNotification),
                Some(window),
            );
        }
    }

    /// 新建标签并加载 URL（about:start → 内置起始页 HTML）
    pub fn new_tab(&self, url: &str) {
        let url = if url == START_URL { self.prefs.borrow().homepage.clone() } else { url.to_string() };
        let mtm = MainThreadMarker::new().unwrap();
        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe { config.setWebsiteDataStore(&self.data_store) };
        let webview = self.make_webview(&config);
        // 弹窗接管：注入 window.open 覆写脚本 + "popup" message handler
        self.setup_popup_script(&config);
        let tab = Rc::new(Tab::new(webview.clone(), url.clone()));
        let idx = self.attach_tab(tab.clone());
        self.load_in(&tab, &url);
        self.settle_tab(idx, &tab);
    }

    /// 新窗口导航（target=_blank 等）：建一个新标签，把它的 web view 交给 WebKit 去加载。
    /// 这里不能 loadRequest——WebKit 会在返回的 web view 里继续这次导航。
    /// configuration 必须原样拿来建 web view（WebKit 的要求；它是源标签配置的副本，
    /// data store 和弹窗脚本都已带着）
    pub fn new_tab_for_navigation(
        &self,
        configuration: &WKWebViewConfiguration,
        url: &str,
    ) -> Retained<WKWebView> {
        let webview = self.make_webview(configuration);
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
        unsafe { self.content.addSubview(&tab.webview) };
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
            unsafe { tab.webview.setHidden(true) };
        }
        self.tabbar.setNeedsDisplay(true);
    }

    /// 弹窗接管：往配置里注入 window.open 覆写脚本和 "popup" message handler
    fn setup_popup_script(&self, config: &WKWebViewConfiguration) {
        let mtm = MainThreadMarker::new().unwrap();
        unsafe {
            let ucc = config.userContentController();
            let handler = crate::delegates::shared_script_handler();
            ucc.addScriptMessageHandler_name(&handler, &NSString::from_str("popup"));
            let script = objc2_web_kit::WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                objc2_web_kit::WKUserScript::alloc(mtm),
                &NSString::from_str(crate::delegates::POPUP_JS),
                objc2_web_kit::WKUserScriptInjectionTime::AtDocumentStart,
                false,
            );
            ucc.addUserScript(&script);
        }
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

    /// 给所有已开标签换上当前标识（设置保存后调用；对后续请求生效，不重载页面）
    pub fn apply_user_agent_all(&self) {
        let ua = self.user_agent().map(|s| NSString::from_str(&s));
        for t in self.tabs.borrow().iter() {
            unsafe { t.webview.setCustomUserAgent(ua.as_deref()) };
        }
    }

    /// 内容区所有 webview 同步到 content bounds（含新建/切换）
    fn layout_webviews(&self) {
        let b = unsafe { self.content.bounds() };
        for t in self.tabs.borrow().iter() {
            unsafe { t.webview.setFrame(b) };
        }
    }

    fn load_in(&self, tab: &Rc<Tab>, url: &str) {
        let target = normalize_input(url, self.prefs.borrow().search_prefix());
        unsafe {
            if url == START_URL || target == START_URL {
                let html = NSString::from_str(&start_page_html("Cmd"));
                tab.webview.loadHTMLString_baseURL(&html, None);
            } else if let Some(nsurl) = NSURL::URLWithString(&NSString::from_str(&target)) {
                let req = NSURLRequest::requestWithURL(&nsurl);
                tab.webview.loadRequest(&req);
            }
            *tab.url.borrow_mut() = target;
            tab.loading.set(true);
        }
    }

    /// 切换标签：旧视图隐藏、新视图显示（不重载），同步工具栏
    pub fn switch_tab(&self, idx: usize) {
        let tabs = self.tabs.borrow();
        let Some(new) = tabs.get(idx).cloned() else { return };
        unsafe {
            if let Some(old) = tabs.get(self.current.get()) {
                old.webview.setHidden(true);
            }
            new.webview.setHidden(false);
            self.current.set(idx);
            let url = new.url.borrow().clone();
            let shown = if url == START_URL || url.starts_with("data:") { START_URL } else { &url };
            self.entry.setStringValue(&NSString::from_str(shown));
            let title = new.title.borrow().clone();
            let shown = if title.is_empty() { "X1 Browser" } else { &title };
            self.window.setTitle(&NSString::from_str(shown));
            self.back.setEnabled(new.can_go_back.get());
            self.fwd.setEnabled(new.can_go_forward.get());
        }
        drop(tabs);
        self.tabbar.setNeedsDisplay(true);
        self.update_star();
    }

    /// 地址栏输入 → 规范化 → 当前标签导航
    pub fn navigate(&self, text: &str) {
        let url = normalize_input(text, self.prefs.borrow().search_prefix());
        let Some(tab) = self.current_tab() else { return };
        if url == START_URL || url.starts_with("data:text/html") {
            self.load_in(&tab, START_URL);
        } else {
            self.load_in(&tab, &url);
        }
        unsafe {
            let shown = if url == START_URL || url.starts_with("data:") { START_URL } else { &url };
            self.entry.setStringValue(&NSString::from_str(shown));
        }
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        self.tabs.borrow().get(self.current.get()).cloned()
    }

    pub fn current_go_back(&self) {
        if let Some(t) = self.current_tab() {
            unsafe { t.webview.goBack(); }
        }
    }

    pub fn current_go_forward(&self) {
        if let Some(t) = self.current_tab() {
            unsafe { t.webview.goForward(); }
        }
    }

    pub fn current_reload(&self) {
        if let Some(t) = self.current_tab() {
            unsafe { t.webview.reload(); }
        }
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

    /// 关闭指定标签：移除 webview，选相邻标签，最后一个关闭则退出
    pub fn close_tab(&self, idx: usize) {
        let mut tabs = self.tabs.borrow_mut();
        if idx >= tabs.len() { return; }
        let removed = tabs.remove(idx);
        unsafe {
            removed.webview.stopLoading();
            removed.webview.removeFromSuperview();
            removed.webview.setNavigationDelegate(None);
        }
        if tabs.is_empty() {
            drop(tabs);
            objc2_app_kit::NSApp(MainThreadMarker::new().unwrap()).terminate(None);
            return;
        }
        let next = idx.min(tabs.len() - 1);
        drop(tabs);
        self.switch_tab(next);
    }

    /// 按 webview 指针找标签（delegates 回调用）
    pub fn tab_for_webview(&self, webview: &WKWebView) -> Option<Rc<Tab>> {
        let p = webview as *const WKWebView;
        self.tabs.borrow().iter().find(|t| std::ptr::eq(Retained::as_ptr(&t.webview), p)).cloned()
    }

    /// 状态轮询：读 title/url/前进后退，同步 UI（当前标签）
    pub fn poll_current(&self) {
        let Some(t) = self.current_tab() else { return };
        unsafe {
            let title = t.webview.title().map(|s| s.to_string()).unwrap_or_default();
            if title != *t.title.borrow() {
                *t.title.borrow_mut() = title.clone();
                let shown = if title.is_empty() { "X1 Browser" } else { &title };
                self.window.setTitle(&NSString::from_str(shown));
                self.tabbar.setNeedsDisplay(true);
            }
            if let Some(u) = t.webview.URL() {
                let s = u.absoluteString().map(|s| s.to_string()).unwrap_or_default();
                let shown = if s.starts_with("data:") || s.starts_with("about:blank") { START_URL.to_string() } else { s };
                if shown != *t.url.borrow() {
                    *t.url.borrow_mut() = shown.clone();
                    self.entry.setStringValue(&NSString::from_str(&shown));
                    self.update_star();
                }
            }
            let loading = t.webview.isLoading();
            if loading != t.loading.get() {
                t.loading.set(loading);
                self.reload.setImage(Some(&sf_icon(if loading { "xmark" } else { "arrow.clockwise" })));
            }
            let cb = t.webview.canGoBack();
            let cf = t.webview.canGoForward();
            if cb != t.can_go_back.get() { t.can_go_back.set(cb); self.back.setEnabled(cb); }
            if cf != t.can_go_forward.get() { t.can_go_forward.set(cf); self.fwd.setEnabled(cf); }
        }
    }

    fn start_polling(&self) {
        let mtm = MainThreadMarker::new().unwrap();
        let app = unsafe { objc2_app_kit::NSApp(mtm) };
        let Some(delegate) = app.delegate() else { return };
        let timer = unsafe {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.3, delegate.as_ref(), sel!(litePoll:), None, true,
            )
        };
        *self.poll_timer.borrow_mut() = Some(timer);
    }

    // ---- 收藏夹 ----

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
        unsafe {
            self.star.setImage(Some(&sf_icon(if marked { "star.fill" } else { "star" })));
        }
    }

    pub fn refresh_bookmark_bar(&self) {
        let mtm = MainThreadMarker::new().unwrap();
        let app = unsafe { objc2_app_kit::NSApp(mtm) };
        let delegate = app.delegate();
        let target: Option<&objc2::runtime::AnyObject> = delegate.as_ref().map(|d| d.as_ref());
        unsafe {
            for sub in self.bmbar.subviews().iter() {
                sub.removeFromSuperview();
            }
            let items = self.bookmarks.all();
            let mut x = 8.0;
            for (i, b) in items.iter().enumerate() {
                let shown: String = b.title.chars().take(20).collect();
                let hb = HoverButton::new(mtm);
                hb.setTitle(&NSString::from_str(&shown));
                hb.setAction(Some(sel!(liteOpenBookmark:)));
                let btn: Retained<NSButton> = hb.into_super();
                let w = (shown.chars().count() as f64 * 13.0 + 16.0).min(220.0);
                btn.setFrame(NSRect::new(NSPoint::new(x, 2.0), NSSize::new(w, BM_BAR_H - 4.0)));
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
                mk("重命名…", sel!(liteBookmarkRename:));
                mk("删除", sel!(liteBookmarkDelete:));
                btn.setMenu(Some(&menu));
                self.bmbar.addSubview(&btn);
                x += w + 4.0;
            }
        }
        self.update_star();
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
        unsafe {
            let alert = objc2_app_kit::NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str("重命名收藏"));
            let field = NSTextField::new(mtm);
            field.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(240.0, 24.0)));
            field.setStringValue(&NSString::from_str(&b.title));
            alert.setAccessoryView(Some(&field));
            alert.addButtonWithTitle(&NSString::from_str("确定"));
            alert.addButtonWithTitle(&NSString::from_str("取消"));
            if alert.runModal() == 1000 {
                let t = field.stringValue().to_string();
                if !t.trim().is_empty() {
                    self.bookmarks.rename(&b.url, t.trim());
                    self.refresh_bookmark_bar();
                }
            }
        }
    }

    // ---- 缩放 / 状态 ----

    /// 缩放：delta=0 重置为 1.0，否则在当前 pageZoom 上叠加
    pub fn zoom_by(&self, delta: f64) {
        let Some(t) = self.current_tab() else { return };
        unsafe {
            let z = if delta == 0.0 { 1.0 } else { (t.webview.pageZoom() + delta).clamp(0.3, 3.0) };
            t.webview.setPageZoom(z);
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