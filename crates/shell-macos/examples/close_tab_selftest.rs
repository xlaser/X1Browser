//! 关闭标签自检——不开窗口上屏、不联网：
//!
//!   cargo run -p shell-macos --example close_tab_selftest
//!
//! 起因：2026-12-04 用户报「bilibili 播放视频时关掉那个标签，视频在后台还在继续播放」。
//! close_tab 当时只做 stopLoading / 移除视图 / 清 delegate / 丢掉引用——没有任何一步真正关闭
//! 页面，页面能不能停，全看 WKWebView 对象什么时候被销毁。只要有什么东西还引用着它
//! （自动释放池、AppKit 在事件处理期间的临时引用……），关掉的标签就继续在后台跑脚本、放声音。
//!
//! 做法：建一个不上屏的壳，让第一个标签跑一个每 100ms 向壳报一次的页面；再开一个标签垫着
//! （关最后一个标签会退出应用），然后走壳自己的 close_tab 关掉第一个。
//! 通过标准：关闭之后页面不再有任何动静。关页面这个动作是异步生效的，关闭瞬间已经在途的
//! 几条消息还会到，所以给 0.5 秒宽限期，之后一条都不许有。
//!
//! 整个自检期间不排空最外层的自动释放池：这是最苛刻的条件，视图对象此时必然还被引用着
//! （实测引用计数停在 29），页面要是停了，只能是「显式关掉」的功劳。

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
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{class, define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::NSString;
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler, WKUserContentController};
use std::cell::Cell;
use std::time::Instant;

/// 持续向壳报信。用消息通道自己转自己，而不是定时器：页面不可见时定时器会被系统节流
/// （实测 3 秒才 8 次），消息通道不受影响，关闭前报信很密，关闭后哪怕多 1 条都能确定是「还在跑」
const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"></head><body><script>
let n = 0;
const report = () => window.webkit.messageHandlers.hb.postMessage("hb " + n);
const ch = new MessageChannel();
ch.port1.onmessage = () => {
  n++;
  if (n % 50 === 0) report();
  ch.port2.postMessage(0);
};
ch.port2.postMessage(0);
report();
</script></body></html>"#;

#[derive(Default)]
struct Heart {
    count: Cell<u32>,
}

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Heart]
    struct HeartBeat;

    impl HeartBeat {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        unsafe fn recv(&self, _c: &WKUserContentController, _msg: &WKScriptMessage) {
            self.ivars().count.set(self.ivars().count.get() + 1);
        }
    }

    unsafe impl NSObjectProtocol for HeartBeat {}
    unsafe impl WKScriptMessageHandler for HeartBeat {}
}

/// 跑主线程 run loop 一小段时间（一有事件就返回）
fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<objc2::runtime::AnyObject> = msg_send![class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> =
            msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

/// 让主线程 run loop 真的跑满 seconds 秒
fn spin(seconds: f64) {
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < seconds {
        pump(0.05);
    }
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 壳建在不上屏的窗口里（Shell::build 不显示窗口）
        let sh = shell::Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）：自检自身有问题");
            std::process::exit(2);
        }
        // 再开一个标签垫着：关最后一个标签会退出应用
        sh.new_tab("about:blank");
        sh.switch_tab(0);
        let tab0 = sh.tabs.borrow()[0].clone();

        // 往第一个标签的页面里接上消息通道，换成会持续报信的页面
        let hb: Retained<HeartBeat> = msg_send![super(HeartBeat::alloc(mtm).set_ivars(Heart::default())), init];
        let handler = ProtocolObject::from_retained(hb.clone());
        tab0
            .webview()
            .unwrap()
            .configuration()
            .userContentController()
            .addScriptMessageHandler_name(&handler, &NSString::from_str("hb"));
        tab0.webview().unwrap().loadHTMLString_baseURL(&NSString::from_str(PAGE), None);

        let started = Instant::now();
        while hb.ivars().count.get() == 0 && started.elapsed().as_secs_f64() < 8.0 {
            pump(0.05);
        }
        // 关闭前先量 3 秒基线：页面得真的在报信，否则「关了以后没动静」说明不了任何问题
        let n0 = hb.ivars().count.get();
        spin(3.0);
        let base = hb.ivars().count.get() - n0;
        println!(
            "关闭前 3 秒：页面报信 {base} 次；标签数 = {}；_close 可用 = {}",
            sh.tabs.borrow().len(),
            { let w = tab0.webview().unwrap(); let b: objc2::runtime::Bool = msg_send![&*w, respondsToSelector: sel!(_close)]; b.as_bool() }
        );
        if base == 0 {
            println!("❌ 页面在关闭前就没报信：自检自身跑不通");
            std::process::exit(2);
        }
        let _ = std::io::Write::flush(&mut std::io::stdout());

        // 走壳自己的关闭路径
        sh.close_tab(0);
        let closed = Instant::now();
        let after_close = sh.tabs.borrow().len();
        let still_listed = sh.tab_for_webview(&tab0.webview().unwrap()).is_some();
        println!(
            "close_tab(0) 之后：标签数 = {after_close}；被关标签还在标签栏里 = {still_listed}"
        );

        // 观察 6 秒，每 0.25 秒记一次累计新增
        let mut marks = Vec::new();
        while closed.elapsed().as_secs_f64() < 6.0 {
            spin(0.25);
            marks.push((closed.elapsed().as_secs_f64(), hb.ivars().count.get() - n0 - base));
        }
        println!("关闭后累计新增报信（每秒一记，共 6 秒）：");
        for (i, (t, n)) in marks.iter().enumerate() {
            if i % 4 == 3 {
                println!("  {t:>4.1}s  累计新增 {n}");
            }
        }
        let leaked = hb.ivars().count.get() - n0 - base;
        // 宽限期（0.5 秒）内到的：关闭瞬间已经在途的
        let early = marks.iter().find(|(t, _)| *t >= 0.5).map(|(_, n)| *n).unwrap_or(leaked);
        let late = leaked - early;
        let _ = std::io::Write::flush(&mut std::io::stdout());

        if late > 0 {
            println!(
                "❌ 关闭标签自检未通过：页面在关闭后又报信 {leaked} 次（头 0.5 秒 {early} 次，之后 {late} 次）——关掉的标签还在后台跑"
            );
            let _ = std::io::Write::flush(&mut std::io::stdout());
            std::process::exit(1);
        }
        if after_close != 1 {
            println!("❌ 关闭标签自检未通过：关闭后标签数应为 1，实际 {after_close}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            std::process::exit(1);
        }
        println!("✅ 关闭标签自检通过：关闭后页面不再有任何动静");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    });
}
