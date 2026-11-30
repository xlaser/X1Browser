//! CEF 回调桥（macOS 窗口模式）。页面内输入/渲染由 CEF 原生处理，
//! 桥只管壳层事件：标题/地址/加载态/创建/关闭。
//! 与 Linux OSR 版不同：无 on_paint/鼠标转发/IME 桥。

use crate::shell::{with_shell, Tab};
use cef::*;
use objc2::rc::Retained;
use objc2::{sel, MainThreadOnly, Message};
use objc2_app_kit::NSView;
use std::cell::RefCell;
use std::rc::Rc;

/// 同步创建 CEF browser（原生窗口模式，嵌入 content 子视图）。
/// 视图挂载在创建返回后做（不在回调内调 CEF API）。
pub fn spawn_browser(tab: &Rc<Tab>, url: &str) {
    let Some((parent_ptr, bounds)) = with_shell(|sh| {
        let view = &sh.content;
        let ptr = (&**view) as *const NSView as sys::cef_window_handle_t;
        let b = view.bounds();
        (
            ptr,
            Rect {
                x: b.origin.x as i32,
                y: b.origin.y as i32,
                width: b.size.width as i32,
                height: b.size.height as i32,
            },
        )
    }) else {
        return;
    };

    let window_info = WindowInfo::default().set_as_child(parent_ptr, &bounds);
    let mut client = TabClient::new(tab.clone());
    let u = CefString::from(url);
    if let Some(browser) = browser_host_create_browser_sync(
        Some(&window_info),
        Some(&mut client),
        Some(&u),
        Some(&BrowserSettings::default()),
        None,
        None,
    ) {
        tab.bid.set(browser.identifier() as i64);
        *tab.browser.borrow_mut() = Some(browser.clone());

        // 取真实 CEF 视图挂到内容区，并随窗口缩放
        if let Some(host) = browser.host() {
            let handle = host.window_handle();
            let view_ptr = handle.cast::<NSView>();
            if let Some(v) = unsafe { view_ptr.as_ref() } {
                let v: Retained<NSView> = v.retain();
                unsafe {
                    v.setAutoresizingMask(
                        objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                            | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
                    );
                }
                with_shell(|sh| unsafe {
                    sh.content.addSubview(&v);
                });
                *tab.view.borrow_mut() = Some(v);
            }
        }
    }
}

wrap_client! {
    pub struct TabClient {
        tab: Rc<Tab>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(LiteLifeSpanHandler::new(self.tab.clone()))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(LiteDisplayHandler::new(self.tab.clone()))
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(LiteLoadHandler::new(self.tab.clone()))
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(LiteDownloadHandler::new(RefCell::new(String::new())))
        }

        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(LiteContextMenuHandler::new(self.tab.clone()))
        }
    }
}

wrap_life_span_handler! {
    struct LiteLifeSpanHandler {
        tab: Rc<Tab>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser.map(|b| b.clone()) else { return };
            self.tab.bid.set(browser.identifier() as i64);
            *self.tab.browser.borrow_mut() = Some(browser);
        }

        /// target=_blank / window.open → 接管为新标签
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            let url = target_url.map(|s| s.to_string()).unwrap_or_default();
            with_shell(|sh| {
                if url.is_empty() {
                    let home = sh.prefs.borrow().homepage.clone();
                    sh.new_tab(&home);
                } else {
                    sh.new_tab(&url);
                }
            });
            1 // 已自行处理，取消 CEF 默认弹窗
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let Some(b) = browser else { return };
            let bid = b.identifier() as i64;
            with_shell(|sh| sh.tab_closed(bid));
        }
    }
}

wrap_display_handler! {
    struct LiteDisplayHandler {
        tab: Rc<Tab>,
    }

    impl DisplayHandler {
        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            let bid = browser.map(|b| b.identifier() as i64).unwrap_or(-1);
            let title = title.map(|s| s.to_string()).unwrap_or_default();
            with_shell(|sh| sh.title_changed(bid, &title));
        }

        fn on_address_change(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            let bid = browser.map(|b| b.identifier() as i64).unwrap_or(-1);
            let url = url.map(|s| s.to_string()).unwrap_or_default();
            with_shell(|sh| sh.address_changed(bid, &url));
        }
    }
}

wrap_load_handler! {
    struct LiteLoadHandler {
        tab: Rc<Tab>,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            browser: Option<&mut Browser>,
            _is_loading: i32,
            can_go_back: i32,
            can_go_forward: i32,
        ) {
            // 回调内禁调 CEF API：状态直接用参数（纯 AppKit 更新）
            let bid = browser.map(|b| b.identifier() as i64).unwrap_or(-1);
            with_shell(|sh| sh.update_nav_state(bid, can_go_back != 0, can_go_forward != 0));
        }
    }
}
// ============ Download：NSSavePanel + 完成提示 ============

wrap_download_handler! {
    struct LiteDownloadHandler {
        last_name: RefCell<String>,
    }

    impl DownloadHandler {
        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            _download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> i32 {
            let Some(cb) = callback.cloned() else { return 0 };
            let name: String = suggested_name
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "下载文件".to_string());
            *self.last_name.borrow_mut() = name.clone();

            let mtm = objc2::MainThreadMarker::new().unwrap();
            unsafe {
                let panel = objc2_app_kit::NSSavePanel::new(mtm);
                panel.setNameFieldStringValue(&objc2_foundation::NSString::from_str(&name));
                panel.setCanCreateDirectories(true);
                let panel2 = panel.clone();
                let block = block2::RcBlock::new(move |response: objc2_app_kit::NSModalResponse| {
                    // NSModalResponseOK = 1；取消则不调 cont（callback 释放即取消下载）
                    if response == 1 {
                        if let Some(url) = panel2.URL() {
                            if let Some(path) = url.path() {
                                cb.cont(Some(&CefString::from(path.to_string().as_str())), 0);
                            }
                        }
                    }
                });
                panel.beginWithCompletionHandler(&block);
            }
            0
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            _callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let name = self.last_name.borrow().clone();
            if item.is_complete() != 0 {
                with_shell(|sh| sh.set_status(Some(&format!("✓ 已保存 {name}"))));
            }
        }
    }
}

// ============ 右键菜单：原生 NSMenu ============

wrap_context_menu_handler! {
    struct LiteContextMenuHandler {
        tab: Rc<Tab>,
    }

    impl ContextMenuHandler {
        fn run_context_menu(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            _model: Option<&mut MenuModel>,
            _callback: Option<&mut RunContextMenuCallback>,
        ) -> i32 {
            let mtm = objc2::MainThreadMarker::new().unwrap();
            let (x, y) = params.map(|p| (p.xcoord(), p.ycoord())).unwrap_or((-1, -1));
            let browser = browser.cloned();
            let frame = frame.cloned();
            unsafe {
                let menu = objc2_app_kit::NSMenu::new(mtm);
                let app = objc2_app_kit::NSApp(mtm);
                let delegate = app.delegate();
                let target: Option<&objc2::runtime::AnyObject> =
                    delegate.as_ref().map(|d| d.as_ref());
                let mk = |title: &str, action: objc2::runtime::Sel| {
                    let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                        objc2_app_kit::NSMenuItem::alloc(mtm),
                        &objc2_foundation::NSString::from_str(title),
                        Some(action),
                        &objc2_foundation::NSString::from_str(""),
                    );
                    item.setTarget(target);
                    menu.addItem(&item);
                };
                mk("后退", sel!(liteBack:));
                mk("前进", sel!(liteForward:));
                mk("刷新", sel!(liteReload:));
                mk("收藏此页", sel!(liteToggleBookmark:));
                menu.addItem(&objc2_app_kit::NSMenuItem::separatorItem(mtm));
                mk("复制", sel!(liteCopy:));
                mk("粘贴", sel!(litePaste:));
                mk("全选", sel!(liteSelectAll:));

                // 弹出位置：CEF 给的是内容区视图坐标
                if let Some(v) = self.tab.view.borrow().as_ref() {
                    let pt = objc2_foundation::NSPoint::new(x as f64, y as f64);
                    menu.popUpMenuPositioningItem_atLocation_inView(None, pt, Some(v));
                }
            }
            let _ = (browser, frame);
            1 // 已自行处理
        }
    }
}
