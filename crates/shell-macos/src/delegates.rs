//! WKWebView 的 delegate：导航策略 / 新窗口（UI delegate）/ 下载。
//! 全局单例；回调按 webview 指针匹配标签（Shell::tab_for_webview）。
//! 回调内只读参数、纯 AppKit 更新，不调 WebKit 的阻塞 API。
//!
//! window.open 不做任何接管，由 WebKit 按浏览器语义处理：目标是 _self/_top/_parent 的在原标签里
//! 跳转，真要开新窗口的才走 UI delegate（和 target=_blank 同一条路）。相对地址的解析、返回的
//! 窗口句柄都是 WebKit 自己的事。曾经用注入脚本覆写 window.open，把第一个参数原样交给壳去开
//! 新标签——洛谷首页的闸门页 window.open("/", "_self") 因此被当成了地址栏输入"/"，变成搜索
//! （examples/window_open_selftest.rs 守着这条路）。

use crate::shell::with_shell;
use block2::DynBlock;
use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
    MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::NSSavePanel;
use objc2_foundation::{NSError, NSString, NSURL, NSURLResponse};
use objc2_web_kit::{
    WKDownload, WKDownloadDelegate, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKUIDelegate,
    WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};
use std::cell::RefCell;

thread_local! {
    static NAV: RefCell<Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>>> = const { RefCell::new(None) };
    static UI: RefCell<Option<Retained<ProtocolObject<dyn WKUIDelegate>>>> = const { RefCell::new(None) };
    static DL: RefCell<Option<Retained<ProtocolObject<dyn WKDownloadDelegate>>>> = const { RefCell::new(None) };
}

// ============ 导航 delegate ============

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct LiteNavDelegate;

    impl LiteNavDelegate {
        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        unsafe fn did_start(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            with_shell(|sh| {
                if let Some(t) = sh.tab_for_webview(web_view) {
                    t.loading.set(true);
                }
            });
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        unsafe fn did_finish(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            with_shell(|sh| {
                if let Some(t) = sh.tab_for_webview(web_view) {
                    t.loading.set(false);
                }
            });
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        unsafe fn did_fail(
            &self,
            web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            with_shell(|sh| {
                if let Some(t) = sh.tab_for_webview(web_view) {
                    t.loading.set(false);
                }
                // -999 = NSURLErrorCancelled（用户取消/被新导航打断），静默
                if error.code() != -999 {
                    sh.set_status(Some(&format!("⚠ 加载失败：{}", error.localizedDescription())));
                }
            });
        }

        /// 响应策略：WebKit 能显示的 MIME 放行；不能显示的（附件/未知类型）转下载
        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        unsafe fn decide_response(
            &self,
            _web_view: &WKWebView,
            response: &WKNavigationResponse,
            decision_handler: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            let policy = if response.canShowMIMEType() {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Download
            };
            decision_handler.call((policy,));
        }

        /// 导航响应变成下载：挂上下载 delegate（保存面板 + 完成提示）
        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        unsafe fn became_download(
            &self,
            _web_view: &WKWebView,
            _response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            download.setDelegate(Some(&shared_download_delegate()));
        }

        /// 导航动作一律放行（target=_blank 的新窗口由 UI delegate 接管）
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        unsafe fn decide_action(
            &self,
            _web_view: &WKWebView,
            _action: &WKNavigationAction,
            decision_handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            decision_handler.call((WKNavigationActionPolicy::Allow,));
        }
    }

    unsafe impl NSObjectProtocol for LiteNavDelegate {}
    unsafe impl WKNavigationDelegate for LiteNavDelegate {}
}

// ============ UI delegate：新窗口导航 → 新标签 ============

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct LiteUIDelegate;

    impl LiteUIDelegate {
        /// 新窗口导航（<a target="_blank">、<form target>、window.open() 等）：开一个新标签，
        /// 把它的 web view 交给 WebKit，由 WebKit 在里面继续这次导航。
        /// 不实现这个方法的话，WebKit 会直接取消导航——表现为"点了没反应"。
        /// 这条路径由 examples/popup_selftest.rs 守着。
        /// window.open 的去向由 WebKit 判定，这里只会收到真正要开新窗口的那种
        /// （examples/window_open_selftest.rs）。
        ///
        /// 返回类型是裸指针：define_class! 的方法实现不能返回 Option<Retained<T>>。
        /// Retained::autorelease_ptr 交出 +0（自动释放）的指针，符合这个方法的 ObjC 惯例；
        /// 标签自己也持有这个 web view，不存在被提前释放的问题
        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        unsafe fn create_web_view(
            &self,
            _web_view: &WKWebView,
            configuration: &WKWebViewConfiguration,
            navigation_action: &WKNavigationAction,
            _window_features: &WKWindowFeatures,
        ) -> *mut WKWebView {
            let url = navigation_action
                .request()
                .URL()
                .and_then(|u| u.absoluteString())
                .map(|s| s.to_string())
                .unwrap_or_default();
            with_shell(|sh| sh.new_tab_for_navigation(configuration, &url))
                .map(Retained::autorelease_ptr)
                .unwrap_or(std::ptr::null_mut())
        }
    }

    unsafe impl NSObjectProtocol for LiteUIDelegate {}
    unsafe impl WKUIDelegate for LiteUIDelegate {}
}

// ============ 下载 delegate ============

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct LiteDownloadDelegate;

    impl LiteDownloadDelegate {
        /// 保存面板选目标路径；取消则传 null（下载取消）
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        unsafe fn decide_destination(
            &self,
            _download: &WKDownload,
            _response: &NSURLResponse,
            suggested_filename: &NSString,
            completion_handler: &DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            let mtm = MainThreadMarker::new().unwrap();
            let panel = NSSavePanel::savePanel(mtm);
            panel.setNameFieldStringValue(suggested_filename);
            panel.setCanCreateDirectories(true);
            if panel.runModal() == 1 {
                // NSModalResponseOK
                if let Some(url) = panel.URL() {
                    // +1 交给 completionHandler（WebKit 侧 retain；微泄漏可忽略）
                    completion_handler.call((Retained::into_raw(url),));
                    with_shell(|sh| {
                        sh.set_status(Some(&format!("↓ 下载中 {}", suggested_filename.to_string())))
                    });
                    return;
                }
            }
            completion_handler.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(downloadDidFinish:))]
        unsafe fn did_finish(&self, _download: &WKDownload) {
            with_shell(|sh| sh.set_status(Some("✓ 下载完成")));
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        unsafe fn did_fail(
            &self,
            _download: &WKDownload,
            error: &NSError,
            _resume_data: Option<&objc2_foundation::NSData>,
        ) {
            // -999 = 用户取消
            if error.code() != -999 {
                with_shell(|sh| sh.set_status(Some(&format!("⚠ 下载失败：{}", error.localizedDescription()))));
            }
        }
    }

    unsafe impl NSObjectProtocol for LiteDownloadDelegate {}
    unsafe impl WKDownloadDelegate for LiteDownloadDelegate {}
}

// ============ 单例访问 ============

pub fn shared_ui_delegate() -> Retained<ProtocolObject<dyn WKUIDelegate>> {
    UI.with(|s| {
        let mut slot = s.borrow_mut();
        if slot.is_none() {
            let mtm = MainThreadMarker::new().unwrap();
            let obj = LiteUIDelegate::alloc(mtm).set_ivars(());
            let obj: Retained<LiteUIDelegate> = unsafe { msg_send![super(obj), init] };
            *slot = Some(ProtocolObject::from_retained(obj));
        }
        slot.as_ref().unwrap().clone()
    })
}

pub fn shared_navigation_delegate() -> Retained<ProtocolObject<dyn WKNavigationDelegate>> {
    NAV.with(|s| {
        let mut slot = s.borrow_mut();
        if slot.is_none() {
            let mtm = MainThreadMarker::new().unwrap();
            let obj = LiteNavDelegate::alloc(mtm).set_ivars(());
            let obj: Retained<LiteNavDelegate> = unsafe { msg_send![super(obj), init] };
            *slot = Some(ProtocolObject::from_retained(obj));
        }
        slot.as_ref().unwrap().clone()
    })
}

pub fn shared_download_delegate() -> Retained<ProtocolObject<dyn WKDownloadDelegate>> {
    DL.with(|s| {
        let mut slot = s.borrow_mut();
        if slot.is_none() {
            let mtm = MainThreadMarker::new().unwrap();
            let obj = LiteDownloadDelegate::alloc(mtm).set_ivars(());
            let obj: Retained<LiteDownloadDelegate> = unsafe { msg_send![super(obj), init] };
            *slot = Some(ProtocolObject::from_retained(obj));
        }
        slot.as_ref().unwrap().clone()
    })
}
