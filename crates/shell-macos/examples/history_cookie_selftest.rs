//! 历史 + Cookie 自检——不上屏、不联网（只连 127.0.0.1）：
//!
//!   cargo run -p shell-macos --example history_cookie_selftest
//!
//! 覆盖：
//! 1. 页面加载完成 → 历史记录写入（didFinishNavigation）；
//! 2. history.db / cookies.enc 的原始字节里看不到网址、标题、Cookie 值；
//! 3. Cookie 变化 → 加密落盘；新数据存储能通过 import_blocking 恢复 Cookie；
//! 4. 清空历史后 count == 0。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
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
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::{NSDictionary, NSString};
use objc2_web_kit::WKWebsiteDataStore;
use shell::Shell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::time::{Duration, Instant};

const SECRET_URL: &str = "/secret-history-page";
const SECRET_TITLE: &str = "Secret History Title";
const SECRET_COOKIE: &str = "cookie-secret-value-123";

fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<AnyObject> =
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

fn any(o: &NSString) -> &AnyObject {
    unsafe { &*(o as *const NSString as *const AnyObject) }
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本机端口");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if let Ok(stream) = stream {
                std::thread::spawn(move || {
                    let _ = serve(stream);
                });
            }
        }
    });
    port
}

fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim_end().is_empty() {
            break;
        }
    }
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{SECRET_TITLE}</title></head><body>ok</body></html>"
    );
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    Ok(())
}

fn make_cookie() -> Option<Retained<objc2_foundation::NSHTTPCookie>> {
    use objc2_foundation::NSHTTPCookie;
    let keys = [
        unsafe { objc2_foundation::NSHTTPCookieName },
        unsafe { objc2_foundation::NSHTTPCookieValue },
        unsafe { objc2_foundation::NSHTTPCookieDomain },
        unsafe { objc2_foundation::NSHTTPCookiePath },
    ];
    let vals = [
        NSString::from_str("lite_test"),
        NSString::from_str(SECRET_COOKIE),
        NSString::from_str("127.0.0.1"),
        NSString::from_str("/"),
    ];
    let vals_any: Vec<&AnyObject> = vals.iter().map(|v| any(&*v)).collect();
    let dict: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals_any);
    unsafe { NSHTTPCookie::cookieWithProperties(&dict) }
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let root = std::env::temp_dir().join(format!("lite-hist-cookie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.history_enabled = true;
            p.persist_cookies = true;
            p.save();
        }

        let port = start_server();
        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        let mut all_ok = true;

        // 1) 导航完成 → 历史记录
        sh.new_tab(&format!("http://127.0.0.1:{port}{SECRET_URL}"));
        let recorded = wait_until(&sh, 10.0, || {
            let h = sh.history.borrow();
            h.as_ref()
                .map(|h| h.recent(10).iter().any(|e| e.url.contains(SECRET_URL)))
                .unwrap_or(false)
        });
        all_ok &= expect(recorded, "导航完成后写入历史");
        let titled = wait_until(&sh, 10.0, || {
            let h = sh.history.borrow();
            h.as_ref()
                .map(|h| {
                    h.recent(10)
                        .iter()
                        .any(|e| e.url.contains(SECRET_URL) && e.title == SECRET_TITLE)
                })
                .unwrap_or(false)
        });
        all_ok &= expect(titled, "历史里保存了页面标题（晚到的标题会补写）");

        // 2) 数据库文件无明文
        let db = lite_core::paths::config_dir().join("history.db");
        let db_bytes = std::fs::read(&db).unwrap_or_default();
        all_ok &= expect(
            !db_bytes
                .windows(SECRET_URL.len())
                .any(|w| w == SECRET_URL.as_bytes())
                && !db_bytes
                    .windows(SECRET_TITLE.len())
                    .any(|w| w == SECRET_TITLE.as_bytes()),
            "history.db 原始字节中没有明文网址/标题",
        );

        // 3) Cookie 落盘（加密）
        let cookie = make_cookie().expect("构造 cookie");
        sh.data_store
            .httpCookieStore()
            .setCookie_completionHandler(&cookie, None);
        pump(0.3);
        cookies::flush_blocking(&sh.data_store);
        let cookie_path = lite_core::paths::config_dir().join("cookies.enc");
        let cookie_bytes = std::fs::read(&cookie_path).unwrap_or_default();
        all_ok &= expect(!cookie_bytes.is_empty(), "cookies.enc 已写入");
        all_ok &= expect(
            cookie_bytes.starts_with(b"LITE1"),
            "cookies.enc 是加密格式（LITE1 密文）",
        );
        all_ok &= expect(
            !cookie_bytes
                .windows(SECRET_COOKIE.len())
                .any(|w| w == SECRET_COOKIE.as_bytes())
                && !cookie_bytes.windows(9).any(|w| w == b"lite_test")
                && !cookie_bytes.windows(9).any(|w| w == b"127.0.0.1"),
            "cookies.enc 中没有明文 Cookie 名/值/域名",
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cookie_path)
                .map(|m| m.permissions().mode())
                .unwrap_or(0);
            all_ok &= expect(mode & 0o777 == 0o600, "cookies.enc 权限为 0600");
        }

        // 4) 导入到全新的内存数据存储
        let fresh = WKWebsiteDataStore::nonPersistentDataStore(mtm);
        cookies::import_blocking(&fresh);
        let imported;
        {
            use std::cell::Cell;
            let done = Rc::new(Cell::new(false));
            let found = Rc::new(Cell::new(false));
            let d = done.clone();
            let f = found.clone();
            let block = block2::RcBlock::new(
                move |list: std::ptr::NonNull<objc2_foundation::NSArray<objc2_foundation::NSHTTPCookie>>| {
                    let list = list.as_ref();
                    for c in list.iter() {
                        if c.value().to_string() == SECRET_COOKIE {
                            f.set(true);
                        }
                    }
                    d.set(true);
                },
            );
            fresh.httpCookieStore().getAllCookies(&block);
            let deadline = Instant::now() + Duration::from_secs(2);
            while !done.get() && Instant::now() < deadline {
                pump(0.02);
            }
            imported = found.get();
        }
        all_ok &= expect(imported, "新数据存储能恢复 Cookie（登录态可持久化）");

        // 5) 清空历史
        {
            let hist = sh.history.borrow();
            if let Some(h) = hist.as_ref() {
                h.clear();
                all_ok &= expect(h.count() == 0, "清空历史后 count == 0");
            }
        }

        println!();
        if all_ok {
            println!("✅ 历史与 Cookie 自检全部通过");
            std::process::exit(0);
        } else {
            println!("❌ 历史与 Cookie 自检有失败项");
            std::process::exit(1);
        }
    });
}
