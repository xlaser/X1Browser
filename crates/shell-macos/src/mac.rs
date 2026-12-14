//! AppDelegate + 主菜单（纯 AppKit，无 CEF）。
//! 快捷键走 NSMenu key equivalents；Cmd+Q 用默认 terminate
//! （nonPersistentDataStore 本身不落盘，无需有序关闭）。

use crate::shell::{with_shell, START_URL};
use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
    sel, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{NSWindowDelegate, 
    NSApp, NSApplication, NSApplicationDelegate, NSApplicationTerminateReply, NSMenu, NSMenuItem,
    NSView,
};
use objc2_foundation::{ns_string, NSString, NSObjectNSThreadPerformAdditions};

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    pub struct LiteAppDelegate;

    impl LiteAppDelegate {
        #[unsafe(method(createApplication:))]
        unsafe fn create_application(&self, _object: Option<&AnyObject>) {
            build_main_menu();
            let mtm = MainThreadMarker::new().unwrap();
            NSApp(mtm).activate();
        }

        #[unsafe(method(liteNewTab:))]
        unsafe fn lite_new_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| {
                let home = sh.prefs.borrow().homepage.clone();
                sh.new_tab_focused(&home);
            });
        }

        #[unsafe(method(liteCloseTab:))]
        unsafe fn lite_close_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.close_current_tab());
        }

        /// 地址栏回车：sender = NSTextField
        #[unsafe(method(liteNavigate:))]
        unsafe fn lite_navigate(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let text: Retained<NSString> = msg_send![sender, stringValue];
            let s = text.to_string();
            with_shell(|sh| sh.navigate(&s));
        }

        #[unsafe(method(liteBack:))]
        unsafe fn lite_back(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.current_go_back());
        }

        #[unsafe(method(liteForward:))]
        unsafe fn lite_forward(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.current_go_forward());
        }

        #[unsafe(method(liteReload:))]
        unsafe fn lite_reload(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.current_reload());
        }

        #[unsafe(method(liteFocusAddress:))]
        unsafe fn lite_focus_address(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.focus_address());
        }

        #[unsafe(method(liteShowBookmarks:))]
        unsafe fn lite_show_bookmarks(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.toggle_drawer(crate::drawer::Drawer::Bookmarks));
        }

        #[unsafe(method(liteToggleBookmark:))]
        unsafe fn lite_toggle_bookmark(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.toggle_bookmark_current());
        }

        #[unsafe(method(liteOpenBookmark:))]
        unsafe fn lite_open_bookmark(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let idx: isize = msg_send![sender, tag];
            with_shell(|sh| sh.open_bookmark_by_pref(idx as usize));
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

        /// 收藏栏「»」：弹出放不下的收藏（每项带子菜单）
        #[unsafe(method(liteBookmarkOverflow:))]
        unsafe fn lite_bookmark_overflow(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            with_shell(|sh| {
                let view = &*(sender as *const AnyObject as *const NSView);
                sh.show_bookmark_overflow(view);
            });
        }

        #[unsafe(method(liteBookmarkRename:))]
        unsafe fn lite_bookmark_rename(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let idx: isize = msg_send![sender, tag];
            with_shell(|sh| sh.rename_bookmark_dialog(idx as usize));
        }

        #[unsafe(method(liteClearStatus:))]
        unsafe fn lite_clear_status(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.set_status(None));
        }

        #[unsafe(method(liteNextTab:))]
        unsafe fn lite_next_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.cycle_tab(1));
        }

        #[unsafe(method(litePrevTab:))]
        unsafe fn lite_prev_tab(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.cycle_tab(-1));
        }

        #[unsafe(method(liteZoomIn:))]
        unsafe fn lite_zoom_in(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.zoom_by(0.1));
        }

        #[unsafe(method(liteZoomOut:))]
        unsafe fn lite_zoom_out(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.zoom_by(-0.1));
        }

        #[unsafe(method(liteZoomReset:))]
        unsafe fn lite_zoom_reset(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.zoom_by(0.0));
        }

        #[unsafe(method(liteFullScreen:))]
        unsafe fn lite_full_screen(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.window.toggleFullScreen(None));
        }

        #[unsafe(method(liteShowSettings:))]
        unsafe fn lite_show_settings(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.toggle_drawer(crate::drawer::Drawer::Settings));
        }

        #[unsafe(method(liteSaveSettings:))]
        unsafe fn lite_save_settings(&self, _sender: Option<&AnyObject>) {
            crate::settings::save_and_close();
        }

        #[unsafe(method(liteCancelSettings:))]
        unsafe fn lite_cancel_settings(&self, _sender: Option<&AnyObject>) {
            crate::settings::close();
        }

        #[unsafe(method(liteChooseDownloadDir:))]
        unsafe fn lite_choose_download_dir(&self, _sender: Option<&AnyObject>) {
            crate::settings::choose_download_dir();
        }

        #[unsafe(method(liteShowHistory:))]
        unsafe fn lite_show_history(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.toggle_drawer(crate::drawer::Drawer::History));
        }

        #[unsafe(method(liteShowStats:))]
        unsafe fn lite_show_stats(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.toggle_drawer(crate::drawer::Drawer::Stats));
        }

        #[unsafe(method(liteShowScripts:))]
        unsafe fn lite_show_scripts(&self, _sender: Option<&AnyObject>) {
            with_shell(|sh| sh.toggle_drawer(crate::drawer::Drawer::Scripts));
        }

        #[unsafe(method(liteAdblockUpdate:))]
        unsafe fn lite_adblock_update(&self, _sender: Option<&AnyObject>) {
            crate::settings::update_adblock();
        }

        #[unsafe(method(liteAdblockRules:))]
        unsafe fn lite_adblock_rules(&self, _sender: Option<&AnyObject>) {
            crate::settings::edit_custom_rules();
        }

        #[unsafe(method(liteCacheSlider:))]
        unsafe fn lite_cache_slider(&self, _sender: Option<&AnyObject>) {
            crate::settings::update_slider_label();
        }

        #[unsafe(method(liteUaPreset:))]
        unsafe fn lite_ua_preset(&self, _sender: Option<&AnyObject>) {
            crate::settings::update_ua_fields();
        }

        /// 窗口尺寸变化：抽屉固定时内容区要让出/收回空间（按通知所属窗口）
        #[unsafe(method(liteWindowDidResize:))]
        unsafe fn lite_window_did_resize(&self, notification: Option<&AnyObject>) {
            if let Some(sh) = shell_for_notification(notification) {
                sh.apply_layout();
            }
        }

        /// 窗口成为 key：活动窗切换（面板/菜单命令随之作用于该窗）
        #[unsafe(method(windowDidBecomeKey:))]
        unsafe fn window_did_become_key(&self, notification: &objc2_foundation::NSNotification) {
            if let Some(sh) = shell_for_notification(Some(notification.as_ref())) {
                crate::shell::set_active_window(sh.id);
            }
        }

        /// 关一个窗口 = 停掉它的页面并移出注册表；最后一个窗口由
        /// applicationShouldTerminateAfterLastWindowClosed 收尾退出
        #[unsafe(method(liteWindowWillClose:))]
        unsafe fn lite_window_will_close(&self, notification: Option<&AnyObject>) {
            if let Some(sh) = shell_for_notification(notification) {
                sh.dispose();
            }
        }

        /// 状态轮询（0.3s）：读 WKWebView 的 title/url/进度/前进后退同步 UI
        /// 「显示收藏栏」开关：联动「自动隐藏」的可用状态
        #[unsafe(method(liteBmVisible:))]
        unsafe fn lite_bm_visible(&self, _sender: Option<&AnyObject>) {
            crate::settings::sync_bm_auto_hide_enabled();
        }

        #[unsafe(method(litePoll:))]
        unsafe fn lite_poll(&self, _sender: Option<&AnyObject>) {
            // 每个窗口各自轮询（后台窗口的标题/进度也要更新）
            for sh in crate::shell::all_shells() {
                sh.poll_current();
            }
            crate::shell::poll_localstorage_snapshots();
        }
    }

    unsafe impl NSObjectProtocol for LiteAppDelegate {}
    unsafe impl NSWindowDelegate for LiteAppDelegate {}

    unsafe impl NSApplicationDelegate for LiteAppDelegate {
        /// 退出前把 Cookie 变化同步落盘（最多等 1 秒）
        #[unsafe(method(applicationWillTerminate:))]
        unsafe fn application_will_terminate(&self, _notification: &objc2_foundation::NSNotification) {
            with_shell(|sh| {
                crate::cookies::flush_blocking(&sh.data_store);
                // 磁盘模式：退出时清掉不允许持久化的域（会话期间 WebKit 的临时写盘到此为止）
                crate::cookies::enforce_disk_policy(&sh.data_store);
            });
        }

        #[unsafe(method(applicationShouldTerminate:))]
        unsafe fn application_should_terminate(&self, _sender: &NSApplication) -> NSApplicationTerminateReply {
            NSApplicationTerminateReply::TerminateNow
        }

        /// 最后一个窗口关掉就退出，不在 dock 里留一个没有窗口的应用。
        /// 主窗口自己关掉时另有 liteWindowWillClose: 直接触发退出（即使设置窗口还开着）
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        unsafe fn application_should_terminate_after_last_window_closed(
            &self,
            _sender: &NSApplication,
        ) -> Bool {
            Bool::YES
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        unsafe fn application_should_handle_reopen(&self, _sender: &NSApplication, _has_visible_windows: Bool) -> Bool {
            if let Some(sh) = crate::shell::all_shells().last() {
                sh.window.makeKeyAndOrderFront(None);
            }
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

/// NSWindow 通知的 object 是窗口本身；据此找所属 Shell（多窗口分发）
unsafe fn shell_for_notification(
    notification: Option<&AnyObject>,
) -> Option<std::rc::Rc<crate::shell::Shell>> {
    let n = notification?;
    let obj: Option<&AnyObject> = msg_send![n, object];
    let win: &objc2_app_kit::NSWindow = obj?.downcast_ref()?;
    crate::shell::shell_for_window(win)
}

pub fn setup_application() {
    let mtm = MainThreadMarker::new().expect("Not running on the main thread");
    let app = NSApp(mtm);
    app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Regular);
    // 强制浅色外观：不跟随系统深色模式，避免自绘浅色标签栏与系统深色工具栏黑白交错
    unsafe {
        if let Some(aqua) = objc2_app_kit::NSAppearance::appearanceNamed(
            objc2_app_kit::NSAppearanceNameAqua,
        ) {
            app.setAppearance(Some(&aqua));
        }
    }
}

/// 创建 delegate、菜单、主窗口（窗口在 delegate 就绪后建，工具栏 target 才能接上）
pub fn setup_app_delegate() -> Retained<LiteAppDelegate> {
    let mtm = MainThreadMarker::new().expect("Not running on the main thread");
    let delegate = LiteAppDelegate::new(mtm);
    let proto = ProtocolObject::<dyn NSApplicationDelegate>::from_retained(delegate.clone());
    NSApp(mtm).setDelegate(Some(&proto));
    unsafe {
        delegate.performSelectorOnMainThread_withObject_waitUntilDone(
            sel!(createApplication:),
            None,
            false,
        );
    }
    let initial = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .unwrap_or_else(|| START_URL.to_string());
    crate::shell::Shell::create(&initial);
    delegate
}

// ============ 主菜单（key equivalents = 全局快捷键）============

unsafe fn fn_key(code: u16) -> Retained<NSString> {
    let chars = [code];
    msg_send![objc2::class!(NSString), stringWithCharacters: chars.as_ptr(), length: 1usize]
}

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

        let app_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::new(mtm);
        mk(&app_menu, ns_string!("设置…"), sel!(liteShowSettings:), ns_string!(","));
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        mk(&app_menu, ns_string!("退出 X1Browser"), sel!(terminate:), ns_string!("q"));
        app_item.setSubmenu(Some(&app_menu));
        main_menu.addItem(&app_item);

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

        // 编辑菜单：标准 selector，target=nil 走 responder chain（地址栏/WKWebView 都响应）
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

        let view_item = NSMenuItem::new(mtm);
        let view_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("查看"));
        mk(&view_menu, ns_string!("放大"), sel!(liteZoomIn:), ns_string!("+"));
        mk(&view_menu, ns_string!("缩小"), sel!(liteZoomOut:), ns_string!("-"));
        mk(&view_menu, ns_string!("实际大小"), sel!(liteZoomReset:), ns_string!("0"));
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        mk(&view_menu, ns_string!("全屏"), sel!(liteFullScreen:), &fn_key(0xF70E));
        mk(&view_menu, ns_string!("刷新页面"), sel!(liteReload:), &fn_key(0xF704));
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        mk(&view_menu, ns_string!("用户脚本"), sel!(liteShowScripts:), ns_string!(""));
        view_item.setSubmenu(Some(&view_menu));
        main_menu.addItem(&view_item);

        NSApp(mtm).setMainMenu(Some(&main_menu));
    }
}