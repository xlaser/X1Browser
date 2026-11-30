//! macOS 壳：NSWindow + 标签栏 + 工具栏（← → ⟳ 地址栏）+ CEF 子视图内容区。
//! 多标签：每标签一个 CEF 子视图，切换 = setHidden（不重载）。
//! 布局用 flipped NSView（原点左上）：标签栏 36 → 工具栏 40 → 内容区。

use crate::tabbar::{TabBar, TABBAR_H};
use cef::*;
use lite_core::bookmarks::Bookmarks;
use lite_core::prefs::Prefs;
use lite_core::url::{normalize_input, START_URL};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSMenu, NSMenuItem, NSTextField, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub use lite_core::url::start_page_uri;

const TOOLBAR_H: f64 = 40.0;
const BM_BAR_H: f64 = 28.0;

/// 标签页
pub struct Tab {
    /// CEF browser identifier()；-1 表示尚未创建完成
    pub bid: Cell<i64>,
    pub browser: RefCell<Option<Browser>>,
    /// CEF 子视图（创建后由 window_handle 取真实视图）
    pub view: RefCell<Option<Retained<NSView>>>,
    pub title: RefCell<String>,
    pub url: RefCell<String>,
}

pub struct Shell {
    pub window: Retained<NSWindow>,
    pub tabbar: Retained<TabBar>,
    /// 内容区容器（CEF 子视图的父视图）
    pub content: Retained<NSView>,
    pub entry: Retained<NSTextField>,
    pub back: Retained<NSButton>,
    pub fwd: Retained<NSButton>,
    pub reload: Retained<NSButton>,
    /// ☆/★ 收藏当前页
    pub star: Retained<NSButton>,
    /// ⚙ 设置
    pub gear: Retained<NSButton>,
    /// 收藏栏容器
    pub bmbar: Retained<NSView>,
    /// 右下角状态提示（下载完成等）
    pub status: Retained<NSTextField>,
    pub bookmarks: Rc<Bookmarks>,
    pub tabs: RefCell<Vec<Rc<Tab>>>,
    pub current: Cell<usize>,
    pub prefs: RefCell<Prefs>,
}

thread_local! {
    pub static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

pub fn with_shell<R>(f: impl FnOnce(&Shell) -> R) -> Option<R> {
    SHELL.with(|s| s.borrow().as_deref().map(f))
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

/// SF Symbols 矢量图标（macOS 原生，清晰现代）
pub fn sf_icon(name: &str) -> Retained<objc2_app_kit::NSImage> {
    unsafe {
        objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            None,
        )
        .expect("SF Symbol 不存在")
    }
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

/// 地址栏：聚焦时自动全选（便于直接输入新网址替换）
define_class! {
    #[unsafe(super(NSTextField))]
    #[thread_kind = MainThreadOnly]
    pub struct AddressField;

    impl AddressField {
        /// 键盘聚焦（Cmd+L/Tab）：becomeFirstResponder 时全选
        #[unsafe(method(becomeFirstResponder))]
        unsafe fn become_first_responder(&self) -> Bool {
            let yes: Bool = msg_send![super(self), becomeFirstResponder];
            if yes.as_bool() {
                self.selectText(None);
            }
            yes
        }

        /// 鼠标点击聚焦：super 先处理（becomeFirstResponder + 按点击位置
        /// 定位光标，会覆盖 becomeFirstResponder 里的全选），返回后再全选覆盖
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

        let (window, tabbar, content, entry, back, fwd, reload, star, gear, bmbar, status) = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setTitle(&NSString::from_str("X1 Browser"));

            let root = FlippedView::new(mtm);
            root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
            root.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            window.setContentView(Some(&root));

            // 标签栏（y 0..36）
            let tabbar = TabBar::new(mtm);
            tabbar.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, TABBAR_H)));
            tabbar.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable,
            );
            root.addSubview(&tabbar);

            // 工具栏（y 36..76）
            let ty = TABBAR_H + 6.0;
            let back = NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                None,
                Some(sel!(liteBack:)),
                mtm,
            );
            back.setImage(Some(&sf_icon("arrow.left")));
            back.setFrame(NSRect::new(NSPoint::new(8.0, ty), NSSize::new(32.0, 28.0)));
            let fwd = NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                None,
                Some(sel!(liteForward:)),
                mtm,
            );
            fwd.setImage(Some(&sf_icon("arrow.right")));
            fwd.setFrame(NSRect::new(NSPoint::new(44.0, ty), NSSize::new(32.0, 28.0)));
            let reload = NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                None,
                Some(sel!(liteReload:)),
                mtm,
            );
            reload.setImage(Some(&sf_icon("arrow.clockwise")));
            reload.setFrame(NSRect::new(NSPoint::new(80.0, ty), NSSize::new(32.0, 28.0)));

            let entry = AddressField::new(mtm).into_super();
            entry.setFrame(NSRect::new(NSPoint::new(120.0, ty), NSSize::new(w - 128.0, 28.0)));
            entry.setEditable(true);
            entry.setSelectable(true);
            entry.setPlaceholderString(Some(&NSString::from_str("输入网址或搜索词，回车打开")));
            entry.setAction(Some(sel!(liteNavigate:)));
            entry.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable,
            );

            // ☆ 收藏按钮（工具栏右端）
            let star = NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                None,
                Some(sel!(liteToggleBookmark:)),
                mtm,
            );
            star.setImage(Some(&sf_icon("star")));
            star.setFrame(NSRect::new(NSPoint::new(w - 44.0, ty), NSSize::new(32.0, 28.0)));
            star.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            // 设置按钮（SF Symbols 齿轮）
            let gear = NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                None,
                Some(sel!(liteShowSettings:)),
                mtm,
            );
            gear.setImage(Some(&sf_icon("gear")));
            gear.setFrame(NSRect::new(NSPoint::new(w - 80.0, ty), NSSize::new(32.0, 28.0)));
            gear.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin);

            root.addSubview(&back);
            root.addSubview(&fwd);
            root.addSubview(&reload);
            root.addSubview(&entry);
            root.addSubview(&star);
            root.addSubview(&gear);

            // 收藏栏（y 76..104）
            let bmbar = FlippedView::new(mtm);
            let by = TABBAR_H + TOOLBAR_H;
            bmbar.setFrame(NSRect::new(NSPoint::new(0.0, by), NSSize::new(w, BM_BAR_H)));
            bmbar.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
            root.addSubview(&bmbar);

            // 内容区（y 104..h）
            let content = FlippedView::new(mtm);
            let cy = TABBAR_H + TOOLBAR_H + BM_BAR_H;
            content.setFrame(NSRect::new(NSPoint::new(0.0, cy), NSSize::new(w, h - cy)));
            content.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            root.addSubview(&content);

            // 状态提示（右下角，默认隐藏）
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
        });
        SHELL.with(|s| *s.borrow_mut() = Some(sh.clone()));

        sh.window.makeKeyAndOrderFront(None);
        sh.refresh_bookmark_bar();
        sh.new_tab(initial_url);
        sh
    }

    /// 新建标签并加载 URL
    pub fn new_tab(&self, url: &str) {
        let url = if url == START_URL {
            start_page_uri("Cmd")
        } else {
            url.to_string()
        };
        let tab = Rc::new(Tab {
            bid: Cell::new(-1),
            browser: RefCell::new(None),
            view: RefCell::new(None),
            title: RefCell::new(String::new()),
            url: RefCell::new(url.clone()),
        });
        let idx = self.tabs.borrow().len();
        self.tabs.borrow_mut().push(tab.clone());
        crate::bridge::spawn_browser(&tab, &url);

        let first = idx == 0;
        let switch = first || self.prefs.borrow().auto_switch_new_tab;
        if switch {
            self.switch_tab(idx);
        } else {
            unsafe {
                if let Some(v) = tab.view.borrow().as_ref() {
                    v.setHidden(true);
                }
            }
        }
        self.tabbar.setNeedsDisplay(true);
    }

    /// 切换标签：旧视图隐藏、新视图显示（不重载），同步工具栏
    pub fn switch_tab(&self, idx: usize) {
        let tabs = self.tabs.borrow();
        let Some(new) = tabs.get(idx).cloned() else { return };
        unsafe {
            if let Some(old) = tabs.get(self.current.get()) {
                if let Some(v) = old.view.borrow().as_ref() {
                    v.setHidden(true);
                }
            }
            if let Some(v) = new.view.borrow().as_ref() {
                v.setHidden(false);
            }
            self.current.set(idx);
            let url = new.url.borrow().clone();
            self.entry.setStringValue(&NSString::from_str(&url));
            let title = new.title.borrow().clone();
            let shown = if title.is_empty() { "X1 Browser" } else { &title };
            self.window.setTitle(&NSString::from_str(shown));
            if let Some(b) = new.browser.borrow().clone() {
                self.back.setEnabled(b.can_go_back() != 0);
                self.fwd.setEnabled(b.can_go_forward() != 0);
            }
        }
        drop(tabs);
        self.tabbar.setNeedsDisplay(true);
        self.update_star();
    }

    /// 地址栏输入 → 规范化 → 当前标签导航
    pub fn navigate(&self, text: &str) {
        let url = normalize_input(text, self.prefs.borrow().search_prefix());
        if let Some(b) = self.current_browser() {
            if let Some(f) = b.main_frame() {
                f.load_url(Some(&CefString::from(url.as_str())));
            }
        }
        unsafe {
            self.entry.setStringValue(&NSString::from_str(&url));
        }
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        self.tabs.borrow().get(self.current.get()).cloned()
    }

    pub fn current_browser(&self) -> Option<Browser> {
        self.current_tab().and_then(|t| t.browser.borrow().clone())
    }

    /// 关闭指定标签（走 CEF close_browser → on_before_close → tab_closed）
    pub fn close_tab(&self, idx: usize) {
        let t = self.tabs.borrow().get(idx).cloned();
        if let Some(t) = t {
            if let Some(b) = t.browser.borrow().clone() {
                if let Some(h) = b.host() {
                    h.close_browser(0);
                }
            }
        }
    }

    pub fn close_current_tab(&self) {
        self.close_tab(self.current.get());
    }

    /// 标签关闭回调（bridge on_before_close）：移除视图，选相邻标签
    pub fn tab_closed(&self, bid: i64) {
        let mut tabs = self.tabs.borrow_mut();
        let Some(pos) = tabs.iter().position(|t| t.bid.get() == bid) else { return };
        let removed = tabs.remove(pos);
        unsafe {
            if let Some(v) = removed.view.borrow().as_ref() {
                v.removeFromSuperview();
            }
        }
        if tabs.is_empty() {
            drop(tabs);
            cef::quit_message_loop();
            return;
        }
        let next = pos.min(tabs.len() - 1);
        drop(tabs);
        self.switch_tab(next);
    }

    /// 导航状态更新（bridge on_loading_state_change，仅当前标签）
    pub fn update_nav_state(&self, bid: i64, can_back: bool, can_fwd: bool) {
        if self.current_tab().map(|t| t.bid.get()) != Some(bid) {
            return;
        }
        unsafe {
            self.back.setEnabled(can_back);
            self.fwd.setEnabled(can_fwd);
        }
    }

    /// 标题更新（bridge on_title_change）
    pub fn title_changed(&self, bid: i64, title: &str) {
        let tabs = self.tabs.borrow();
        if let Some(t) = tabs.iter().find(|t| t.bid.get() == bid) {
            *t.title.borrow_mut() = title.to_string();
            if self.current_tab().map(|c| c.bid.get()) == Some(bid) {
                let shown = if title.is_empty() { "X1 Browser" } else { title };
                self.window.setTitle(&NSString::from_str(shown));
            }
        }
        drop(tabs);
        self.tabbar.setNeedsDisplay(true);
    }

    /// URL 更新（bridge on_address_change）
    pub fn address_changed(&self, bid: i64, url: &str) {
        let tabs = self.tabs.borrow();
        if let Some(t) = tabs.iter().find(|t| t.bid.get() == bid) {
            *t.url.borrow_mut() = url.to_string();
            if self.current_tab().map(|c| c.bid.get()) == Some(bid) {
                // 起始页是 data URI，地址栏显示 about:start 而非一长串编码
                let shown = if url.starts_with("data:") { START_URL } else { url };
                unsafe {
                    self.entry.setStringValue(&NSString::from_str(shown));
                }
                drop(tabs);
                self.update_star();
            }
        }
    }

    // ---- 收藏夹 ----

    /// 收藏/取消收藏当前页
    pub fn toggle_bookmark_current(&self) {
        let Some(t) = self.current_tab() else { return };
        let url = t.url.borrow().clone();
        let title = t.title.borrow().clone();
        if url.is_empty() || url.starts_with("data:") {
            return;
        }
        self.bookmarks.toggle(&url, &title);
        self.refresh_bookmark_bar();
        self.update_star();
    }

    /// ☆/★ 状态同步（SF Symbols 图标）
    pub fn update_star(&self) {
        let url = self.current_tab().map(|t| t.url.borrow().clone()).unwrap_or_default();
        let marked = self.bookmarks.contains(&url);
        unsafe {
            self.star.setImage(Some(&sf_icon(if marked { "star.fill" } else { "star" })));
        }
    }

    /// 重建收藏栏按钮（数据变更后调用）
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
                let btn = NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(&shown),
                    None,
                    Some(sel!(liteOpenBookmark:)),
                    mtm,
                );
                let w = (shown.chars().count() as f64 * 13.0 + 16.0).min(220.0);
                btn.setFrame(NSRect::new(NSPoint::new(x, 2.0), NSSize::new(w, BM_BAR_H - 4.0)));
                btn.setTag(i as isize);
                btn.setBordered(false);
                btn.setTarget(target);
                btn.setToolTip(Some(&NSString::from_str(&format!("{}\n{}", b.title, b.url))));
                // 右键菜单：新标签打开 / 重命名 / 删除
                let menu = NSMenu::new(mtm);
                let mk = |title: &str, action: objc2::runtime::Sel| {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(action),
                        &NSString::from_str(""),
                    );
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

    /// 打开收藏项（idx = 按钮 tag）
    pub fn open_bookmark(&self, idx: usize, new_tab: bool) {
        let items = self.bookmarks.all();
        let Some(b) = items.get(idx) else { return };
        if new_tab {
            self.new_tab(&b.url);
        } else if let Some(br) = self.current_browser() {
            if let Some(f) = br.main_frame() {
                f.load_url(Some(&CefString::from(b.url.as_str())));
            }
        }
    }

    // ---- 状态提示 ----

    /// 右下角浮动提示（3 秒后由 NSTimer → liteClearStatus: 清除）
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
                            3.0,
                            delegate.as_ref(),
                            sel!(liteClearStatus:),
                            None,
                            false,
                        );
                    }
                }
                None => self.status.setHidden(true),
            }
        }
    }
}

/// delegate 就绪后把工具栏/地址栏的 target 指向它（NSApp.delegate()）。
pub fn wire_targets() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = unsafe { objc2_app_kit::NSApp(mtm) };
    let Some(delegate) = app.delegate() else { return };
    with_shell(|sh| unsafe {
        let target: &objc2::runtime::AnyObject = delegate.as_ref();
        sh.back.setTarget(Some(target));
        sh.fwd.setTarget(Some(target));
        sh.reload.setTarget(Some(target));
        sh.entry.setTarget(Some(target));
        sh.star.setTarget(Some(target));
        sh.gear.setTarget(Some(target));
    });
}