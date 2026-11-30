//! NSApplication 子类（CEF 协议）+ AppDelegate + 主菜单。
//! NSApplication 子类照 cef-rs cefsimple 官方模式（sendEvent 重入标志 +
//! CrAppProtocol/CefAppProtocol），terminate 覆写保证有序退出。

use crate::shell::with_shell;
use cef::*;
use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
use objc2::{
    define_class, extern_methods, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
    sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSApp, NSApplication, NSApplicationDelegate, NSApplicationTerminateReply, NSEvent,
    NSMenu, NSMenuItem,
};
use objc2_foundation::{ns_string, NSString, NSObjectNSThreadPerformAdditions};
use std::cell::Cell;

// ============ AppDelegate ============

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    pub struct LiteAppDelegate;

    impl LiteAppDelegate {
        /// 主线程创建应用 UI（菜单；窗口已在 on_context_initialized 建好）
        #[unsafe(method(createApplication:))]
        unsafe fn create_application(&self, _object: Option<&AnyObject>) {
            build_main_menu();
            let mtm = MainThreadMarker::new().unwrap();
            let app = NSApp(mtm);
            app.activate();
        }

        #[unsafe(method(liteNewTab:))]
        unsafe fn lite_new_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.new_tab(&sh.prefs.borrow().homepage.clone()));
        }

        #[unsafe(method(liteCloseTab:))]
        unsafe fn lite_close_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.close_current_tab());
        }

        #[unsafe(method(liteNavigate:))]
        unsafe fn lite_navigate(&self, sender: Option<&AnyObject>) {
            // sender = 地址栏 NSTextField
            let Some(sender) = sender else { return };
            let text: Retained<NSString> = msg_send![sender, stringValue];
            let s = text.to_string();
            with_shell(|sh| sh.navigate(&s));
        }

        #[unsafe(method(liteBack:))]
        unsafe fn lite_back(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                if let Some(b) = sh.current_browser() {
                    b.go_back();
                }
            });
        }

        #[unsafe(method(liteForward:))]
        unsafe fn lite_forward(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                if let Some(b) = sh.current_browser() {
                    b.go_forward();
                }
            });
        }

        #[unsafe(method(liteReload:))]
        unsafe fn lite_reload(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                if let Some(b) = sh.current_browser() {
                    b.reload();
                }
            });
        }

        #[unsafe(method(liteToggleBookmark:))]
        unsafe fn lite_toggle_bookmark(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.toggle_bookmark_current());
        }

        #[unsafe(method(liteOpenBookmark:))]
        unsafe fn lite_open_bookmark(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let idx: isize = msg_send![sender, tag];
            with_shell(|sh| sh.open_bookmark(idx as usize, false));
        }

        #[unsafe(method(liteBookmarkNewTab:))]
        unsafe fn lite_bookmark_new_tab(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let idx: isize = msg_send![sender, tag];
            with_shell(|sh| sh.open_bookmark(idx as usize, true));
        }

        #[unsafe(method(liteBookmarkDelete:))]
        unsafe fn lite_bookmark_delete(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let idx: isize = msg_send![sender, tag];
            with_shell(|sh| {
                let items = sh.bookmarks.all();
                if let Some(b) = items.get(idx as usize) {
                    sh.bookmarks.remove(&b.url);
                    sh.refresh_bookmark_bar();
                }
            });
        }

        #[unsafe(method(liteBookmarkRename:))]
        unsafe fn lite_bookmark_rename(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let idx: isize = msg_send![sender, tag];
            with_shell(|sh| {
                let items = sh.bookmarks.all();
                let Some(b) = items.get(idx as usize) else { return };
                let mtm = MainThreadMarker::new().unwrap();
                let alert = objc2_app_kit::NSAlert::new(mtm);
                alert.setMessageText(&NSString::from_str("重命名收藏"));
                let field = objc2_app_kit::NSTextField::new(mtm);
                field.setFrame(objc2_foundation::NSRect::new(
                    objc2_foundation::NSPoint::new(0.0, 0.0),
                    objc2_foundation::NSSize::new(240.0, 24.0),
                ));
                field.setStringValue(&NSString::from_str(&b.title));
                alert.setAccessoryView(Some(&field));
                alert.addButtonWithTitle(&NSString::from_str("确定"));
                alert.addButtonWithTitle(&NSString::from_str("取消"));
                let resp = alert.runModal();
                if resp == 1000 {
                    // NSAlertFirstButtonReturn
                    let t = field.stringValue().to_string();
                    if !t.trim().is_empty() {
                        sh.bookmarks.rename(&b.url, t.trim());
                        sh.refresh_bookmark_bar();
                    }
                }
            });
        }

        #[unsafe(method(liteClearStatus:))]
        unsafe fn lite_clear_status(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.set_status(None));
        }

        #[unsafe(method(liteCopy:))]
        unsafe fn lite_copy(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                if let Some(b) = sh.current_browser() {
                    if let Some(f) = b.main_frame() {
                        f.copy();
                    }
                }
            });
        }

        #[unsafe(method(litePaste:))]
        unsafe fn lite_paste(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                if let Some(b) = sh.current_browser() {
                    if let Some(f) = b.main_frame() {
                        f.paste();
                    }
                }
            });
        }

        #[unsafe(method(liteSelectAll:))]
        unsafe fn lite_select_all(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                if let Some(b) = sh.current_browser() {
                    if let Some(f) = b.main_frame() {
                        f.select_all();
                    }
                }
            });
        }

        #[unsafe(method(liteFocusAddress:))]
        unsafe fn lite_focus_address(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                sh.window.makeFirstResponder(Some(&sh.entry));
            });
        }

        #[unsafe(method(liteZoomIn:))]
        unsafe fn lite_zoom_in(&self, _sender: Option<&AnyObject>) {
            zoom_by(0.25);
        }

        #[unsafe(method(liteZoomOut:))]
        unsafe fn lite_zoom_out(&self, _sender: Option<&AnyObject>) {
            zoom_by(-0.25);
        }

        #[unsafe(method(liteZoomReset:))]
        unsafe fn lite_zoom_reset(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                if let Some(b) = sh.current_browser() {
                    if let Some(h) = b.host() {
                        h.set_zoom_level(0.0);
                    }
                }
            });
        }

        #[unsafe(method(liteNextTab:))]
        unsafe fn lite_next_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                let n = sh.tabs.borrow().len();
                if n > 1 {
                    sh.switch_tab((sh.current.get() + 1) % n);
                }
            });
        }

        #[unsafe(method(litePrevTab:))]
        unsafe fn lite_prev_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                let n = sh.tabs.borrow().len();
                if n > 1 {
                    sh.switch_tab((sh.current.get() + n - 1) % n);
                }
            });
        }

        #[unsafe(method(liteFullScreen:))]
        unsafe fn lite_full_screen(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                sh.window.toggleFullScreen(None);
            });
        }

        #[unsafe(method(liteShowSettings:))]
        unsafe fn lite_show_settings(&self, _sender: Option<&AnyObject>) {
            crate::settings::show();
        }

        #[unsafe(method(liteSaveSettings:))]
        unsafe fn lite_save_settings(&self, _sender: Option<&AnyObject>) {
            crate::settings::save_and_close();
        }

        #[unsafe(method(liteCancelSettings:))]
        unsafe fn lite_cancel_settings(&self, _sender: Option<&AnyObject>) {
            crate::settings::close();
        }

        #[unsafe(method(liteCacheSlider:))]
        unsafe fn lite_cache_slider(&self, _sender: Option<&AnyObject>) {
            crate::settings::update_slider_label();
        }

        #[unsafe(method(liteCacheEvict:))]
        unsafe fn lite_cache_evict(&self, _sender: Option<&AnyObject>) {
            EVICT_INFO.with(|info| {
                if let Some((cache, quota)) = info.borrow().as_ref() {
                    lite_core::cache::cache_evict(cache, *quota);
                }
            });
        }
    }

    unsafe impl NSObjectProtocol for LiteAppDelegate {}

    unsafe impl NSApplicationDelegate for LiteAppDelegate {
        #[unsafe(method(applicationShouldTerminate:))]
        unsafe fn application_should_terminate(&self, _sender: &NSApplication) -> NSApplicationTerminateReply {
            // MVP：直接终止（run_message_loop 返回后 main 做 shutdown + 缓存清理）
            NSApplicationTerminateReply::TerminateNow
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        unsafe fn application_should_handle_reopen(&self, _sender: &NSApplication, _has_visible_windows: Bool) -> Bool {
            with_shell(|sh| {
                sh.window.makeKeyAndOrderFront(None);
            });
            Bool::NO
        }

        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        unsafe fn application_supports_secure_restorable_state(&self, _sender: &NSApplication) -> Bool {
            Bool::YES
        }
    }
}

impl LiteAppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = LiteAppDelegate::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

// ============ NSApplication 子类（CEF 协议）============

#[derive(Default)]
pub struct LiteApplicationIvars {
    handling_send_event: Cell<Bool>,
}

define_class!(
    /// 实现 CEF 所需协议的 NSApplication 子类（照 cefsimple SimpleApplication）。
    #[unsafe(super(NSApplication))]
    #[ivars = LiteApplicationIvars]
    pub struct LiteApplication;

    impl LiteApplication {
        #[unsafe(method(sendEvent:))]
        unsafe fn send_event(&self, event: &NSEvent) {
            let was_sending_event = self.is_handling_send_event();
            if !was_sending_event {
                self.set_handling_send_event(true);
            }
            let _: () = msg_send![super(self), sendEvent:event];
            if !was_sending_event {
                self.set_handling_send_event(false);
            }
        }

        /// 覆写 terminate：走 CEF 有序退出（关浏览器 → 主循环返回 → shutdown）。
        #[unsafe(method(terminate:))]
        unsafe fn terminate(&self, _sender: &AnyObject) {
            cef::quit_message_loop();
        }
    }

    unsafe impl CrAppControlProtocol for LiteApplication {
        #[unsafe(method(setHandlingSendEvent:))]
        unsafe fn _set_handling_send_event(&self, handling_send_event: Bool) {
            self.ivars().handling_send_event.set(handling_send_event);
        }
    }

    unsafe impl CrAppProtocol for LiteApplication {
        #[unsafe(method(isHandlingSendEvent))]
        unsafe fn _is_handling_send_event(&self) -> Bool {
            self.ivars().handling_send_event.get()
        }
    }

    unsafe impl CefAppProtocol for LiteApplication {}
);

impl LiteApplication {
    extern_methods! {
        #[unsafe(method(sharedApplication))]
        fn shared_application() -> Retained<Self>;

        #[unsafe(method(setHandlingSendEvent:))]
        fn set_handling_send_event(&self, handling_send_event: bool);

        #[unsafe(method(isHandlingSendEvent))]
        fn is_handling_send_event(&self) -> bool;
    }
}

pub fn setup_application() {
    let _ = LiteApplication::shared_application();
    assert!(NSApp(MainThreadMarker::new().expect("Not running on the main thread"))
        .isKindOfClass(LiteApplication::class()));
}

pub fn setup_app_delegate() -> Retained<LiteAppDelegate> {
    let mtm = MainThreadMarker::new().expect("Not running on the main thread");
    let delegate = LiteAppDelegate::new(mtm);
    let proto = ProtocolObject::<dyn NSApplicationDelegate>::from_retained(delegate.clone());
    let app = NSApp(mtm);
    app.setDelegate(Some(&proto));
    unsafe {
        delegate.performSelectorOnMainThread_withObject_waitUntilDone(
            sel!(createApplication:),
            None,
            false,
        );
    }
    delegate
}

// ============ 内存缓存配额定时驱逐 ============

thread_local! {
    static EVICT_INFO: std::cell::RefCell<Option<(String, u64)>> = const { std::cell::RefCell::new(None) };
}

/// 启动缓存配额驱逐定时器（仅内存模式，30s 一次按站点 LRU 驱逐）
pub fn start_cache_evict_timer(cache: String, quota_mb: u32) {
    let quota = quota_mb as u64 * 1048576;
    EVICT_INFO.with(|info| *info.borrow_mut() = Some((cache, quota)));
    let mtm = MainThreadMarker::new().unwrap();
    unsafe {
        let app = NSApp(mtm);
        if let Some(delegate) = app.delegate() {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                30.0,
                delegate.as_ref(),
                sel!(liteCacheEvict:),
                None,
                true,
            );
        }
    }
}

// ============ 主菜单（key equivalents = 全局快捷键）============

fn zoom_by(delta: f64) {
    with_shell(|sh| {
        if let Some(b) = sh.current_browser() {
            if let Some(h) = b.host() {
                h.set_zoom_level(h.zoom_level() + delta);
            }
        }
    });
}

/// 功能键 NSString（F5=0xF704, F11=0xF70E）
unsafe fn fn_key(code: u16) -> Retained<NSString> {
    let chars = [code];
    msg_send![objc2::class!(NSString), stringWithCharacters: chars.as_ptr(), length: 1usize]
}

/// 构建主菜单：Cmd+Q/T/W/L/R/D/±/0、Ctrl+Tab、F5/F11。
pub fn build_main_menu() {
    let mtm = MainThreadMarker::new().unwrap();
    unsafe {
        let main_menu = NSMenu::new(mtm);
        let mk = |menu: &NSMenu, title: &NSString, action: objc2::runtime::Sel, key: &NSString| {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                title,
                Some(action),
                key,
            );
            menu.addItem(&item);
            item
        };

        // 应用菜单（设置 Cmd+, / 退出 Cmd+Q）
        let app_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::new(mtm);
        mk(&app_menu, ns_string!("设置…"), sel!(liteShowSettings:), ns_string!(","));
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        mk(&app_menu, ns_string!("退出 X1Browser"), sel!(terminate:), ns_string!("q"));
        app_item.setSubmenu(Some(&app_menu));
        main_menu.addItem(&app_item);

        // 文件菜单
        let file_item = NSMenuItem::new(mtm);
        let file_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("文件"));
        mk(&file_menu, ns_string!("新建标签页"), sel!(liteNewTab:), ns_string!("t"));
        mk(&file_menu, ns_string!("关闭标签页"), sel!(liteCloseTab:), ns_string!("w"));
        mk(&file_menu, ns_string!("收藏此页"), sel!(liteToggleBookmark:), ns_string!("d"));
        mk(&file_menu, ns_string!("聚焦地址栏"), sel!(liteFocusAddress:), ns_string!("l"));
        mk(&file_menu, ns_string!("刷新"), sel!(liteReload:), ns_string!("r"));
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let next = mk(&file_menu, ns_string!("下一个标签页"), sel!(liteNextTab:), ns_string!("\t"));
        next.setKeyEquivalentModifierMask(objc2_app_kit::NSEventModifierFlags::Control);
        let prev = mk(&file_menu, ns_string!("上一个标签页"), sel!(litePrevTab:), ns_string!("\t"));
        prev.setKeyEquivalentModifierMask(
            objc2_app_kit::NSEventModifierFlags::Control | objc2_app_kit::NSEventModifierFlags::Shift,
        );
        file_item.setSubmenu(Some(&file_menu));
        main_menu.addItem(&file_item);

        // 编辑菜单（标准 selector，target=nil 走 responder chain——地址栏/网页通用）
        let edit_item = NSMenuItem::new(mtm);
        let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("编辑"));
        mk(&edit_menu, ns_string!("全选"), sel!(selectAll:), ns_string!("a"));
        mk(&edit_menu, ns_string!("拷贝"), sel!(copy:), ns_string!("c"));
        mk(&edit_menu, ns_string!("粘贴"), sel!(paste:), ns_string!("v"));
        mk(&edit_menu, ns_string!("剪切"), sel!(cut:), ns_string!("x"));
        mk(&edit_menu, ns_string!("撤销"), sel!(undo:), ns_string!("z"));
        mk(&edit_menu, ns_string!("重做"), sel!(redo:), ns_string!("Z"));
        edit_item.setSubmenu(Some(&edit_menu));
        main_menu.addItem(&edit_item);

        // 查看菜单（缩放 / 全屏 / F5）
        let view_item = NSMenuItem::new(mtm);
        let view_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("查看"));
        mk(&view_menu, ns_string!("放大"), sel!(liteZoomIn:), ns_string!("+"));
        mk(&view_menu, ns_string!("缩小"), sel!(liteZoomOut:), ns_string!("-"));
        mk(&view_menu, ns_string!("实际大小"), sel!(liteZoomReset:), ns_string!("0"));
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        mk(&view_menu, ns_string!("全屏"), sel!(liteFullScreen:), &fn_key(0xF70E));
        mk(&view_menu, ns_string!("刷新页面"), sel!(liteReload:), &fn_key(0xF704));
        view_item.setSubmenu(Some(&view_menu));
        main_menu.addItem(&view_item);

        NSApp(mtm).setMainMenu(Some(&main_menu));
    }
}