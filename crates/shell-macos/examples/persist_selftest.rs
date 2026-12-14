//! 持久化三档策略自检（不上屏）：
//!   cargo run -p shell-macos --example persist_selftest
//! 验证：内存模式下 localStorage 快照跨「重启」（同进程新建 Shell）恢复；
//! 常规域跟两个开关；白名单一律持久化（开关关也存）；黑名单一律不落盘（白名单也压不过）；
//! 清理保留白名单快照、清其余；Cookie 导出按同一策略过滤。
//! 磁盘模式的 enforce_disk_policy 会碰 WebKit 默认存储，不在自检里跑（真机验证）。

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
#[path = "../src/favicon.rs"] mod favicon;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"] mod shell;
#[path = "../src/stats.rs"] mod stats;
#[path = "../src/tabbar.rs"] mod tabbar;

use objc2::rc::Retained;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::NSString;
use shell::Shell;
use std::rc::Rc;
use std::time::Instant;

fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn pump(seconds: f64) { unsafe {
    let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
    let mode = NSString::from_str("kCFRunLoopDefaultMode");
    let until: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
    let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*mode, beforeDate: &*until];
}}

/// /set 写 localStorage+cookie；/read 只读不写（验证恢复全靠注入）
fn serve() -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for st in l.incoming() {
            if let Ok(mut st) = st {
                let mut buf = [0u8; 4096];
                let n = st.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if req.starts_with("GET /set") {
                    "<!doctype html><title>set</title><script>localStorage.setItem('token','T1');localStorage.setItem('code','C1');document.cookie='sid=S1; path=/';</script>ok"
                } else {
                    "<!doctype html><title>read</title>ok"
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = st.write_all(head.as_bytes());
                let _ = st.write_all(body.as_bytes());
            }
        }
    });
    port
}

fn js_str(sh: &Rc<Shell>, idx: usize, expr: &str) -> String {
    let w = sh.tabs.borrow()[idx].webview().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let block = block2::RcBlock::new(move |val: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
        let s = unsafe { val.as_ref() }
            .and_then(|o| o.downcast_ref::<NSString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let _ = tx.send(s);
    });
    unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(expr), Some(&block)); }
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(v) = rx.try_recv() { return v; }
        pump(0.02);
    }
    String::new()
}

fn load(sh: &Rc<Shell>, url: &str) -> usize {
    sh.new_tab(url);
    let idx = sh.tabs.borrow().len() - 1;
    for _ in 0..200 {
        sh.poll_current();
        let done = sh.tabs.borrow()[idx].webview().map(|w| unsafe { !w.isLoading() }).unwrap_or(false);
        if done { break; }
        pump(0.03);
    }
    pump(0.2);
    idx
}

/// 自检不装 delegate，litePoll 定时器不跑：手动凑满 10 拍触发一次 dump
fn dump_tick() {
    let before = localstore::debug_count();
    for _ in 0..10 {
        shell::poll_localstorage_snapshots();
        pump(0.03);
    }
    // 第 10 拍触发 dump；等回调落盘（离屏 WebKit 的 JS 回调时机有抖动），有界 2.5s
    let deadline = Instant::now() + std::time::Duration::from_millis(2500);
    while localstore::debug_count() == before && Instant::now() < deadline {
        pump(0.1);
    }
    pump(0.2);
}

/// 模拟新进程的空内存存储：清掉所有已开标签的活 localStorage
///（同进程多 Shell 共享 nonPersistent store，不清的话「重启」负例会被旧数据干扰）
fn wipe_live() {
    for sh in shell::all_shells() {
        let tabs: Vec<Rc<shell::Tab>> = sh.tabs.borrow().iter().cloned().collect();
        for t in tabs {
            if let Some(w) = t.webview() {
                unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(localstore::CLEAR_EXPR), None); }
            }
        }
    }
    pump(0.4);
}

/// 改所有窗口的 prefs 并落盘（新建 Shell 从文件读，模拟重启后的配置）
fn set_prefs(f: impl Fn(&mut lite_core::prefs::Prefs)) {
    for sh in shell::all_shells() {
        let mut p = sh.prefs.borrow_mut();
        f(&mut p);
        p.save();
    }
}

fn cookies_file_has_domain(domain: &str) -> bool {
    let p = lite_core::paths::config_dir().join("cookies.enc");
    let Ok(bytes) = std::fs::read(p) else { return false };
    let Ok(key) = lite_core::secure::load_or_create_key() else { return false };
    let Some(plain) = key.decrypt(&bytes) else { return false };
    String::from_utf8_lossy(&plain).contains(domain)
}

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
    let mtm = MainThreadMarker::new().unwrap();
    objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let root = std::env::temp_dir().join(format!("lite-persist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
    std::env::set_var("HOME", &root);
    { let mut p = lite_core::prefs::Prefs::default(); p.cache_backend = "memory".into(); p.adblock_enabled = false; p.history_enabled = false; p.persist_cookies = true; p.persist_localstorage = true; p.save(); }
    let sh = Shell::build("about:blank");
    let mut ok = true;
    let port = serve();
    let base = format!("http://127.0.0.1:{port}");
    let origin = format!("http://127.0.0.1:{port}");

    // A. 默认开关开：快照落盘 + 跨重启恢复 + Cookie 落盘
    load(&sh, &format!("{base}/set"));
    dump_tick();
    ok &= expect(localstore::debug_snapshot(&origin).is_some_and(|s| s.contains("T1")), "常规域 localStorage 快照落盘（加密文件）");
    cookies::flush_blocking(&sh.data_store);
    ok &= expect(cookies_file_has_domain("127.0.0.1"), "常规域 Cookie 加密落盘");
    wipe_live();
    let sh2 = Shell::build("about:blank");
    let i2 = load(&sh2, &format!("{base}/read"));
    ok &= expect(js_str(&sh2, i2, "localStorage.getItem('token')||''") == "T1", "重启后 localStorage 自动恢复");
    ok &= expect(js_str(&sh2, i2, "document.cookie.includes('sid')?'1':'0'") == "1", "重启后 Cookie 恢复（登录态）");

    // B. 开关关：不存不恢复（常规域）
    set_prefs(|p| { p.persist_localstorage = false; p.persist_cookies = false; });
    localstore::clear_except(&[]); // 模拟设置保存：关开关删常规域快照
    cookies::clear_persisted();
    let sh3 = Shell::build("about:blank");
    load(&sh3, &format!("{base}/set"));
    dump_tick();
    ok &= expect(localstore::debug_snapshot(&origin).is_none(), "开关关：常规域不存快照");
    cookies::flush_blocking(&sh3.data_store);
    ok &= expect(!cookies_file_has_domain("127.0.0.1"), "开关关：常规域 Cookie 不落盘");
    wipe_live();
    let sh4 = Shell::build("about:blank");
    let i4 = load(&sh4, &format!("{base}/read"));
    ok &= expect(js_str(&sh4, i4, "localStorage.getItem('token')||''").is_empty(), "开关关：重启后不恢复");

    // C. 白名单：开关关也一律持久化
    set_prefs(|p| { p.clear_whitelist = "127.0.0.1".into(); });
    let sh5 = Shell::build("about:blank");
    load(&sh5, &format!("{base}/set"));
    dump_tick();
    ok &= expect(localstore::debug_snapshot(&origin).is_some_and(|s| s.contains("T1")), "白名单：开关关仍存快照");
    cookies::flush_blocking(&sh5.data_store);
    ok &= expect(cookies_file_has_domain("127.0.0.1"), "白名单：开关关仍存 Cookie");
    wipe_live();
    let sh6 = Shell::build("about:blank");
    let i6 = load(&sh6, &format!("{base}/read"));
    ok &= expect(js_str(&sh6, i6, "localStorage.getItem('token')||''") == "T1", "白名单：重启后恢复");

    // D. 黑名单压过白名单：一律不落盘
    set_prefs(|p| { p.blacklist = "127.0.0.1".into(); });
    localstore::remove_matching(&lite_core::whitelist::parse("127.0.0.1"));
    let sh7 = Shell::build("about:blank");
    load(&sh7, &format!("{base}/set"));
    dump_tick();
    ok &= expect(localstore::debug_snapshot(&origin).is_none(), "黑名单：即使也在白名单也不存快照");
    cookies::flush_blocking(&sh7.data_store);
    ok &= expect(!cookies_file_has_domain("127.0.0.1"), "黑名单：Cookie 不落盘");
    wipe_live();
    let sh8 = Shell::build("about:blank");
    let i8 = load(&sh8, &format!("{base}/read"));
    ok &= expect(js_str(&sh8, i8, "localStorage.getItem('token')||''").is_empty(), "黑名单：重启后不恢复");

    // E. 清理：白名单快照保留，其余删除；已开标签活 localStorage 即时清（白名单跳过）
    set_prefs(|p| { p.blacklist = String::new(); p.persist_localstorage = true; });
    localstore::save_snapshot("http://other.example", "{\"x\":\"1\"}");
    let sh9 = Shell::build("about:blank");
    let i9 = load(&sh9, &format!("{base}/set"));
    dump_tick();
    sh9.clear_site_data(false);
    pump(0.3);
    ok &= expect(localstore::debug_snapshot(&origin).is_some(), "清理：白名单快照保留");
    ok &= expect(localstore::debug_snapshot("http://other.example").is_none(), "清理：非白名单快照删除");
    ok &= expect(js_str(&sh9, i9, "localStorage.getItem('token')||''") == "T1", "清理：白名单域活 localStorage 不被清");

    println!("{}", if ok { "persist_selftest: ✅ 持久化三档策略自检全部通过" } else { "persist_selftest: ❌ 有失败项" });
    std::process::exit(if ok { 0 } else { 1 });
})}