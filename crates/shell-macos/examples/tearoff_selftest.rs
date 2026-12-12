//! 标签撕离独立窗口自检（不上屏）：
//!   cargo run -p shell-macos --example tearoff_selftest
//! 直接驱动 tabbar 的 mouseDown/mouseDragged/mouseUp（不上屏窗口不派发鼠标事件）。
//! 验证：拖出栏外松手成独立窗口、WKWebView 同实例移交不重载、回栏松手取消、
//! 关新窗最后标签只关该窗、拖走源窗最后标签源窗关闭。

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
#[path = "../src/shell.rs"] mod shell;
#[path = "../src/stats.rs"] mod stats;
#[path = "../src/tabbar.rs"] mod tabbar;

use objc2::rc::Retained;
use objc2::{msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_foundation::{NSString, NSPoint};
use shell::Shell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::time::Instant;

fn pump(seconds: f64) { unsafe {
 let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
 let m = NSString::from_str("kCFRunLoopDefaultMode");
 let u: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
 let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*m, beforeDate: &*u];
}}
fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
 let s=Instant::now(); while s.elapsed().as_secs_f64()<timeout { sh.poll_current(); if f(){return true;} pump(0.05);} f()
}
fn serve(mut s: TcpStream)->std::io::Result<()>{
 let mut r=BufReader::new(s.try_clone()?); let mut l=String::new(); if r.read_line(&mut l)?==0{return Ok(());}
 let path=l.split_whitespace().nth(1).unwrap_or("/").to_string();
 loop{let mut h=String::new(); if r.read_line(&mut h)?==0||h.trim_end().is_empty(){break;}}
 let body=format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>{path}</title><script>window.__marker=42;</script></head><body>{path}</body></html>");
 let head=format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len());
 s.write_all(head.as_bytes())?; s.write_all(body.as_bytes())?; Ok(())
}
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }

fn mouse(kind: NSEventType, sh: &Rc<Shell>, p: NSPoint) -> Retained<NSEvent> {
    let win = sh.window.windowNumber();
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind, p, NSEventModifierFlags::empty(), 0.0, win, None, 1, 1, 0.0).unwrap()
}
/// 标签栏视图坐标 → 窗口坐标
fn win_pt(sh: &Rc<Shell>, x: f64, y: f64) -> NSPoint {
    sh.tabbar.convertPoint_toView(NSPoint::new(x, y), None)
}
fn drag_to(sh: &Rc<Shell>, x: f64, y: f64) { unsafe {
    let ev = mouse(NSEventType::LeftMouseDragged, sh, win_pt(sh, x, y));
    let _: () = msg_send![&*sh.tabbar, mouseDragged: &*ev];
} }
fn release(sh: &Rc<Shell>, x: f64, y: f64) { unsafe {
    let ev = mouse(NSEventType::LeftMouseUp, sh, win_pt(sh, x, y));
    let _: () = msg_send![&*sh.tabbar, mouseUp: &*ev];
} }
fn press(sh: &Rc<Shell>, x: f64, y: f64) { unsafe {
    let ev = mouse(NSEventType::LeftMouseDown, sh, win_pt(sh, x, y));
    // 先走窗口事件入口（真实机器路径：sendEvent 里切活动窗），
    // 不上屏窗口不会把鼠标派发给视图，再手动驱动 tabbar
    let _: () = msg_send![&*sh.window, sendEvent: &*ev];
    let _: () = msg_send![&*sh.tabbar, mouseDown: &*ev];
} }
fn js_number(sh: &Rc<Shell>, idx: usize, expr: &str) -> i64 {
    let w = sh.tabs.borrow()[idx].webview().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let block = block2::RcBlock::new(move |val: *mut objc2::runtime::AnyObject, _e: *mut objc2_foundation::NSError| {
        let n = unsafe { val.as_ref() }.and_then(|o| o.downcast_ref::<objc2_foundation::NSNumber>());
        let _ = tx.send(n.map(|n| n.integerValue() as i64).unwrap_or(-1));
    });
    unsafe { w.evaluateJavaScript_completionHandler(&NSString::from_str(expr), Some(&block)); }
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(v) = rx.try_recv() { return v; }
        pump(0.03);
    }
    -1
}

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-tearoff-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.cache_backend="memory".into(); p.adblock_enabled=false; p.history_enabled=false; p.persist_cookies=false; p.save(); }
 let listener=TcpListener::bind("127.0.0.1:0").unwrap(); let port=listener.local_addr().unwrap().port();
 std::thread::spawn(move || { for s in listener.incoming() { if let Ok(s)=s { let _=serve(s); } } });
 let url_a=format!("http://127.0.0.1:{port}/marker");
 let url_b=format!("http://127.0.0.1:{port}/plain");

 let sh=Shell::build(&url_a);
 if sh.window.isVisible() { println!("❌ 主窗口上屏了"); std::process::exit(2); }
 sh.new_tab(&url_b);
 sh.new_tab(&format!("http://127.0.0.1:{port}/third"));
 let loaded=wait_until(&sh,10.0,|| !sh.tabs.borrow()[0].loading.get());
 let mut ok=true;
 ok &= expect(loaded, "页面 A 加载完成");
 ok &= expect(js_number(&sh,0,"window.__marker")==42, "页面 A 带 JS 标记");
 let id_a=sh.tabs.borrow()[0].id;

 // ---- 拖出栏外松手 → 撕离 ----
 press(&sh, 130.0, 18.0);
 drag_to(&sh, 130.0, 76.0);   // TABBAR_H(36)+24 阈值之外
 release(&sh, 130.0, 76.0);
 pump(0.2);
 let shells=shell::all_shells();
 ok &= expect(shells.len()==2, "撕离后有两个窗口");
 let new_sh=shells.iter().find(|s| s.id!=sh.id).cloned().unwrap();
 ok &= expect(sh.tabs.borrow().len()==2 && sh.tabs.borrow()[0].url.borrow().as_str()==url_b, "源窗剩 B+C");
 ok &= expect(new_sh.tabs.borrow().len()==1 && new_sh.tabs.borrow()[0].id==id_a, "新窗持有标签 A");
 ok &= expect(new_sh.current.get()==0, "新窗 current=0");
 let wv=new_sh.tabs.borrow()[0].webview().unwrap();
 let parent_is_new = wv.superview().map(|v| std::ptr::eq(Retained::as_ptr(&v), Retained::as_ptr(&new_sh.content))).unwrap_or(false);
 ok &= expect(parent_is_new, "WKWebView 已移交给新窗口内容区");
 ok &= expect(js_number(&new_sh,0,"window.__marker")==42, "移交后页面未重载（JS 标记仍在）");
 ok &= expect(!new_sh.window.isVisible(), "新窗口自检期间不上屏");

 // ---- 点老窗口的另一个标签：切换必须发生在老窗口（活动窗此时是新窗）----
 press(&sh, 396.0, 18.0);   // 第二个标签中心（TAB_START 96 + 200 + 100）
 pump(0.1);
 ok &= expect(sh.current.get()==1, "点老窗口标签 C → 老窗口 current=1");
 ok &= expect(new_sh.current.get()==0, "新窗口 current 不受老窗口点击影响");
 ok &= expect(shell::active_shell().map(|s| s.id)==Some(sh.id), "鼠标按下后活动窗已切回老窗口");

 // ---- 拖出又回栏内松手 → 取消，不产生新窗口 ----
 let before=shell::all_shells().len();
 press(&sh, 130.0, 18.0);
 drag_to(&sh, 130.0, 76.0);
 drag_to(&sh, 150.0, 18.0);
 release(&sh, 150.0, 18.0);
 pump(0.2);
 ok &= expect(shell::all_shells().len()==before, "回栏松手取消撕离");

 // ---- 关新窗最后标签：只关该窗，进程不退 ----
 new_sh.close_tab(0);
 pump(0.2);
 ok &= expect(shell::all_shells().len()==1, "关新窗最后标签只关该窗");
 ok &= expect(shell::all_shells()[0].id==sh.id, "源窗仍在");

 // ---- 向上拖出栏顶也能撕离（多标签窗）；新窗标签抓取点落在松手处 ----
 let at_win=win_pt(&sh,130.0,-40.0);
 let at_screen=sh.window.convertPointToScreen(at_win);
 press(&sh,130.0,18.0);
 drag_to(&sh,130.0,-40.0);
 release(&sh,130.0,-40.0);
 pump(0.2);
 let shells=shell::all_shells();
 ok &= expect(shells.len()==2, "向上拖出栏顶松手也撕离");
 let up_new=shells.iter().find(|s| s.id!=sh.id).cloned().unwrap();
 ok &= expect(sh.tabs.borrow().len()==1, "源窗剩一个标签");
 // grab_dx = 130 - TAB_START(96) = 34；新窗 tab0 抓取点应等于松手屏幕坐标
 let f=up_new.window.frame();
 let expect_x=at_screen.x-96.0-34.0;
 let expect_y=at_screen.y-f.size.height+18.0;
 ok &= expect((f.origin.x-expect_x).abs()<1.0 && (f.origin.y-expect_y).abs()<1.0, "新窗位置：被拖标签抓取点落在松手处");

 // ---- 单标签拖拽 = 拖窗体：不撕离、不关窗，窗口跟随鼠标 ----
 let cur=sh.clone(); // 源窗此时只有一个标签
 let n_before=shell::all_shells().len();
 let origin0=cur.window.frame().origin;
 let start_win=win_pt(&cur,130.0,18.0);
 press(&cur,130.0,18.0);
 drag_to(&cur,130.0,-40.0);
 drag_to(&cur,160.0,-40.0);
 let end_win=win_pt(&cur,160.0,-40.0);
 release(&cur,160.0,-40.0);
 pump(0.2);
 ok &= expect(shell::all_shells().len()==n_before, "单标签拖拽不产生新窗口");
 ok &= expect(shell::all_shells().iter().any(|s| s.id==cur.id), "单标签拖拽不关窗");
 let o=cur.window.frame().origin;
 ok &= expect((o.x-(origin0.x+end_win.x-start_win.x)).abs()<1.0
     && (o.y-(origin0.y+end_win.y-start_win.y)).abs()<1.0, "单标签拖拽窗口跟随鼠标位移");

 // ---- 右键单标签「移到新窗口」：显式意图，源窗关闭 ----
 let item=objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
     objc2_app_kit::NSMenuItem::alloc(mtm),
     &NSString::from_str("移到新窗口"), None, &NSString::from_str(""));
 item.setTag(0);
 let _: () = msg_send![&*cur.tabbar, menuTearOff: &*item];
 pump(0.2);
 let left=shell::all_shells();
 ok &= expect(left.len()==n_before && !left.iter().any(|s| s.id==cur.id), "右键单标签移窗：源窗关闭、新窗留存");

 if ok { println!("✅ 标签撕离自检全部通过"); std::process::exit(0); }
 println!("❌ 标签撕离自检有失败项"); std::process::exit(1);
});}
