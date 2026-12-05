//! 标签网站图标自检（不上屏）：
//!   cargo run -p shell-macos --example favicon_selftest
//!
//! 覆盖页面声明的图标、/favicon.ico 回退、无图标，以及慢响应不得覆盖新导航。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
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
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::rc::Retained;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::NSString;
use shell::Shell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// 1×1 RGBA PNG。声明图标和回退图标使用不同 URL，以验证实际选择了哪条路径。
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xfa, 0xcf, 0xf0, 0x1f,
    0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

#[derive(Default)]
struct ServerState {
    fallback_enabled: AtomicBool,
    slow_started: AtomicBool,
}

fn pump(seconds: f64) {
    unsafe {
        let rl: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> =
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

fn response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)
}

fn page(title: &str, icon: Option<&str>) -> Vec<u8> {
    let link = icon
        .map(|href| format!("<link rel=\"shortcut icon\" href=\"{href}\">"))
        .unwrap_or_default();
    format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>{link}</head><body>{title}</body></html>")
        .into_bytes()
}

fn serve(mut stream: TcpStream, state: Arc<ServerState>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    if reader.read_line(&mut request)? == 0 {
        return Ok(());
    }
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim_end().is_empty() {
            break;
        }
    }
    match path.as_str() {
        "/custom" => response(
            &mut stream,
            "200 OK",
            "text/html",
            &page("custom", Some("/custom-icon.png")),
        ),
        "/fallback" => response(&mut stream, "200 OK", "text/html", &page("fallback", None)),
        "/missing" => response(&mut stream, "200 OK", "text/html", &page("missing", None)),
        "/slow" => response(
            &mut stream,
            "200 OK",
            "text/html",
            &page("slow", Some("/slow-icon.png")),
        ),
        "/fast" => response(
            &mut stream,
            "200 OK",
            "text/html",
            &page("fast", Some("/fast-icon.png")),
        ),
        "/custom-icon.png" | "/fast-icon.png" => response(&mut stream, "200 OK", "image/png", PNG),
        "/slow-icon.png" => {
            state.slow_started.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(700));
            response(&mut stream, "200 OK", "image/png", PNG)
        }
        "/favicon.ico" if state.fallback_enabled.load(Ordering::SeqCst) => {
            response(&mut stream, "200 OK", "image/png", PNG)
        }
        _ => response(&mut stream, "404 Not Found", "text/plain", b"not found"),
    }
}

fn current_icon(sh: &Shell) -> String {
    sh.current_tab()
        .map(|t| t.favicon_url.borrow().clone())
        .unwrap_or_default()
}

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let root = std::env::temp_dir().join(format!("lite-favicon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut prefs = lite_core::prefs::Prefs::default();
            prefs.cache_backend = "memory".into();
            prefs.adblock_enabled = false;
            prefs.history_enabled = false;
            prefs.persist_cookies = false;
            prefs.new_tab_links = false;
            prefs.save();
        }

        let state = Arc::new(ServerState::default());
        state.fallback_enabled.store(true, Ordering::SeqCst);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_state = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if let Ok(stream) = stream {
                    let state = server_state.clone();
                    std::thread::spawn(move || {
                        let _ = serve(stream, state);
                    });
                }
            }
        });
        let base = format!("http://127.0.0.1:{port}");
        let sh = Shell::build(&format!("{base}/custom"));
        let mut ok = true;

        ok &= expect(
            wait_until(&sh, 10.0, || {
                current_icon(&sh) == format!("{base}/custom-icon.png")
            }),
            "优先使用页面声明的 rel=icon",
        );

        sh.navigate(&format!("{base}/fallback"));
        ok &= expect(
            wait_until(&sh, 10.0, || {
                current_icon(&sh) == format!("{base}/favicon.ico")
            }),
            "页面没有声明时回退到 /favicon.ico",
        );

        state.fallback_enabled.store(false, Ordering::SeqCst);
        sh.navigate(&format!("{base}/missing"));
        let missing_settled = wait_until(&sh, 10.0, || {
            sh.current_tab().is_some_and(|t| {
                t.url.borrow().ends_with("/missing") && !t.loading.get() && !t.favicon_loading.get()
            })
        });
        ok &= expect(
            missing_settled && current_icon(&sh).is_empty(),
            "声明与默认图标都失败时保持默认符号",
        );

        state.fallback_enabled.store(true, Ordering::SeqCst);
        sh.navigate(&format!("{base}/slow"));
        ok &= expect(
            wait_until(&sh, 10.0, || state.slow_started.load(Ordering::SeqCst)),
            "慢图标请求已开始",
        );
        sh.navigate(&format!("{base}/fast"));
        ok &= expect(
            wait_until(&sh, 10.0, || {
                current_icon(&sh) == format!("{base}/fast-icon.png")
            }),
            "新导航取得自己的图标",
        );
        pump(1.0);
        sh.poll_current();
        ok &= expect(
            current_icon(&sh) == format!("{base}/fast-icon.png"),
            "旧导航的慢响应不会覆盖新图标",
        );

        if ok {
            println!("✅ 标签网站图标自检通过");
            std::process::exit(0);
        }
        println!("❌ 标签网站图标自检失败");
        std::process::exit(1);
    });
}
