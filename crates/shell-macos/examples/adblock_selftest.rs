//! 广告过滤自检——不开窗口上屏、不联网（只连 127.0.0.1）：
//!
//!   cargo run -p shell-macos --example adblock_selftest
//!
//! 做法：在临时 HOME 里预置一份内容拦截器规则（阻断 /ad.js、隐藏 .ad-banner），
//! 让 Shell 启动时走「编译规则 → 挂到新标签配置」这条真实链路，再加载本地页面：
//! 通过标准是服务器**收不到** /ad.js 请求、广告位样式为 display:none。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8">
<script src="/ad.js"></script></head><body>
<div id="ad" class="ad-banner" style="width:100px;height:20px">AD</div>
<div id="ok">ok</div></body></html>"#;

/// 预置的规则：阻断 ad.js；只在 127.0.0.1 上隐藏 .ad-banner
const RULES_JSON: &str = concat!(
    r#"[{"trigger":{"url-filter":"ad\\.js"},"action":{"type":"block"}},"#,
    r#"{"trigger":{"url-filter":".*","if-domain":["127.0.0.1"]},"#,
    r#""action":{"type":"css-display-none","selector":".ad-banner"}}]"#
);

fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < timeout {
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

fn serve(mut stream: TcpStream, ad_hits: Arc<AtomicUsize>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim_end().is_empty() {
            break;
        }
    }
    let (body, ctype): (&[u8], &str) = match path.as_str() {
        "/page.html" => (PAGE.as_bytes(), "text/html"),
        "/ad.js" => {
            ad_hits.fetch_add(1, Ordering::SeqCst);
            (b"window.adLoaded=true;", "application/javascript")
        }
        _ => {
            stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            return Ok(());
        }
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ctype,
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    Ok(())
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 临时 HOME：预置编译好的规则缓存，启动时直接走「编译 → 挂载」
        let root = std::env::temp_dir().join(format!("lite-adblock-selftest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser/adblock")).unwrap();
        std::env::set_var("HOME", &root);
        let cfg = root.join("Library/Application Support/X1Browser");
        std::fs::write(cfg.join("adblock/rules-0.json"), RULES_JSON).unwrap();
        std::fs::write(cfg.join("adblock/meta.txt"), "2\n0\n1\n").unwrap();
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.adblock_enabled = true;
            p.save();
        }

        // 本地服务器
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本机端口");
        let port = listener.local_addr().unwrap().port();
        let ad_hits = Arc::new(AtomicUsize::new(0));
        let ad_hits_srv = ad_hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if let Ok(stream) = stream {
                    let hits = ad_hits_srv.clone();
                    std::thread::spawn(move || {
                        let _ = serve(stream, hits);
                    });
                }
            }
        });

        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        let mut all_ok = true;

        // 等规则编译完成（WKContentRuleList 编译是异步的）
        let ready = wait_until(&sh, 15.0, || adblock::status().0 > 0);
        all_ok &= expect(ready, "规则编译完成并挂载");

        // 新标签加载测试页（此时配置里应带着规则）
        sh.new_tab(&format!("http://127.0.0.1:{port}/page.html"));
        let loaded = wait_until(&sh, 8.0, || {
            sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading())
        });
        all_ok &= expect(loaded, "测试页加载完成");

        // 广告脚本必须被拦截：服务器一次都不该收到 /ad.js
        pump(0.5);
        let hits = ad_hits.load(Ordering::SeqCst);
        all_ok &= expect(hits == 0, &format!("广告脚本请求被拦截（服务器收到 {hits} 次）"));

        // 广告位必须被隐藏（用 JS 读计算样式）
        let mut hidden = false;
        {
            use std::sync::mpsc;
            let (tx, rx) = mpsc::channel::<String>();
            let tx = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
            if let Some(tab) = sh.current_tab() {
                let tx2 = tx.clone();
                let block = block2::RcBlock::new(move |value: *mut objc2::runtime::AnyObject, _err: *mut objc2_foundation::NSError| {
                    if !value.is_null() {
                        let s: &NSString = &*(value as *const NSString);
                        if let Some(tx) = tx2.lock().unwrap().take() {
                            let _ = tx.send(s.to_string());
                        }
                    }
                });
                tab.webview().unwrap().evaluateJavaScript_completionHandler(
                    &NSString::from_str("getComputedStyle(document.getElementById('ad')).display"),
                    Some(&block),
                );
            }
            // 不能阻塞等 recv（JS 回调要靠主线程 runloop 才能执行）
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if let Ok(v) = rx.try_recv() {
                    hidden = v == "none";
                    println!("  广告位 display = {v}");
                    break;
                }
                pump(0.05);
            }
        }
        all_ok &= expect(hidden, "广告位被隐藏（display:none）");

        println!();
        if all_ok {
            println!("✅ 广告过滤自检全部通过");
            std::process::exit(0);
        } else {
            println!("❌ 广告过滤自检有失败项");
            std::process::exit(1);
        }
    });
}
