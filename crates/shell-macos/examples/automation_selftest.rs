//! 页内自动化引擎自检（不上屏，时钟 shim 确定性驱动）：
//!   cargo run -p shell-macos --example automation_selftest
//! 主流程：shawcoder 清单在复刻页跑通「答题→关提示→续播→播完点✖一次」；
//! 故障注入：定位缺失/遮挡/等待超时/跨域 frame/钩子异常/清单非法；
//! 通用：fallback 命中序号、多清单共存、急停（在飞自停+新导航无引擎）、恢复、
//! SPA 路由重置、非匹配/停用清单不注入。trace 归因逐项断言。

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

/// 时钟 shim（文档前、主框架）：引擎节奏由测试逐拍推进
const SHIM: &str = r#"
window.__now = 0; window.__cbs = []; window.__tos = [];
window.__lbClockShim = {
  now: function(){ return window.__now; },
  setTimeout: function(fn, ms){ window.__tos.push({fn:fn, at:window.__now+ms}); return window.__tos.length; },
  setInterval: function(fn, ms){ window.__cbs.push({fn:fn, ms:ms}); return window.__cbs.length; },
  clear: function(id){}
};
"#;

/// 主流程清单（复刻页等价 shawcoder；close 主候选故意写错以验证 fallback 命中序号）
const MANIFEST_MAIN: &str = r##"
return {
  params: { tickMs: 1000, waitTimeoutMs: 8000, minActIntervalMs: 0 },
  locators: {
    video:    { css: "#my-video", frame: ["#course_frame"] },
    close:    { css: "#btnexit-missing", frame: "top",
                fallback: [{ css: "#btnexit", frame: "top" }] },
    question: { css: ".question", frame: ["#course_frame"] },
    qtitle:   { css: ".question p", frame: ["#course_frame"] },
    submit:   { css: ".question button.btn", frame: ["#course_frame"] },
    layerOk:  { css: ".layui-layer-btn0", frame: ["#course_frame"],
                fallback: [{ css: ".layui-layer-btn0", frame: "top" }] },
  },
  hooks: {
    answerFor(title) {
      const list = JSON.parse(localStorage.getItem("courseQuestion") || "[]");
      const it = list.find(x => x.ifan != 1 && x.qtitle && title.includes(x.qtitle.trim()))
              || list.find(x => x.ifan != 1);
      return it ? it.qan : null;
    },
  },
  steps: [
    { do: "loop", body: [
      { do: "branch", if: { present: "question" }, then: [
        { do: "hook", call: "answerFor", args: [{ snapshotText: "qtitle" }], into: "ans" },
        { do: "act", target: { css: "input[name=subject][value=\"{ans}\"]", frame: ["#course_frame"] }, action: "check" },
        { do: "act", target: "submit", action: "click" },
      ]},
      { do: "branch", if: { present: "layerOk" }, then: [
        { do: "act", target: "layerOk", action: "click" },
      ]},
      { do: "act", target: "video", action: "playIfPaused", retry: 0 },
      { do: "branch", if: { videoEnded: "video" }, then: [
        { do: "wait", ms: 3000 },
        { do: "act", target: "close", action: "click", once: "course-close" },
      ]},
    ]},
  ],
};
"##;

/// 故障注入清单（127.0.0.2）：五种故障 + 最后一个正常动作用来证明引擎没被拍死
const MANIFEST_FAIL: &str = r##"
return {
  params: { tickMs: 1000, waitTimeoutMs: 800, minActIntervalMs: 0 },
  locators: {
    missing: { css: "#nope" },
    hidden:  { css: "#hiddenbtn" },
    ghost:   { css: "#ghost" },
    cross:   { css: "#x", frame: ["#xframe"] },
    ok:      { css: "#okbtn" },
  },
  hooks: { bad() { throw new Error("boom"); } },
  steps: [
    { do: "act", target: "missing", action: "click", retry: 1 },
    { do: "act", target: "hidden", action: "click" },
    { do: "wait", present: "ghost", retry: 0 },
    { do: "act", target: "cross", action: "click" },
    { do: "hook", call: "bad", retry: 0 },
    { do: "act", target: "ok", action: "click", once: "ok-once" },
  ],
};
"##;

const MANIFEST_INVALID: &str = "return 42;";
const MANIFEST_NOMATCH: &str = "return { locators: {}, steps: [ { do: 'act', target: {css:'#okbtn'}, action: 'click' } ] };";
const MANIFEST_DISABLED: &str = "return { locators: {}, steps: [] };";

fn add_manifest(id: u64, name: &str, matches: &str, enabled: bool, body: &str) {
    let text = format!(
        "// ==Automation==\n// @name {name}\n// @enabled {}\n// @version 1\n{}\n// ==/Automation==\n{body}",
        enabled,
        lite_core::whitelist::parse(matches).iter().map(|r| format!("// @match {r}\n")).collect::<String>()
    );
    std::fs::write(lite_core::automation::automation_dir().join(format!("{id}.js")), text).unwrap();
    automation_bridge::store().load();
}

fn serve(host: &str, main: bool, cross_port: u16) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind((host, 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for st in l.incoming() {
            if let Ok(mut st) = st {
                let mut buf = [0u8; 4096];
                let n = st.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if main {
                    if req.starts_with("GET /player") {
                        r#"<!doctype html><title>player</title>
<script>localStorage.setItem('courseQuestion', JSON.stringify([{qtitle:'测试题干', qan:'B', ifan:0, qtime:5}]));</script>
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
</script>"#.to_string()
                    } else {
                        r#"<!doctype html><title>playdo</title>
<button id="btnexit" onclick="window.__closed=(window.__closed||0)+1;">✖</button>
<iframe id="course_frame" src="/player"></iframe>"#.to_string()
                    }
                } else {
                    format!(r#"<!doctype html><title>fail</title>
<button id="okbtn" onclick="window.__ok=(window.__ok||0)+1">ok</button>
<button id="hiddenbtn" style="display:none">h</button>
<iframe id="xframe" src="http://127.0.0.1:{}/child"></iframe>"#, cross_port)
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

fn js_str(sh: &Rc<Shell>, idx: usize, expr: &str) -> String {
    let w = sh.tabs.borrow()[idx].webview().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let block = block2::RcBlock::new(move |val: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
        let s = unsafe { val.as_ref() }.and_then(|o| o.downcast_ref::<NSString>()).map(|s| s.to_string()).unwrap_or_default();
        let _ = tx.send(s);
    });
    unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(expr), Some(&block)); }
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while Instant::now() < deadline { if let Ok(v) = rx.try_recv() { return v; } pump(0.02); }
    String::new()
}

/// 推进引擎一拍（时钟前进 1000ms 并手动触发所有 interval 回调）
fn tick(sh: &Rc<Shell>, idx: usize) {
    js_number(sh, idx, "(window.__now += 1000, window.__cbs.slice().forEach(c=>{try{c.fn();}catch(e){}}), 1)");
}
fn tick_n(sh: &Rc<Shell>, idx: usize, n: usize) {
    for _ in 0..n { tick(sh, idx); pump(0.03); }
}

fn trace_has(origin: &str, error: &str) -> bool {
    automation_bridge::debug_trace(origin).iter().any(|e| e.error == error)
}
fn trace_action(origin: &str, action: &str) -> Vec<lite_core::automation::TraceEntry> {
    automation_bridge::debug_trace(origin).into_iter().filter(|e| e.action == action).collect()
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
    pump(0.5);
    idx
}

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
    let mtm = MainThreadMarker::new().unwrap();
    objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let root = std::env::temp_dir().join(format!("lite-automation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
    std::env::set_var("HOME", &root);
    { let mut p = lite_core::prefs::Prefs::default(); p.cache_backend = "memory".into(); p.adblock_enabled = false; p.history_enabled = false; p.persist_cookies = false; p.persist_localstorage = false; p.save(); }
    let sh = Shell::build("about:blank");
    let mut ok = true;

    // 时钟 shim 走用户脚本（文档前、主框架），清单走 automation 存储
    shell::scripts_store().add("clock-shim", lite_core::whitelist::parse("127.0.0.1, localhost"), SHIM, lite_core::scripts::RunAt::Start);
    add_manifest(1, "main", "127.0.0.1", true, MANIFEST_MAIN);
    add_manifest(2, "fail", "localhost", true, MANIFEST_FAIL);
    add_manifest(3, "invalid", "localhost", true, MANIFEST_INVALID);
    add_manifest(4, "nomatch", "nomatch.example", true, MANIFEST_NOMATCH);
    add_manifest(5, "disabled", "127.0.0.1", false, MANIFEST_DISABLED);

    let port_a = serve("127.0.0.1", true, 0);
    let port_b = serve("127.0.0.1", false, port_a);
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://localhost:{port_b}");

    // ---- 主流程 ----
    let ia = load(&sh, &format!("{origin_a}/playdo"));
    ok &= expect(js_number(&sh, ia, "window.LB?1:0") == 1, "匹配套件注入引擎 bundle");
    tick_n(&sh, ia, 8);
    ok &= expect(js_number(&sh, ia, "window.frames[0].__submitted==='B'?1:0") == 1, "弹窗题自动答对（清单驱动）");
    ok &= expect(js_number(&sh, ia, "window.frames[0].__okClicked||0") == 1, "layer 提示自动确定");
    ok &= expect(js_number(&sh, ia, "window.frames[0].__playing?1:0") == 1, "视频续播");
    ok &= expect(trace_action(&origin_a, "boot").iter().any(|e| e.manifest == 1), "trace 记录主清单 boot");

    // 路由变化
    js_number(&sh, ia, "(history.pushState({},'','/newpath'), 1)");
    pump(0.1);
    ok &= expect(automation_bridge::debug_trace(&origin_a).iter().any(|e| e.note == "route-change"), "SPA 路由变化 trace 记录");

    // 播完 → 等 3s → 点✖（fallback 命中）→ 只点一次
    js_number(&sh, ia, "(window.frames[0].__ended=true, 1)");
    let mut n = 0;
    while js_number(&sh, ia, "window.__closed||0") == 0 && n < 24 { tick(&sh, ia); pump(0.03); n += 1; }
    ok &= expect(js_number(&sh, ia, "window.__closed||0") == 1, "播完自动点外层 ✖");
    ok &= expect(trace_action(&origin_a, "click").iter().any(|e| e.locator_via == 1), "fallback 命中序号=1（trace.locatorVia）");
    tick_n(&sh, ia, 4);
    ok &= expect(js_number(&sh, ia, "window.__closed||0") == 1, "once 守卫：只点一次");

    // ---- 故障注入 ----
    let ib = load(&sh, &format!("{origin_b}/fail"));
    ok &= expect(js_number(&sh, ib, "window.LB?1:0") == 1, "故障页引擎注入");
    tick_n(&sh, ib, 16);
    ok &= expect(trace_has(&origin_b, "LocatorMiss"), "故障：定位缺失 → LocatorMiss");
    ok &= expect(trace_has(&origin_b, "ActFailed"), "故障：元素遮挡 → ActFailed");
    ok &= expect(trace_has(&origin_b, "WaitTimeout"), "故障：等待超时 → WaitTimeout");
    ok &= expect(trace_has(&origin_b, "FrameGone"), "故障：跨域 frame → FrameGone");
    ok &= expect(trace_has(&origin_b, "HookFailed"), "故障：钩子异常 → HookFailed");
    ok &= expect(trace_has(&origin_b, "ManifestInvalid"), "非法清单 → ManifestInvalid（不影响其它清单）");
    ok &= expect(js_number(&sh, ib, "window.__ok||0") == 1, "故障后正常动作仍执行（引擎未死）");
    ok &= expect(!automation_bridge::debug_trace("").iter().any(|e| e.manifest == 4), "非匹配清单不注入");
    ok &= expect(!automation_bridge::debug_trace("").iter().any(|e| e.manifest == 5), "停用清单不注入");

    // ---- 急停与恢复 ----
    automation_bridge::debug_stop();
    let closed_before = js_number(&sh, ia, "window.__closed||0");
    tick_n(&sh, ia, 3);
    ok &= expect(js_number(&sh, ia, "window.__closed||0") == closed_before, "急停：在飞文档不再 act");
    let ib2 = load(&sh, &format!("{origin_b}/fail"));
    ok &= expect(js_number(&sh, ib2, "window.LB?1:0") == 0, "急停：新导航无引擎注入");
    automation_bridge::debug_resume();
    let ib3 = load(&sh, &format!("{origin_b}/fail"));
    ok &= expect(js_number(&sh, ib3, "window.LB?1:0") == 1, "恢复：新导航引擎回归");

    println!("{}", if ok { "automation_selftest: ✅ 自动化引擎自检全部通过" } else { "automation_selftest: ❌ 有失败项" });
    std::process::exit(if ok { 0 } else { 1 });
})}