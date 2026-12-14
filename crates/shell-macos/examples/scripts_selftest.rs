//! 用户脚本自检（不上屏）：
//!   cargo run -p shell-macos --example scripts_selftest
//! 验证：按域名匹配注入（文档前/文档后）、iframe 也注入、不匹配/停用不注入、
//! 导航重注入、停用后刷新注入、脚本面板（列表/选中/保存/模板/删除）、
//! 明文 .js 文件与外部编辑重读。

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

/// 本地页面：主页带同源 iframe（验证子框架注入）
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
                let child = req.starts_with("GET /child");
                let body = if child {
                    "<!doctype html><title>child</title><p>child"
                } else {
                    "<!doctype html><title>Script Test</title><iframe src=\"/child\"></iframe><p>main"
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = st.write_all(head.as_bytes());
                let _ = st.write_all(body.as_bytes());
            }
        }
    });
    port
}

/// 在指定标签执行 JS 取整数（泵 runloop 等异步回调）
fn js_number(sh: &Rc<Shell>, idx: usize, expr: &str) -> i64 {
    let w = sh.tabs.borrow()[idx].webview().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let block = block2::RcBlock::new(move |val: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
        let n = unsafe { val.as_ref() }.and_then(|o| o.downcast_ref::<objc2_foundation::NSNumber>());
        let _ = tx.send(n.map(|n| n.integerValue() as i64).unwrap_or(-1));
    });
    unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(expr), Some(&block)); }
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(v) = rx.try_recv() { return v; }
        pump(0.02);
    }
    -999
}

fn load_and_wait(sh: &Rc<Shell>, url: &str) {
    sh.new_tab(url);
    let idx = sh.tabs.borrow().len() - 1;
    for _ in 0..200 {
        sh.poll_current();
        let done = sh.tabs.borrow()[idx].webview().map(|w| unsafe { !w.isLoading() }).unwrap_or(false);
        if done { break; }
        pump(0.03);
    }
    for _ in 0..10 { sh.poll_current(); pump(0.03); }
}

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
    let mtm = MainThreadMarker::new().unwrap();
    objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let root = std::env::temp_dir().join(format!("lite-scripts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
    std::env::set_var("HOME", &root);
    { let mut p = lite_core::prefs::Prefs::default(); p.cache_backend = "memory".into(); p.adblock_enabled = false; p.history_enabled = false; p.persist_cookies = false; p.save(); }
    let sh = Shell::build("about:blank");
    let mut ok = true;
    let port = serve();
    let store = shell::scripts_store();

    // 脚本：文档后 / 文档前 / 不匹配 / 停用
    let id_end = store.add("末尾", lite_core::whitelist::parse("127.0.0.1"), "window.__lb_end = (window.__lb_end||0)+1;", lite_core::scripts::RunAt::End);
    let id_start = store.add("开头", lite_core::whitelist::parse("127.0.0.1"), "window.__lb_start = 1;", lite_core::scripts::RunAt::Start);
    let _id_other = store.add("别的站", lite_core::whitelist::parse("other.example"), "window.__lb_other = 1;", lite_core::scripts::RunAt::End);
    let id_off = store.add("停用", lite_core::whitelist::parse("127.0.0.1"), "window.__lb_off = 1;", lite_core::scripts::RunAt::End);
    store.set_enabled(id_off, false);

    // 明文文件落盘
    let dir = lite_core::scripts::scripts_dir();
    let f = dir.join(format!("{id_end}.js"));
    ok &= expect(f.exists(), "脚本明文 .js 文件存在");
    let raw = std::fs::read_to_string(&f).unwrap();
    ok &= expect(raw.contains("// @name 末尾") && raw.contains("window.__lb_end"), "文件含元数据头与代码");

    // 匹配注入：文档前/后都执行，iframe 也注入，不匹配/停用不执行
    let url = format!("http://127.0.0.1:{port}/page");
    load_and_wait(&sh, &url);
    let idx = sh.tabs.borrow().len() - 1;
    ok &= expect(js_number(&sh, idx, "window.__lb_end||0") == 1, "文档后脚本执行");
    ok &= expect(js_number(&sh, idx, "window.__lb_start||0") == 1, "文档前脚本执行");
    ok &= expect(js_number(&sh, idx, "typeof window.__lb_other==='undefined'?1:0") == 1, "不匹配域名不注入");
    ok &= expect(js_number(&sh, idx, "typeof window.__lb_off==='undefined'?1:0") == 1, "停用脚本不注入");
    ok &= expect(js_number(&sh, idx, "(window.frames[0] && window.frames[0].__lb_end)||0") == 1, "iframe 子框架也注入");

    // 再导航：重新注入（新文档重新计数）
    load_and_wait(&sh, &format!("http://127.0.0.1:{port}/page2"));
    let idx2 = sh.tabs.borrow().len() - 1;
    ok &= expect(js_number(&sh, idx2, "window.__lb_end||0") == 1, "再次导航重新注入");

    // 停用 + 刷新注入 + 重新加载 → 不执行
    store.set_enabled(id_end, false);
    shell::refresh_all_user_scripts();
    load_and_wait(&sh, &format!("http://127.0.0.1:{port}/page3"));
    let idx3 = sh.tabs.borrow().len() - 1;
    ok &= expect(js_number(&sh, idx3, "typeof window.__lb_end==='undefined'?1:0") == 1, "停用后刷新注入不再执行");
    store.set_enabled(id_end, true);
    shell::refresh_all_user_scripts();

    // ---- 面板 ----
    sh.show_drawer(drawer::Drawer::Scripts);
    pump(0.05);
    let win = sh.id;
    ok &= expect(scripts_panel::debug_row_count(win) == store.all().len(), "面板列表行数=脚本数");
    scripts_panel::debug_select(win, id_start);
    ok &= expect(scripts_panel::debug_selected(win) == Some(id_start), "选中脚本");

    // 编辑保存（改名 + 改规则）
    scripts_panel::debug_fill(win, "改名了", "127.0.0.1, *.foo.cn", "window.__lb_start = 2;", true);
    scripts_panel::debug_save(win);
    let got = store.get(id_start).unwrap();
    ok &= expect(got.name == "改名了" && got.code.contains("= 2") && got.matches.len() == 2, "保存写回存储");
    ok &= expect(scripts_panel::debug_row_count(win) == store.all().len(), "保存后列表刷新");

    // 新建保存（先点「新建」清选中，否则保存=更新选中项）
    scripts_panel::debug_new(win);
    scripts_panel::debug_fill(win, "新的", "bar.cn", "1;", false);
    scripts_panel::debug_save(win);
    ok &= expect(store.all().len() == 5, "新建脚本入库");

    // 模板插入：代码进编辑器，保存后应含 visibilityState 覆写（文档前）
    scripts_panel::debug_fill(win, "保活", "127.0.0.1", "", true);
    scripts_panel::debug_template(win, 0);
    scripts_panel::debug_save(win);
    let newest = store.all().last().unwrap().clone();
    ok &= expect(newest.code.contains("visibilityState") && newest.run_at == lite_core::scripts::RunAt::Start, "模板插入并保存（文档前）");

    // 删除
    scripts_panel::debug_remove(win, newest.id);
    ok &= expect(store.get(newest.id).is_none() && !dir.join(format!("{}.js", newest.id)).exists(), "删除脚本与文件");

    // 外部编辑重读
    std::fs::write(dir.join("999.js"), "// ==UserScript==\n// @name 外部\n// @match *.ext.cn\n// ==/UserScript==\nvar ext = 1;\n").unwrap();
    scripts_panel::refresh_for(win);
    ok &= expect(store.get(999).is_some_and(|s| s.name == "外部"), "外部新增文件重读可见");
    ok &= expect(scripts_panel::debug_row_count(win) == store.all().len(), "重读后列表同步");

    println!("{}", if ok { "scripts_selftest: ✅ 用户脚本自检全部通过" } else { "scripts_selftest: ❌ 有失败项" });
    std::process::exit(if ok { 0 } else { 1 });
})}