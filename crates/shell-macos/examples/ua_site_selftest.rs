//! 兼容站点 UA 切换自检（不上屏）：
//!   cargo run -p shell-macos --example ua_site_selftest
//!
//! 预置：Chrome 标识 + 兼容站点 127.0.0.1。
//! 断言：127.0.0.1 用系统 UA；跨站导航到 127.0.0.2 后自动切回 Chrome；
//! 再导航回 127.0.0.1 又切回系统 UA。

#![allow(dead_code)]

#[path = "../src/adblock.rs"] mod adblock;
#[path = "../src/drawer.rs"] mod drawer;
#[path = "../src/bookmarks_panel.rs"] mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"] mod bookmark_bar;
#[path = "../src/cookies.rs"] mod cookies;
#[path = "../src/delegates.rs"] mod delegates;
#[path = "../src/download_panel.rs"] mod download_panel;
#[path = "../src/downloads.rs"] mod downloads;
#[path = "../src/history_panel.rs"] mod history_panel;
#[path = "../src/hover.rs"] mod hover;
#[path = "../src/settings.rs"] mod settings;
#[path = "../src/site_list_editor.rs"] mod site_list_editor;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"] mod shell;
#[path = "../src/stats.rs"] mod stats;
#[path = "../src/tabbar.rs"] mod tabbar;

use objc2::rc::Retained;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{NSApplicationActivationPolicy, NSStandardKeyBindingResponding};
use objc2_foundation::{NSRange, NSString};
use shell::Shell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>ua</title></head><body>ua</body></html>";

fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}
fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < timeout { sh.poll_current(); if f() { return true; } pump(0.05); }
    f()
}
fn eval(sh: &Rc<Shell>, js: &str) -> Option<String> {
    let (tx, rx) = mpsc::channel::<String>();
    let tx = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
    let tab = sh.current_tab()?; let w = tab.webview()?; let tx2 = tx.clone();
    let block = block2::RcBlock::new(move |value: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
        if !value.is_null() { let s: &NSString = unsafe { &*(value as *const NSString) }; if let Some(tx)=tx2.lock().unwrap().take(){let _=tx.send(s.to_string());} }
    });
    unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(js), Some(&block)); }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline { if let Ok(v)=rx.try_recv(){return Some(v);} pump(0.03); }
    None
}
fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    let mut r = BufReader::new(stream.try_clone()?); let mut l = String::new();
    if r.read_line(&mut l)? == 0 { return Ok(()); }
    loop { let mut h=String::new(); if r.read_line(&mut h)?==0 || h.trim_end().is_empty(){break;} }
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", PAGE.len());
    stream.write_all(head.as_bytes())?; stream.write_all(PAGE.as_bytes())?; Ok(())
}
fn ua_of(sh: &Rc<Shell>) -> String { eval(sh, "navigator.userAgent").unwrap_or_default() }
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let root = std::env::temp_dir().join(format!("lite-ua-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.cache_backend = "memory".into();
            p.ua_preset = "chrome".into();
            p.ua_system_sites = "127.0.0.1 atcoder.jp".into();
            p.adblock_enabled = false;
            p.history_enabled = false;
            p.persist_cookies = false;
            p.save();
        }
        let listener = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || { for s in listener.incoming() { if let Ok(s)=s { std::thread::spawn(move || { let _=serve(s); }); } } });

        let sh = Shell::build("about:blank");
        let mut ok = true;
        let a = format!("http://127.0.0.1:{port}/");
        let b = format!("http://127.0.0.2:{port}/");
        sh.new_tab(&a);
        let _ = wait_until(&sh, 8.0, || sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading()));
        let ua = ua_of(&sh);
        println!("127.0.0.1 UA = {ua}");
        ok &= expect(!ua.contains("Chrome/"), "兼容站点使用系统 UA");

        let _ = eval(&sh, &format!("location.href='{b}'"));
        let _ = wait_until(&sh, 8.0, || sh.current_tab().map(|t| t.url.borrow().contains("127.0.0.2")).unwrap_or(false));
        let _ = wait_until(&sh, 8.0, || sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading()));
        let ua = ua_of(&sh);
        println!("127.0.0.2 UA = {ua}");
        ok &= expect(ua.contains("Chrome/"), "普通站点恢复 Chrome UA");

        let _ = eval(&sh, &format!("location.href='{a}'"));
        let _ = wait_until(&sh, 8.0, || sh.current_tab().map(|t| t.url.borrow().contains("127.0.0.1")).unwrap_or(false));
        let _ = wait_until(&sh, 8.0, || sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading()));
        let ua = ua_of(&sh);
        println!("回到 127.0.0.1 UA = {ua}");
        ok &= expect(!ua.contains("Chrome/"), "回到兼容站点再次使用系统 UA");

        // 可选：真实访问 AtCoder，确认默认 Chrome + 兼容站点会自动切到系统 UA
        if std::env::var_os("LITE_LIVE_ATCODER").is_some() {
            sh.new_tab("https://atcoder.jp/login");
            let _ = wait_until(&sh, 20.0, || {
                sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading())
            });
            pump(2.0);
            let ua = ua_of(&sh);
            println!("AtCoder UA = {ua}");
            ok &= expect(!ua.contains("Chrome/"), "AtCoder 自动使用系统 UA");
        }

        // ---- 设置页的站点列表：保存成空格分隔的列表，重新打开能读回 ----
        {
            settings::refresh_values();
            let e = settings::debug_site_editor(0).expect("设置页里没有站点列表编辑框");
            ok &= expect(e.value() == ["127.0.0.1", "atcoder.jp"], "打开设置时读出偏好里的站点");
            e.set_value(&["atcoder.jp".to_string(), "github.com".to_string(), "*.example.com".to_string()]);
            settings::save_and_close();
            let saved = sh.prefs.borrow().ua_system_sites.clone();
            ok &= expect(saved == "atcoder.jp github.com *.example.com", "保存为空格分隔的列表");
            settings::refresh_values();
            let e = settings::debug_site_editor(0).expect("设置页里没有站点列表编辑框");
            ok &= expect(
                e.value() == ["atcoder.jp", "github.com", "*.example.com"],
                "重新打开设置能读回",
            );
        }
        // ---- 正在编辑时直接保存：尾段也必须经过统一录入规则 ----
        {
            settings::refresh_values();
            let e = settings::debug_site_editor(0).expect("兼容站点编辑框");
            e.set_value(&["existing.test".into(), "duplicate.test".into()]);
            assert!(sh.window.makeFirstResponder(Some(e.token_field())));
            let editor = e.token_field().currentEditor().expect("兼容站点进入编辑");
            let len = editor.string().length();
            let _: () = msg_send![&*editor, setSelectedRange: NSRange::new(len, 0)];
            editor.insertText(&NSString::from_str(
                "bad! DUPLICATE.test https://Tail.Example.org/path",
            ));
            ok &= expect(
                e.token_field().currentEditor().is_some(),
                "保存按钮动作发生前，兼容站点字段编辑器仍存在",
            );
            settings::save_and_close();
            let saved = sh.prefs.borrow().ua_system_sites.clone();
            ok &= expect(
                saved == "existing.test duplicate.test tail.example.org",
                "兼容站点直接保存：无分隔 URL 规范化，非法文本丢弃，大小写重复项去重",
            );

            settings::refresh_values();
            let e = settings::debug_site_editor(0).expect("兼容站点编辑框");
            e.set_value(&["existing.test".into()]);
            assert!(sh.window.makeFirstResponder(Some(e.token_field())));
            let editor = e.token_field().currentEditor().expect("兼容站点再次进入编辑");
            let len = editor.string().length();
            let _: () = msg_send![&*editor, setSelectedRange: NSRange::new(len, 0)];
            editor.insertText(&NSString::from_str("bad!"));
            settings::save_and_close();
            ok &= expect(
                sh.prefs.borrow().ua_system_sites == "existing.test",
                "兼容站点直接保存：未提交的非法尾段不会进入偏好",
            );
        }
        {
            settings::refresh_values();
            let e = settings::debug_site_editor(1).expect("清理白名单编辑框");
            e.set_value(&["existing.test".into(), "white.test".into()]);
            assert!(sh.window.makeFirstResponder(Some(e.token_field())));
            let editor = e.token_field().currentEditor().expect("清理白名单进入编辑");
            let len = editor.string().length();
            let _: () = msg_send![&*editor, setSelectedRange: NSRange::new(len, 0)];
            editor.insertText(&NSString::from_str(
                "bad! WHITE.test https://Last.Example.net/path",
            ));
            ok &= expect(
                e.token_field().currentEditor().is_some(),
                "保存按钮动作发生前，清理白名单字段编辑器仍存在",
            );
            settings::save_and_close();
            let saved = sh.prefs.borrow().clear_whitelist.clone();
            ok &= expect(
                saved == "existing.test white.test last.example.net",
                "清理白名单直接保存：尾段规范化、非法文本丢弃、重复项去重",
            );

            settings::refresh_values();
            let e = settings::debug_site_editor(1).expect("清理白名单编辑框");
            e.set_value(&["existing.test".into()]);
            assert!(sh.window.makeFirstResponder(Some(e.token_field())));
            let editor = e.token_field().currentEditor().expect("清理白名单再次进入编辑");
            let len = editor.string().length();
            let _: () = msg_send![&*editor, setSelectedRange: NSRange::new(len, 0)];
            editor.insertText(&NSString::from_str("bad!"));
            settings::save_and_close();
            ok &= expect(
                sh.prefs.borrow().clear_whitelist == "existing.test",
                "清理白名单直接保存：未提交的非法尾段不会进入偏好",
            );
        }
        if ok { println!("✅ 兼容站点 UA 切换自检通过"); std::process::exit(0); }
        println!("❌ 兼容站点 UA 切换自检失败"); std::process::exit(1);
    });
}
