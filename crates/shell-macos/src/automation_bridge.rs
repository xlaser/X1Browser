//! 页面自动化 mac 桥接（AutomationBridge 的 WKWebView 实现，唯一平台边界）。
//! 注入装配：engine.js bundle + LB.boot(meta, IIFE(清单 body))；DocumentEnd 主框架。
//! 清单 hooks.early（字符串）单独 DocumentStart 注入（首导航异步提取、缓存供后续导航）。
//! 消息回传：WKScriptMessageHandler `lbAutoMsg` → trace 环缓。
//! 急停顺序（设计 §5.1）：先 eval 置 __lbAutoStop，再 remove_all 重建（不可颠倒）。

use lite_core::automation::{self, Automation, AutomationBridge, InjectTime};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_foundation::NSString;
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler, WKUserScript, WKUserScriptInjectionTime, WKWebView};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

thread_local! {
    static STORE: RefCell<Option<Rc<Automation>>> = const { RefCell::new(None) };
    static STOP: Cell<bool> = const { Cell::new(false) };
    /// 桥接 trait 的临时注入（id → 源码/时机/主框架），重建时一并装配
    static ADHOC: RefCell<HashMap<usize, Vec<(String, String, InjectTime, bool)>>> =
        RefCell::new(HashMap::new());
    static ATTACHED: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
    static SINK: RefCell<Option<Rc<dyn Fn(&str, &str)>>> = const { RefCell::new(None) };
    static EARLY: RefCell<HashMap<u64, String>> = RefCell::new(HashMap::new());
}

pub fn store() -> Rc<Automation> {
    STORE.with(|s| s.borrow_mut().get_or_insert_with(Automation::new).clone())
}

fn key(w: &WKWebView) -> usize {
    w as *const WKWebView as usize
}

fn js_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn add_script(webview: &WKWebView, source: &str, time: InjectTime, main_only: bool) {
    let mtm = MainThreadMarker::new().unwrap();
    let t = match time {
        InjectTime::DocumentStart => WKUserScriptInjectionTime::AtDocumentStart,
        InjectTime::DocumentEnd => WKUserScriptInjectionTime::AtDocumentEnd,
    };
    unsafe {
        let us = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(source),
            t,
            main_only,
        );
        webview.configuration().userContentController().addUserScript(&us);
    }
}

// 消息 handler：引擎 trace/事件 → sink（默认进 trace 环缓）
define_class! {
    #[unsafe(super(objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    struct LiteAutoMsg;

    impl LiteAutoMsg {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        unsafe fn did_receive(
            &self,
            _controller: &objc2_web_kit::WKUserContentController,
            message: &WKScriptMessage,
        ) {
            let body = message.body();
            let s = body.downcast_ref::<NSString>().map(|s| s.to_string()).unwrap_or_default();
            if s.is_empty() {
                return;
            }
            let channel = automation::parse_flat_json(&s)
                .and_then(|m| m.get("ch").cloned())
                .unwrap_or_default();
            SINK.with(|sink| {
                if let Some(f) = sink.borrow().as_ref() {
                    f(&channel, &s);
                } else if channel == "trace" {
                    automation::trace_push(&s);
                }
            });
        }
    }
}
unsafe impl NSObjectProtocol for LiteAutoMsg {}
unsafe impl WKScriptMessageHandler for LiteAutoMsg {}

thread_local! {
    static HANDLER: RefCell<Option<Retained<LiteAutoMsg>>> = const { RefCell::new(None) };
}

fn attach_handler(webview: &WKWebView) {
    let k = key(webview);
    let need = ATTACHED.with(|a| a.borrow_mut().insert(k));
    if !need {
        return;
    }
    let mtm = MainThreadMarker::new().unwrap();
    HANDLER.with(|h| {
        let handler = h.borrow_mut().get_or_insert_with(|| unsafe {
            let obj = LiteAutoMsg::alloc(mtm).set_ivars(());
            msg_send![super(obj), init]
        }).clone();
        let proto = ProtocolObject::from_ref(&*handler);
        unsafe {
            webview
                .configuration()
                .userContentController()
                .addScriptMessageHandler_name(proto, &NSString::from_str("lbAutoMsg"));
        }
    });
}

/// 装配清单注入（重建时由壳调用；STOP 时不装）
pub fn add_manifest_scripts(webview: &WKWebView, url: &str) {
    if STOP.with(|s| s.get()) {
        return;
    }
    let manifests = store().matching(url);
    if manifests.is_empty() {
        return;
    }
    attach_handler(webview);
    for m in manifests {
        let matches_json: Vec<String> = m.matches.iter().map(|r| format!("\"{}\"", js_escape(r))).collect();
        let meta = format!(
            "{{\"id\":{},\"name\":\"{}\",\"version\":{},\"matches\":[{}]}}",
            m.id, js_escape(&m.name), m.version, matches_json.join(",")
        );
        let source = format!(
            "{};\nLB.boot({}, (function(){{\"use strict\";\n{}\n}})());",
            automation::ENGINE_JS, meta, m.body
        );
        add_script(webview, &source, InjectTime::DocumentEnd, true);
        // hooks.early：字符串钩子抢在页面脚本前（首导航异步提取缓存，后续导航命中）
        if let Some(early) = EARLY.with(|e| e.borrow().get(&m.id).cloned()) {
            if !early.is_empty() {
                add_script(webview, &early, InjectTime::DocumentStart, true);
            }
        } else {
            let id = m.id;
            let w = unsafe { Retained::retain(webview as *const _ as *mut WKWebView) }.expect("retain webview");
            let probe = format!(
                "(function(){{try{{var M=(function(){{\"use strict\";\n{}\n}})();return (M.hooks&&typeof M.hooks.early==='string')?M.hooks.early:'';}}catch(e){{return '';}}}})()",
                m.body
            );
            let block = block2::RcBlock::new(move |val: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
                let s = unsafe { val.as_ref() }
                    .and_then(|o| o.downcast_ref::<NSString>())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                EARLY.with(|e| e.borrow_mut().insert(id, s));
            });
            unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(&probe), Some(&block)); }
        }
    }
}

/// 临时注入（trait inject 落点）：重建时装配
pub fn add_adhoc(webview: &WKWebView) {
    let k = key(webview);
    let items = ADHOC.with(|a| a.borrow().get(&k).cloned()).unwrap_or_default();
    for (_, source, time, main_only) in items {
        add_script(webview, &source, time, main_only);
    }
}

/// 急停：先置标志（在飞文档自停），再重建去掉注入（新文档无引擎）
pub fn stop_all() {
    STOP.with(|s| s.set(true));
    for sh in crate::shell::all_shells() {
        let tabs: Vec<Rc<crate::shell::Tab>> = sh.tabs.borrow().iter().cloned().collect();
        for t in tabs {
            if let Some(w) = t.webview() {
                unsafe {
                    w.evaluateJavaScript_completionHandler(
                        &NSString::from_str("window.__lbAutoStop=true;"),
                        None,
                    );
                }
                sh.rebuild_page_injections(&w, &t.url.borrow().clone());
            }
        }
    }
}

pub fn resume() {
    STOP.with(|s| s.set(false));
    for sh in crate::shell::all_shells() {
        let tabs: Vec<Rc<crate::shell::Tab>> = sh.tabs.borrow().iter().cloned().collect();
        for t in tabs {
            if let Some(w) = t.webview() {
                unsafe {
                    w.evaluateJavaScript_completionHandler(
                        &NSString::from_str("window.__lbAutoStop=false;"),
                        None,
                    );
                }
                sh.rebuild_page_injections(&w, &t.url.borrow().clone());
            }
        }
    }
}

/// 自检/调试：trace 查询
#[allow(dead_code)]
pub fn debug_trace(origin: &str) -> Vec<automation::TraceEntry> {
    automation::trace_query(origin)
}

#[allow(dead_code)]
pub fn debug_stop() {
    stop_all();
}

#[allow(dead_code)]
pub fn debug_resume() {
    resume();
}

// ---- AutomationBridge trait 实现 ----

// 目前只有自检/测试侧构造（bin 里无调用点），按仓库惯例 allow
#[allow(dead_code)]
pub struct MacBridge {
    pub webview: Retained<WKWebView>,
}

impl AutomationBridge for MacBridge {
    fn inject(&self, id: &str, source: &str, time: InjectTime, main_frame_only: bool) {
        let k = key(&self.webview);
        ADHOC.with(|a| {
            let mut a = a.borrow_mut();
            let v = a.entry(k).or_default();
            v.retain(|(i, _, _, _)| i != id);
            v.push((id.to_string(), source.to_string(), time, main_frame_only));
        });
        let url = unsafe { self.webview.URL() }
            .and_then(|u| u.absoluteString())
            .map(|s| s.to_string())
            .unwrap_or_default();
        crate::shell::with_shell_for_webview(&self.webview, |sh| {
            sh.rebuild_page_injections(&self.webview, &url);
        });
    }

    fn remove(&self, id: &str) {
        let k = key(&self.webview);
        ADHOC.with(|a| {
            if let Some(v) = a.borrow_mut().get_mut(&k) {
                v.retain(|(i, _, _, _)| i != id);
            }
        });
        let url = unsafe { self.webview.URL() }
            .and_then(|u| u.absoluteString())
            .map(|s| s.to_string())
            .unwrap_or_default();
        crate::shell::with_shell_for_webview(&self.webview, |sh| {
            sh.rebuild_page_injections(&self.webview, &url);
        });
    }

    fn remove_all(&self) {
        let k = key(&self.webview);
        ADHOC.with(|a| {
            a.borrow_mut().remove(&k);
        });
        let url = unsafe { self.webview.URL() }
            .and_then(|u| u.absoluteString())
            .map(|s| s.to_string())
            .unwrap_or_default();
        crate::shell::with_shell_for_webview(&self.webview, |sh| {
            sh.rebuild_page_injections(&self.webview, &url);
        });
    }

    fn eval(&self, js: &str, done: Box<dyn FnOnce(Option<String>)>) {
        // RcBlock 要求 Fn：FnOnce 回调包进 RefCell 取用一次
        let done = RefCell::new(Some(done));
        let block = block2::RcBlock::new(move |val: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
            let s = unsafe { val.as_ref() }
                .and_then(|o| o.downcast_ref::<NSString>())
                .map(|s| s.to_string());
            if let Some(f) = done.borrow_mut().take() {
                f(s);
            }
        });
        unsafe {
            self.webview.evaluateJavaScript_completionHandler(&NSString::from_str(js), Some(&block));
        }
    }

    fn set_message_sink(&self, sink: Box<dyn Fn(&str, &str)>) {
        SINK.with(|s| *s.borrow_mut() = Some(Rc::from(sink)));
    }
}