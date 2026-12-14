//! window.open 自检——不联网（在本机回环上起一个小 HTTP 服务；窗口不上屏）：
//!
//!   cargo run -p shell-macos --example window_open_selftest
//!
//! 起因：2026-12-03 地址栏输入 luogu.com.cn，结果变成了必应搜索"/"（search?q=%2F）。
//! 洛谷对首次访问返回的不是首页，而是一个脚本闸门页：
//!     window.open("/", "_self"); document.cookie = "C3VK=…"
//! 在浏览器里这句是"当前标签跳到本站的 /"，带着 cookie 再请求一次才是真正的首页。
//! 当时壳往每个页面注入脚本，把 window.open 整个覆写掉，把第一个参数原样发给原生端去开
//! 新标签；原生端又把它当地址栏输入规范化——"/" 不含小数点，被判成搜索词。
//! 只读代码看不出来（要等页面里的脚本真的跑起来），所以有了这个自检。
//!
//! 做法：本机起一个模仿洛谷闸门的小服务（没有 cookie 就回闸门页，有 cookie 才回真正的页面），
//! 让标签依次访问它，检查三件事：
//!   1. 闸门页的 window.open("/", "_self") 在当前标签里跳转，最终停在真正的页面上，标签数不变；
//!   2. window.open("/opened") 开新标签，相对地址按页面基准解析成了绝对地址，而且真的加载完；
//!   3. window.open("about:blank") 返回的窗口句柄可用：给它设 location 能把新标签带到目标页
//!      （第三方登录弹窗就是这个写法）。
//!   4. 脚本开出的页面里 window.close() 能关掉该标签（webViewDidClose 回调；
//!      学习平台播放页右上角 ✖ 的收尾就是这条路径）。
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

use objc2::{class, msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::NSString;
use objc2_web_kit::WKWebView;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// 跑主线程 run loop 一小段时间：WebKit 的导航和 delegate 回调都在这上面派发
fn pump(seconds: f64) {
    unsafe {
        let run_loop: objc2::rc::Retained<objc2::runtime::AnyObject> = msg_send![class!(NSRunLoop), currentRunLoop];
        // NSDefaultRunLoopMode 的实际取值
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: objc2::rc::Retained<objc2::runtime::AnyObject> =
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

fn url_of(webview: &WKWebView) -> String {
    unsafe { webview.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default() }
}

/// 加载到了哪一步（失败信息用）
fn load_state_of(webview: &WKWebView) -> String {
    unsafe {
        let loading = if webview.isLoading() { "仍在加载" } else { "已停止加载" };
        format!("标题 {:?}，{loading}，进度 {:.0}%", title_of(webview), webview.estimatedProgress() * 100.0)
    }
}

/// 本机回环 HTTP 服务：模仿洛谷的闸门。返回基地址。
/// 闸门 cookie 的名字带上进程号：每次运行都是"首次访问"，不会被上次运行留下的 cookie 绕过闸门
fn start_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("起不了本机测试服务");
    let port = listener.local_addr().expect("没有本机地址").port();
    let cookie = format!("C3VK_{}", std::process::id());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            // 每个连接一个线程：WebKit 会预先开一些空着的连接，串行处理会被它们卡住
            let cookie = cookie.clone();
            std::thread::spawn(move || serve(stream, &cookie));
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn page(path: &str, has_cookie: bool, cookie: &str) -> String {
    let doc = |title: &str| {
        format!("<!doctype html><html><head><title>{title}</title></head><body>{title}</body></html>")
    };
    match path {
        "/" if has_cookie => doc("real page"),
        "/" => format!(r#"<script>window.open("/", "_self"); document.cookie = "{cookie}=1; path=/";</script>"#),
        "/opener" => doc("opener page"),
        "/opened" => doc("opened page"),
        "/moved" => doc("moved page"),
        "/search" => doc("search page"),
        _ => doc("other page"),
    }
}

fn serve(mut stream: TcpStream, cookie: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let Ok(n) = stream.read(&mut chunk) else { return };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 64 * 1024 {
            return;
        }
    }
    let req = String::from_utf8_lossy(&buf).to_ascii_lowercase();
    let path = req.split_whitespace().nth(1).unwrap_or("/");
    let path = path.split(['?', '#']).next().unwrap_or("/");
    // 请求已整体转成小写，cookie 名也要用小写去找
    let wanted = format!("{}=", cookie.to_ascii_lowercase());
    let has_cookie = req.lines().any(|l| l.starts_with("cookie:") && l.contains(&wanted));
    let body = page(path, has_cookie, cookie);
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

/// 从 `from` 开始多出来的标签（的地址），用来在失败信息里指认"多开的标签去了哪"
fn extra_tabs(sh: &shell::Shell, from: usize) -> Vec<String> {
    sh.tabs.borrow()[from..].iter().map(|t| t.url.borrow().clone()).collect()
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let with_rules = std::env::var_os("LITE_WINDOW_OPEN_RULES").is_some();
        let root = std::env::temp_dir().join(format!("lite-window-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser/adblock")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut prefs = lite_core::prefs::Prefs::default();
            prefs.cache_backend = "memory".into();
            prefs.adblock_enabled = with_rules;
            prefs.history_enabled = false;
            prefs.persist_cookies = false;
            prefs.save();
        }
        if with_rules {
            // 与本站无关的小规则：只验证启动等待/释放，不干扰导航结果
            std::fs::write(
                root.join("Library/Application Support/X1Browser/adblock/rules-0.json"),
                r#"[{"trigger":{"url-filter":"example\\.invalid"},"action":{"type":"block"}}]"#,
            )
            .unwrap();
            std::fs::write(
                root.join("Library/Application Support/X1Browser/adblock/meta.txt"),
                "v2\n1\n0\n1\n",
            )
            .unwrap();
        }

        let base = start_server();
        // 不上屏：这个测试只需要真实 WKWebView 和 delegate，不需要窗口可见
        let sh = shell::Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        let mut failed: Vec<String> = Vec::new();
        let tab0 = sh.tabs.borrow()[0].clone();
        let _ = wait_until(5.0, || !tab0.loading.get());

        // 0. 前置：标签能从本机服务加载页面。不成立的话是自检环境有问题（比如明文 HTTP 被拦），不是壳的错
        sh.navigate(&format!("{base}/opener"));
        if wait_until(5.0, || title_of(&tab0.webview().unwrap()).as_deref() == Some("opener page")) {
            println!("✓ 标签能从本机测试服务加载页面");
        } else {
            failed.push(format!(
                "标签 5 秒内没从本机测试服务加载出页面：自检环境有问题（现在停在 {}）",
                url_of(&tab0.webview().unwrap())
            ));
        }

        // 1. 闸门页：window.open("/", "_self") 是在当前标签里跳转
        let before = sh.tabs.borrow().len();
        sh.navigate(&format!("{base}/"));
        if wait_until(5.0, || title_of(&tab0.webview().unwrap()).as_deref() == Some("real page")) {
            println!("✓ 闸门页在当前标签里跳转，到达了真正的页面");
        } else {
            failed.push(format!(
                "闸门页的 window.open(\"/\", \"_self\") 没有在当前标签里跳转：现在停在 {}",
                url_of(&tab0.webview().unwrap())
            ));
        }
        let after = sh.tabs.borrow().len();
        if after == before {
            println!("✓ 标签数没变");
        } else {
            let extra = extra_tabs(&sh, before);
            failed.push(format!(
                "多出了 {} 个标签，地址 {extra:?}：\"/\" 被当成了地址栏输入",
                after - before
            ));
            // 别让它真的去访问搜索引擎
            for t in sh.tabs.borrow()[before..].iter() {
                t.webview().unwrap().stopLoading();
            }
        }
        if title_of(&tab0.webview().unwrap()).as_deref() == Some("search page") {
            failed.push("当前标签自己变成了搜索页".into());
        }

        // 2. window.open 开新标签：相对地址要按页面基准解析
        sh.navigate(&format!("{base}/opener"));
        let _ = wait_until(5.0, || title_of(&tab0.webview().unwrap()).as_deref() == Some("opener page"));
        let before = sh.tabs.borrow().len();
        tab0.webview().unwrap().evaluateJavaScript_completionHandler(
            &NSString::from_str("window.open('/opened');"),
            None,
        );
        let want = format!("{base}/opened");
        if wait_until(3.0, || sh.tabs.borrow().len() > before) {
            let t = sh.tabs.borrow()[before].clone();
            let got = t.url.borrow().clone();
            if got == want {
                println!("✓ window.open 开了新标签，相对地址解析成了 {want}");
            } else {
                failed.push(format!(
                    "新标签的地址是 {got}（期望 {want}）：相对地址没有被按页面基准解析"
                ));
                t.webview().unwrap().stopLoading();
            }
            if wait_until(10.0, || title_of(&t.webview().unwrap()).as_deref() == Some("opened page")) {
                println!("✓ 新标签真的把页面加载完了");
            } else {
                failed.push(format!(
                    "新标签没有加载出目标页面（现在停在 {}，{}）",
                    url_of(&t.webview().unwrap()),
                    load_state_of(&t.webview().unwrap())
                ));
            }
        } else {
            failed.push("window.open 没有开出新标签".into());
        }

        // 3. 窗口句柄：window.open("about:blank") 返回的窗口要能用（第三方登录弹窗的写法）
        let before = sh.tabs.borrow().len();
        tab0.webview().unwrap().evaluateJavaScript_completionHandler(
            &NSString::from_str("var w = window.open('about:blank'); if (w) { w.location = '/moved'; }"),
            None,
        );
        if wait_until(3.0, || sh.tabs.borrow().len() > before) {
            let t = sh.tabs.borrow()[before].clone();
            if wait_until(10.0, || title_of(&t.webview().unwrap()).as_deref() == Some("moved page")) {
                println!("✓ window.open 返回的窗口句柄可用：设置 location 后新标签到达了目标页");
            } else {
                failed.push(format!(
                    "窗口句柄不可用：设置的 location 没有生效，新标签停在 {}（{}）",
                    url_of(&t.webview().unwrap()),
                    load_state_of(&t.webview().unwrap())
                ));
            }
        } else {
            failed.push("window.open('about:blank') 没有开出新标签".into());
        }

        // 4. window.close()：脚本开出来的页面能自关（学习平台播放页 ✖ 的收尾路径）
        let before = sh.tabs.borrow().len();
        tab0.webview().unwrap().evaluateJavaScript_completionHandler(
            &NSString::from_str("window.open('/opened');"),
            None,
        );
        if wait_until(3.0, || sh.tabs.borrow().len() > before) {
            let t = sh.tabs.borrow()[before].clone();
            let _ = wait_until(10.0, || title_of(&t.webview().unwrap()).as_deref() == Some("opened page"));
            t.webview().unwrap().evaluateJavaScript_completionHandler(
                &NSString::from_str("window.close();"),
                None,
            );
            if wait_until(3.0, || sh.tabs.borrow().len() == before) {
                println!("✓ window.close() 关掉了脚本开出的标签");
            } else {
                failed.push("window.close() 没有关掉标签（webViewDidClose 没接上？）".into());
            }
        } else {
            failed.push("用例4：window.open 没有开出新标签".into());
        }

        if failed.is_empty() && !with_rules {
            let child_ok = std::process::Command::new(std::env::current_exe().unwrap())
                .env("LITE_WINDOW_OPEN_RULES", "1")
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if !child_ok {
                failed.push("开启缓存规则后的导航子进程场景失败".into());
            }
        }

        let _ = std::io::Write::flush(&mut std::io::stdout());
        if failed.is_empty() {
            println!("✅ window.open 自检通过");
            std::process::exit(0);
        }
        println!("❌ window.open 自检未通过：");
        for f in &failed {
            println!("   - {f}");
        }
        let _ = std::io::Write::flush(&mut std::io::stdout());
        std::process::exit(1);
    });
}
