//! 新窗口链接自检——不联网（会短暂弹出一个窗口，自检结束自动退出）：
//!
//!   cargo run -p shell-macos --example popup_selftest
//!
//! 起因：2026-12-02 发现 bilibili 首页点视频"没有任何反应"。视频卡片是 <a target="_blank">，
//! 这种导航要由 WKUIDelegate 的 createWebViewWithConfiguration: 提供一个新 web view；
//! 壳里没实现它，WebKit 就按文档所说直接取消导航。只读代码看不出来，所以有了这个自检。
//!
//! 做法：建一个 Shell，换成一段带 target=_blank 链接的测试页，把一对原生鼠标事件交给
//! 窗口的事件入口去点击它（和真实点击同一条路径），再检查多出来的那个标签：URL 对得上，
//! 而且 WebKit 确实往它的 web view 里完成了导航。链接指向 about:blank，不产生任何网络请求。
//! 通过标准：以下各项都成立。

// 自检用 #[path] 把整个源码模块包进来，只调用其中一小部分：没被调用的函数在这里是正常的
#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/cookies.rs"]
mod cookies;
#[path = "../src/history_panel.rs"]
mod history_panel;
#[path = "../src/hover.rs"]
mod hover;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/site_list_editor.rs"]
mod site_list_editor;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::NSString;
use objc2_web_kit::WKWebView;

/// 测试页里的链接：target=_blank，目标不联网。
/// onclick 改标题：用来区分"点击没到页面"和"到了但导航被取消"
const TARGET: &str = "about:blank?opened=1";
const PAGE: &str = r#"<html><head><title>before</title></head><body onclick="document.title='clicked'"><a id="l" href="about:blank?opened=1" target="_blank">open</a></body></html>"#;

/// 跑主线程 run loop 一小段时间：WebKit 的导航和 delegate 回调都在这上面派发
fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<AnyObject> = msg_send![class!(NSRunLoop), currentRunLoop];
        // NSDefaultRunLoopMode 的实际取值
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<AnyObject> =
            msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

/// 反复跑 run loop 直到条件成立；返回是否在超时内成立
fn wait_until(timeout: f64, mut done: impl FnMut() -> bool) -> bool {
    let rounds = (timeout / 0.05).ceil() as usize;
    for _ in 0..rounds {
        if done() {
            return true;
        }
        pump(0.05);
    }
    done()
}

fn title_of(webview: &WKWebView) -> Option<String> {
    unsafe { webview.title().map(|t| t.to_string()) }
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // Shell::create 会把窗口显示出来；自检用不着上屏，立刻撤下
        let sh = shell::Shell::create("about:blank");
        sh.window.orderOut(None);
        let mut failed: Vec<String> = Vec::new();
        let tab0 = sh.tabs.borrow()[0].clone();

        // 0. 等首屏自己的加载结束，再换成测试页。以页面标题为准：loading 标志分不清
        //    前一次加载的结束和这一次的开始，抢着发会被前一次的结束事件骗过去
        let _ = wait_until(5.0, || !tab0.loading.get());
        tab0.webview().unwrap().loadHTMLString_baseURL(&NSString::from_str(PAGE), None);
        if wait_until(5.0, || title_of(&tab0.webview().unwrap()).as_deref() == Some("before")) {
            println!("✓ 测试页面加载完成");
        } else {
            failed.push("测试页面 5 秒内没加载完：自检本身有问题".into());
        }

        // 1. 源 web view 必须挂着 UI delegate：没有它，target=_blank 的导航会被 WebKit 取消
        if tab0.webview().unwrap().UIDelegate().is_some() {
            println!("✓ web view 挂了 UI delegate");
        } else {
            failed.push("web view 没有 UI delegate：target=_blank 的导航会被 WebKit 取消".into());
        }

        // 2. 点击链接：evaluateJavaScript 自带用户手势，等同用户点击
        tab0.webview().unwrap().evaluateJavaScript_completionHandler(
            &NSString::from_str("document.getElementById('l').click();"),
            None,
        );
        if wait_until(2.0, || title_of(&tab0.webview().unwrap()).as_deref() == Some("clicked")) {
            println!("✓ 点击到达了页面");
        } else {
            failed.push("点击没有到达页面（标题没变）：自检本身有问题".into());
        }

        // 3. 新标签
        if wait_until(3.0, || sh.tabs.borrow().len() >= 2) {
            println!("✓ 点击 target=_blank 链接后出现了新标签");
        } else {
            failed.push("点击 target=_blank 链接后 3 秒内没有出现新标签（就是\"点了没反应\"）".into());
        }

        // 4. 新标签：URL 对得上；WebKit 在它的 web view 里完成了导航；显示与否遵循设置
        let new_tab = sh.tabs.borrow().get(1).cloned();
        if let Some(t1) = new_tab {
            let url = t1.url.borrow().clone();
            if url == TARGET {
                println!("✓ 新标签 URL：{url}");
            } else {
                failed.push(format!("新标签 URL 不对：{url}（期望 {TARGET}）"));
            }
            if wait_until(3.0, || !t1.loading.get()) {
                println!("✓ WebKit 在新标签的 web view 里完成了导航");
            } else {
                failed.push("新标签的 web view 一直没完成导航：交给 WebKit 的可能不是它".into());
            }
            // 壳不往页面里注入脚本：window.open 交给 WebKit 原生处理。
            // 注入覆写曾把洛谷闸门页的 window.open("/", "_self") 变成搜索"/"（见 window_open_selftest）
            let scripts = t1.webview().unwrap().configuration().userContentController().userScripts().len();
            if scripts == 0 {
                println!("✓ 壳没有往页面注入脚本（window.open 由 WebKit 原生处理）");
            } else {
                failed.push(format!("新标签配置里有 {scripts} 个注入脚本（期望 0）：window.open 不能被覆写"));
            }
            let auto = sh.prefs.borrow().auto_switch_new_tab;
            let ok = if auto { sh.current.get() == 1 } else { t1.webview().unwrap().isHidden() };
            if ok {
                println!("✓ 显示与否遵循设置（自动切换新标签 = {auto}）");
            } else {
                failed.push(format!("显示与否与设置不符（自动切换新标签 = {auto}）"));
            }
        }

        let _ = std::io::Write::flush(&mut std::io::stdout());
        if failed.is_empty() {
            println!("✅ 新窗口链接自检通过");
            std::process::exit(0);
        }
        println!("❌ 新窗口链接自检未通过：");
        for f in &failed {
            println!("   - {f}");
        }
        let _ = std::io::Write::flush(&mut std::io::stdout());
        std::process::exit(1);
    });
}
