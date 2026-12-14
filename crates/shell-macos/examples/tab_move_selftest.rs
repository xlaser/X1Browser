//! 标签拖拽排序的模型自检（不上屏）：
//!   cargo run -p shell-macos --example tab_move_selftest
//! 验证 move_tab 后顺序正确，且当前激活的仍是同一个标签。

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
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::NSString;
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
 let body=format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>{path}</title></head><body>{path}</body></html>");
 let head=format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len());
 s.write_all(head.as_bytes())?; s.write_all(body.as_bytes())?; Ok(())
}
fn urls(sh: &Shell) -> Vec<String> { sh.tabs.borrow().iter().map(|t| t.url.borrow().clone()).collect() }
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-tabmove-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.cache_backend="memory".into(); p.adblock_enabled=false; p.history_enabled=false; p.persist_cookies=false; p.save(); }
 let listener=TcpListener::bind("127.0.0.1:0").unwrap(); let port=listener.local_addr().unwrap().port();
 std::thread::spawn(move||{for s in listener.incoming(){if let Ok(s)=s{std::thread::spawn(move||{let _=serve(s);});}}});
 let base=format!("http://127.0.0.1:{port}");
 let sh=Shell::build(&format!("{base}/a"));
 let _=wait_until(&sh,8.0,|| sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading()));
 sh.new_tab(&format!("{base}/b"));
 sh.new_tab(&format!("{base}/c"));
 let _=wait_until(&sh,8.0,|| sh.tabs.borrow().len()==3 && sh.tabs.borrow().iter().all(|t| !t.webview().unwrap().isLoading()));
 let mut ok=true;
 ok &= expect(sh.current.get()==2, "初始当前是第 3 个标签");

 sh.move_tab(0, 2);
 let u=urls(&sh);
 println!("move(0,2) -> {u:?} current={}", sh.current.get());
 ok &= expect(u[0].ends_with("/b") && u[1].ends_with("/c") && u[2].ends_with("/a"), "顺序变为 b,c,a");
 ok &= expect(sh.current_tab().map(|t| t.url.borrow().ends_with("/c")).unwrap_or(false), "当前仍是 c");

 sh.move_tab(2, 0);
 let u=urls(&sh);
 println!("move(2,0) -> {u:?} current={}", sh.current.get());
 ok &= expect(u[0].ends_with("/a") && u[1].ends_with("/b") && u[2].ends_with("/c"), "顺序恢复 a,b,c");
 ok &= expect(sh.current_tab().map(|t| t.url.borrow().ends_with("/c")).unwrap_or(false), "当前仍是 c");

 // 移动当前标签本身
 sh.switch_tab(1);
 let before=sh.current_tab().map(|t| t.url.borrow().clone()).unwrap_or_default();
 sh.move_tab(1, 0);
 let u=urls(&sh);
 println!("move current(1,0) -> {u:?} current={}", sh.current.get());
 ok &= expect(sh.current.get()==0 && sh.current_tab().map(|t| t.url.borrow().clone()).unwrap_or_default()==before, "移动当前标签后仍激活同一个");

 if ok { println!("✅ 标签拖拽排序自检通过"); std::process::exit(0); }
 println!("❌ 标签拖拽排序自检失败"); std::process::exit(1);
 }); }
