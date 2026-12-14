//! 网页全屏自检（不上屏、不联网）：
//!   cargo run -p shell-macos --example fullscreen_selftest
//!
//! 起因：2026-12-08 在 YouTube 点全屏，提示"你的浏览器不支持全屏模式"。WKWebView 的 Fullscreen API
//! 默认是关的（SDK 头文件写明默认 NO），壳没有打开：页面里连 document.documentElement.requestFullscreen
//! 都不存在。YouTube 播放器正是按 document.fullscreenEnabled 这类属性判定"浏览器支持全屏"的。
//! 这跟浏览器标识、跟窗口能不能缩放都无关。
//!
//! 另外守着布局：页面全屏期间，WebKit 会把 web view 从内容区挪进它自己的容器（原位留一张占位视图，
//! 尺寸由 WebKit 管），期间窗口照样发 resize 通知。壳的布局这时不能再按内容区去摆这个 web view，
//! 否则全屏画面会缺一条工具栏那么高。真进全屏要窗口上屏，这里按 WebKit 的做法模拟"web view 被挪走
//! 再放回"这两步。
//!
//! 通过标准：以下各项都成立。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/cookies.rs"]
mod cookies;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/history_panel.rs"]
mod history_panel;
#[path = "../src/hover.rs"]
mod hover;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/site_list_editor.rs"]
mod site_list_editor;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{NSApplicationActivationPolicy, NSView};
use objc2_foundation::{NSError, NSPoint, NSRect, NSSize, NSString};
use objc2_web_kit::WKWebView;
use shell::Shell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// YouTube 播放器判定"支持全屏"用的那组属性，外加元素上有没有 requestFullscreen。
/// YouTube 的写法是四个带前缀的 *FullscreenEnabled 里有一个为真就算支持，这里取前两个
const API_JS: &str =
    "JSON.stringify([document.fullscreenEnabled, document.webkitFullscreenEnabled, \
                      typeof document.documentElement.requestFullscreen])";
const API_ON: &str = r#"[true,true,"function"]"#;

fn pump(seconds: f64) {
    unsafe {
        let rl: Retained<AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<AnyObject> =
            msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*mode, beforeDate: &*until];
    }
}

fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed().as_secs_f64() < timeout {
        sh.poll_current();
        if f() {
            return true;
        }
        pump(0.05);
    }
    f()
}

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

/// 在页面里求值并取回字符串；页面还没就绪或求值失败时为 None
fn eval(w: &WKWebView, js: &str) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let tx2 = tx.clone();
    let block = RcBlock::new(move |v: *mut AnyObject, _e: *mut NSError| {
        if !v.is_null() {
            let s: &NSString = unsafe { &*(v as *const NSString) };
            if let Some(tx) = tx2.lock().unwrap().take() {
                let _ = tx.send(s.to_string());
            }
        }
    });
    unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(js), Some(&block)) };
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(v) = rx.try_recv() {
            return Some(v);
        }
        pump(0.03);
    }
    None
}

/// 等页面能回答"支不支持全屏"为止，返回它的回答
fn fullscreen_api(sh: &Rc<Shell>, w: &WKWebView) -> Option<String> {
    let mut answer = None;
    wait_until(sh, 10.0, || {
        answer = eval(w, API_JS);
        answer.is_some()
    });
    answer
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 临时 HOME，不碰真实配置（后台标签休眠保持默认开启，下面要用）
        let root_dir = std::env::temp_dir().join(format!("lite-fullscreen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root_dir);
        std::fs::create_dir_all(root_dir.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root_dir);
        {
            let mut prefs = lite_core::prefs::Prefs::default();
            prefs.cache_backend = "memory".into();
            prefs.adblock_enabled = false;
            prefs.history_enabled = false;
            prefs.persist_cookies = false;
            prefs.save();
        }

        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        let mut all_ok = true;

        // 1) 新标签的页面支持 Fullscreen API
        let tab0 = sh.current_tab().expect("有当前标签");
        {
            let w = tab0.webview().unwrap();
            let got = fullscreen_api(&sh, &w);
            all_ok &= expect(
                got.as_deref() == Some(API_ON),
                &format!(
                    "新标签的页面支持 Fullscreen API（{}）",
                    got.as_deref().unwrap_or("求值失败")
                ),
            );
        }

        // 2) 休眠后唤醒的标签走另一处新建 web view 的代码，同样要带着这个能力
        sh.new_tab("about:blank");
        let tab1 = sh.tabs.borrow()[1].clone();
        sh.switch_tab(1);
        let old = Instant::now()
            .checked_sub(Duration::from_secs(31 * 60))
            .unwrap();
        tab0.last_active.set(old);
        let slept = wait_until(&sh, 8.0, || tab0.suspended.get());
        all_ok &= expect(slept, "后台老标签已休眠（为唤醒路径做准备）");
        sh.switch_tab(0);
        pump(0.3);
        {
            let w = tab0.webview().expect("唤醒后 web view 已重建");
            let got = fullscreen_api(&sh, &w);
            all_ok &= expect(
                got.as_deref() == Some(API_ON),
                &format!(
                    "休眠唤醒后重建的页面同样支持（{}）",
                    got.as_deref().unwrap_or("求值失败")
                ),
            );
        }

        // 3) 页面全屏期间：web view 不在内容区，布局不得动它
        //    壳建的窗口是 1200×800、没上屏也没缩放过；WebKit 进全屏时把 web view 摆成整个
        //    contentView 那么大，容器也挂在 contentView 底下
        let w = tab0.webview().unwrap();
        let full = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1200.0, 800.0));
        let root = sh.window.contentView().unwrap();
        let content = sh.content.clone();
        all_ok &= expect(
            root.bounds() == full,
            "（前提）窗口 contentView 是 1200×800",
        );

        let page = NSView::new(mtm); // 对应 WebKit 的全屏容器
        page.setFrame(full);
        root.addSubview(&page);
        let placeholder = NSView::new(mtm); // 对应 WebKit 留在原位的占位视图
        placeholder.setFrame(w.frame());
        content.addSubview(&placeholder);
        page.addSubview(&w);
        w.setFrame(full);

        // 留在内容区的后台标签：先故意摆歪，布局应当把它摆回来
        let w1 = tab1.webview().unwrap();
        w1.setFrame(NSRect::new(
            NSPoint::new(30.0, 30.0),
            NSSize::new(50.0, 50.0),
        ));

        sh.apply_layout(); // 窗口 resize 通知走的就是它

        all_ok &= expect(
            w.frame() == full,
            "全屏中的 web view 不被布局改动（保持整个 contentView 大小）",
        );
        all_ok &= expect(
            w1.frame() == content.bounds(),
            "还在内容区的后台标签照常布局",
        );

        // 4) 退出全屏：WebKit 把 web view 放回占位视图的位置，布局恢复照常
        w.removeFromSuperview();
        w.setFrame(placeholder.frame());
        content.addSubview(&w);
        placeholder.removeFromSuperview();
        page.removeFromSuperview();

        sh.apply_layout();
        all_ok &= expect(
            w.frame() == content.bounds(),
            "退出全屏后 web view 回到内容区，照常布局",
        );

        println!();
        if all_ok {
            println!("✅ 网页全屏自检全部通过");
            std::process::exit(0);
        } else {
            println!("❌ 网页全屏自检有失败项");
            std::process::exit(1);
        }
    });
}
