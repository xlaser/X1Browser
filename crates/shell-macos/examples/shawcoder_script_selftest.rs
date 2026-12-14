//! shawcoder 学习平台脚本验证（不上屏）：
//!   cargo run -p shell-macos --example shawcoder_script_selftest
//! 用真实页面结构的复刻页（外层 #btnexit + 同源 iframe 播放器 + .question 弹窗题
//! + localStorage courseQuestion + layer 提示）验证「shawcoder 挂机完成」脚本：
//! 自动答对 → 自动关提示 → 续播 → 播完点外层 ✖，且不重复点击。
//!
//! 离屏窗口里 WebKit 会挂起 DOM timer（探针证实 setInterval 不走），
//! 所以装一个测试 shim 捕获 setInterval/setTimeout 回调，手动逐拍驱动——
//! 验证的是脚本真实代码，只是时钟由测试代劳。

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

/// 与用户脚本文件夹里 1.js 相同的代码（去掉元数据头）
const SCRIPT: &str = r#"
let lbClosing = false;
setInterval(() => {
  const q = document.querySelector('.question');
  if (q) {
    try {
      const list = JSON.parse(localStorage.getItem('courseQuestion') || '[]');
      const p = q.querySelector('p');
      const title = p ? p.textContent.trim() : '';
      const item = list.find(x => x.ifan != 1 && x.qtitle && title.includes(x.qtitle.trim()))
                || list.find(x => x.ifan != 1);
      if (item && item.qan) {
        const radio = q.querySelector('input[name="subject"][value="' + item.qan + '"]');
        if (radio && !radio.checked) radio.click();
        const btn = q.querySelector('button.btn');
        if (btn) btn.click();
      }
    } catch (e) {}
    return;
  }
  const ok = document.querySelector('.layui-layer-btn0');
  if (ok) { ok.click(); return; }
  const v = document.querySelector('video');
  if (!v) return;
  if (v.paused && !v.ended && v.readyState >= 2) { v.muted = true; v.play().catch(() => {}); }
  if (!lbClosing && (v.ended || (v.duration > 0 && v.currentTime >= v.duration - 0.5))) {
    lbClosing = true;
    setTimeout(() => {
      const doc = window.parent !== window ? window.parent.document : document;
      const btn = doc.getElementById('btnexit');
      if (btn) btn.click();
    }, 3000);
  }
}, 1000);
"#;

/// 测试 shim（文档前注入）：捕获定时器回调供手动驱动
const SHIM: &str = r#"
window.__cbs = []; window.__tos = [];
const __si = window.setInterval, __st = window.setTimeout;
window.setInterval = function(fn, ms) { window.__cbs.push(fn); return __si(fn, ms); };
window.setTimeout = function(fn, ms) { window.__tos.push(fn); return __st(fn, ms); };
"#;

fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn pump(seconds: f64) { unsafe {
    let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
    let mode = NSString::from_str("kCFRunLoopDefaultMode");
    let until: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
    let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*mode, beforeDate: &*until];
}}

/// 复刻页：外层 playdo + iframe 播放器（video 属性用桩模拟，无需真实媒体）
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
                let body = if req.starts_with("GET /player") {
                    r#"<!doctype html><title>player</title>
<script>
localStorage.setItem('courseQuestion', JSON.stringify([{qtitle:'测试题干', qan:'B', ifan:0, qtime:5}]));
</script>
<video id="my-video"></video>
<div class="question"><p>测试题干</p>
<p><label><input name="subject" type="radio" value="A">甲</label>
<label><input name="subject" type="radio" value="B">乙</label></p>
<button class="btn" onclick="window.__submitted=(document.querySelector('input[name=subject]:checked')||{}).value; this.parentNode.remove();">提交</button></div>
<div class="layui-layer-btn0" onclick="window.__okClicked=1; this.remove();">确定</div>
<script>
const v = document.getElementById('my-video');
Object.defineProperty(v,'paused',{get:()=>!window.__playing});
Object.defineProperty(v,'ended',{get:()=>!!window.__ended});
Object.defineProperty(v,'duration',{get:()=>10});
Object.defineProperty(v,'currentTime',{get:()=>window.__t||0});
Object.defineProperty(v,'readyState',{get:()=>3});
v.play = () => { window.__playing = true; return Promise.resolve(); };
</script>"#
                } else {
                    r#"<!doctype html><title>playdo</title>
<button id="btnexit" onclick="window.__closed=(window.__closed||0)+1;">✖</button>
<iframe id="course_frame" src="/player"></iframe>"#
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = st.write_all(head.as_bytes());
                let _ = st.write_all(body.as_bytes());
            }
        }
    });
    port
}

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

/// 手动驱动 iframe 里脚本的一拍（setInterval 回调）
fn tick(sh: &Rc<Shell>, idx: usize) {
    js_number(sh, idx, "(window.frames[0].__cbs.forEach(f=>{try{f()}catch(e){}}), 1)");
}
/// 手动触发 iframe 里到期的 setTimeout 回调
fn fire_timeouts(sh: &Rc<Shell>, idx: usize) {
    js_number(sh, idx, "(window.frames[0].__tos.splice(0).forEach(f=>{try{f()}catch(e){}}), 1)");
}

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
    let mtm = MainThreadMarker::new().unwrap();
    objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let root = std::env::temp_dir().join(format!("lite-shawcoder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
    std::env::set_var("HOME", &root);
    { let mut p = lite_core::prefs::Prefs::default(); p.cache_backend = "memory".into(); p.adblock_enabled = false; p.history_enabled = false; p.persist_cookies = false; p.save(); }
    let sh = Shell::build("about:blank");
    let mut ok = true;
    let port = serve();
    let store = shell::scripts_store();
    store.add("测试shim", lite_core::whitelist::parse("127.0.0.1"), SHIM, lite_core::scripts::RunAt::Start);
    store.add("shawcoder 挂机完成", lite_core::whitelist::parse("127.0.0.1"), SCRIPT, lite_core::scripts::RunAt::End);

    sh.new_tab(&format!("http://127.0.0.1:{port}/playdo"));
    let idx = sh.tabs.borrow().len() - 1;
    for _ in 0..200 {
        sh.poll_current();
        let done = sh.tabs.borrow()[idx].webview().map(|w| !w.isLoading()).unwrap_or(false);
        if done { break; }
        pump(0.03);
    }
    pump(0.5); // 等 iframe 加载
    ok &= expect(js_number(&sh, idx, "window.frames[0].document.querySelector('.question')?1:0") == 1, "复刻页就绪（iframe 题目在）");
    ok &= expect(js_number(&sh, idx, "window.frames[0].__cbs.length>0?1:0") == 1, "脚本已注入并注册定时器");

    // 第 1 拍：答对弹窗题
    tick(&sh, idx);
    ok &= expect(js_number(&sh, idx, "window.frames[0].__submitted==='B'?1:0") == 1, "弹窗题自动选正确答案 B 并提交");
    ok &= expect(js_number(&sh, idx, "window.frames[0].document.querySelector('.question')?1:0") == 0, "答完后题目移除");
    // 第 2 拍：关 layer 提示
    tick(&sh, idx);
    ok &= expect(js_number(&sh, idx, "window.frames[0].__okClicked||0") == 1, "layer 提示自动点确定");
    // 第 3 拍：续播
    tick(&sh, idx);
    ok &= expect(js_number(&sh, idx, "window.frames[0].__playing?1:0") == 1, "视频自动续播");

    // 模拟播完 → 脚本登记 3s 延时 → 手动触发 → 点外层 ✖
    js_number(&sh, idx, "(window.frames[0].__ended=true, 1)");
    tick(&sh, idx);
    fire_timeouts(&sh, idx);
    ok &= expect(js_number(&sh, idx, "window.__closed||0") == 1, "播完自动点外层右上角 ✖");
    // 再拍再触发：lbClosing 守卫保证只点一次
    tick(&sh, idx);
    fire_timeouts(&sh, idx);
    ok &= expect(js_number(&sh, idx, "window.__closed||0") == 1, "只点一次不重复上报");

    println!("{}", if ok { "shawcoder_script_selftest: ✅ 站点脚本验证全部通过" } else { "shawcoder_script_selftest: ❌ 有失败项" });
    std::process::exit(if ok { 0 } else { 1 });
})}