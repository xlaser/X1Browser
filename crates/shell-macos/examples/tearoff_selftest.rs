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
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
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
fn drag_to_win(sh: &Rc<Shell>, wp: NSPoint) { unsafe {
    let ev = mouse(NSEventType::LeftMouseDragged, sh, wp);
    let _: () = msg_send![&*sh.tabbar, mouseDragged: &*ev];
} }
fn release_win(sh: &Rc<Shell>, wp: NSPoint) { unsafe {
    let ev = mouse(NSEventType::LeftMouseUp, sh, wp);
    let _: () = msg_send![&*sh.tabbar, mouseUp: &*ev];
} }
fn release(sh: &Rc<Shell>, x: f64, y: f64) { unsafe {
    let ev = mouse(NSEventType::LeftMouseUp, sh, win_pt(sh, x, y));
    let _: () = msg_send![&*sh.tabbar, mouseUp: &*ev];
} }
fn press(sh: &Rc<Shell>, x: f64, y: f64) { unsafe {
    let ev = mouse(NSEventType::LeftMouseDown, sh, win_pt(sh, x, y));
    // 走窗口事件入口切活动窗；不上屏窗口不派发鼠标给视图，手动驱动 tabbar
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
 // 撕离待定态：幽灵带页面预览卡（高度 > 单 tab 头）
 pump(0.3);
 ok &= expect(sh.tabbar.debug_ghost_height().map(|h| h > 36.0).unwrap_or(false), "撕离待定态幽灵带预览卡");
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

 // ---- 两窗抽屉面板独立实例（多窗口单例抢视图 bug 回归）----
 sh.show_drawer(drawer::Drawer::Settings);
 new_sh.show_drawer(drawer::Drawer::Settings);
 let st1=settings::build_content_for(mtm, sh.id);
 let st2=settings::build_content_for(mtm, new_sh.id);
 ok &= expect(!std::ptr::eq(Retained::as_ptr(&st1), Retained::as_ptr(&st2)), "两窗设置面板是独立实例");
 ok &= expect(st1.superview().is_some() && st2.superview().is_some(), "两窗设置面板各自挂在本窗抽屉");
 sh.show_drawer(drawer::Drawer::History);
 new_sh.show_drawer(drawer::Drawer::History);
 let h1=history_panel::build_content_for(mtm, sh.id);
 let h2=history_panel::build_content_for(mtm, new_sh.id);
 ok &= expect(!std::ptr::eq(Retained::as_ptr(&h1), Retained::as_ptr(&h2)), "两窗历史面板是独立实例");
 ok &= expect(h1.superview().is_some() && h2.superview().is_some(), "两窗历史面板各自挂在本窗抽屉");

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
 ok &= expect(sh.tabbar.debug_ghost_height().is_none(), "条内排序不出现预览卡/幽灵");
 release(&sh, 150.0, 18.0);
 pump(0.2);
 ok &= expect(shell::all_shells().len()==before, "回栏松手取消撕离");

 // ---- 跨窗拖拽合并：源窗拖标签到别的窗口标签栏松手 ----
 sh.new_tab(&format!("http://127.0.0.1:{port}/fourth")); // src[B,C,D]
 pump(0.2);
 let m_screen=new_sh.window.convertPointToScreen(win_pt(&new_sh,130.0,18.0));
 let src_wp=sh.window.convertPointFromScreen(m_screen);
 press(&sh,130.0,18.0);
 drag_to(&sh,130.0,18.0);
 drag_to_win(&sh,src_wp);
 ok &= expect(new_sh.tabbar.merge_hover().is_some(), "拖拽悬停目标窗出现插入指示线状态");
 let id_b=sh.tabs.borrow()[0].id;
 release_win(&sh,src_wp);
 pump(0.2);
 ok &= expect(new_sh.tabs.borrow().len()==2 && sh.tabs.borrow().len()==2, "合并：目标+1 源-1");
 ok &= expect(new_sh.tabs.borrow().iter().any(|t| t.id==id_b), "被拖标签进入目标窗");
 let at=new_sh.current.get();
 ok &= expect(new_sh.tabs.borrow()[at].id==id_b, "合并进来的标签成为目标窗当前标签");
 let wv_b=new_sh.tabs.borrow()[at].webview().unwrap();
 ok &= expect(wv_b.superview().map(|v| std::ptr::eq(Retained::as_ptr(&v), Retained::as_ptr(&new_sh.content))).unwrap_or(false), "合并 WKWebView 同实例移交");
 ok &= expect(js_number(&new_sh,at,"window.__marker")==42, "合并后页面未重载");
 ok &= expect(new_sh.tabbar.merge_hover().is_none(), "松手后指示线清除");

 // ---- 关一个标签不关窗（多标签窗）----
 let n_before=shell::all_shells().len();
 new_sh.close_tab(0);
 pump(0.2);
 ok &= expect(shell::all_shells().len()==n_before, "多标签窗关一个标签不关窗");

 // ---- 向上拖出栏顶也能撕离（多标签窗）；新窗标签抓取点落在松手处 ----
 let at_win=win_pt(&sh,130.0,-40.0);
 let at_screen=sh.window.convertPointToScreen(at_win);
 press(&sh,130.0,18.0);
 drag_to(&sh,130.0,-40.0);
 release(&sh,130.0,-40.0);
 pump(0.2);
 let shells=shell::all_shells();
 ok &= expect(shells.len()==n_before+1, "向上拖出栏顶松手也撕离");
 let up_new=shells.iter().find(|s| s.id!=sh.id && s.id!=new_sh.id).cloned().unwrap();
 ok &= expect(sh.tabs.borrow().len()==1, "源窗剩一个标签");
 let f=up_new.window.frame();
 let expect_x=at_screen.x-96.0-34.0;
 let expect_y=at_screen.y-f.size.height+18.0;
 ok &= expect((f.origin.x-expect_x).abs()<1.0 && (f.origin.y-expect_y).abs()<1.0, "新窗位置：被拖标签抓取点落在松手处");

 // ---- 单标签拖拽 = 拖窗体：不撕离、不关窗 ----
 let cur=sh.clone();
 let n_before=shell::all_shells().len();
 press(&cur,130.0,18.0);
 drag_to(&cur,130.0,-40.0);
 drag_to(&cur,160.0,-40.0);
 release(&cur,160.0,-40.0);
 pump(0.2);
 ok &= expect(shell::all_shells().len()==n_before, "单标签拖拽不产生新窗口");
 ok &= expect(shell::all_shells().iter().any(|s| s.id==cur.id), "单标签拖拽不关窗");

 // ---- 右键单标签「合并到窗口」：整窗并入、源窗关闭 ----
 let item=objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
     objc2_app_kit::NSMenuItem::alloc(mtm),
     &NSString::from_str("合并到窗口"), None, &NSString::from_str(""));
 item.setTag(up_new.id as isize);
 let _: () = msg_send![&*cur.tabbar, menuMergeInto: &*item];
 pump(0.2);
 let left=shell::all_shells();
 ok &= expect(!left.iter().any(|s| s.id==cur.id), "右键单标签合并：源窗关闭");
 ok &= expect(left.iter().find(|s| s.id==up_new.id).map(|s| s.tabs.borrow().len()).unwrap_or(0)==2, "目标窗接收整窗标签");

 // ---- 关最后标签：只关该窗，进程不退 ----
 let last=left.iter().find(|s| s.id==new_sh.id).cloned().unwrap();
 last.close_tab(0);
 pump(0.2);
 ok &= expect(!shell::all_shells().iter().any(|s| s.id==new_sh.id), "关最后标签只关该窗");
 ok &= expect(shell::all_shells().iter().any(|s| s.id==up_new.id), "其它窗仍在");

 if ok { println!("✅ 标签撕离自检全部通过"); std::process::exit(0); }
 println!("❌ 标签撕离自检有失败项"); std::process::exit(1);
});}
