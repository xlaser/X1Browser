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
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"></head><body>
<div class="a">A</div><div class="b">B</div><div class="c">C</div><div class="d">D</div></body></html>"#;
const RULES: &str = concat!(
 r#"[{"trigger":{"url-filter":".*","if-domain":["localhost"]},"action":{"type":"css-display-none","selector":".a"}},"#,
 r#"{"trigger":{"url-filter":".*","if-domain":["*.localhost"]},"action":{"type":"css-display-none","selector":".b"}},"#,
 r#"{"trigger":{"url-filter":".*","if-domain":["*localhost"]},"action":{"type":"css-display-none","selector":".c"}},"#,
 r#"{"trigger":{"url-filter":".*","if-domain":["sub.localhost"]},"action":{"type":"css-display-none","selector":".d"}}]"#
);

fn pump(seconds: f64) { unsafe {
 let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
 let m = NSString::from_str("kCFRunLoopDefaultMode");
 let u: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
 let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*m, beforeDate: &*u];
}}
fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
 let s=Instant::now(); while s.elapsed().as_secs_f64()<timeout { sh.poll_current(); if f(){return true;} pump(0.05);} f()
}
fn eval(sh: &Rc<Shell>, js: &str) -> Option<String> {
 let (tx,rx)=mpsc::channel::<String>(); let tx=std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
 let tab=sh.current_tab()?; let w=tab.webview()?; let tx2=tx.clone();
 let block=block2::RcBlock::new(move |v:*mut objc2::runtime::AnyObject,_e:*mut objc2_foundation::NSError| {
  if !v.is_null(){let s:&NSString=unsafe{&*(v as *const NSString)}; if let Some(tx)=tx2.lock().unwrap().take(){let _=tx.send(s.to_string());}}
 });
 unsafe{w.evaluateJavaScript_completionHandler(&NSString::from_str(js),Some(&block));}
 let d=Instant::now()+Duration::from_secs(3); while Instant::now()<d {if let Ok(v)=rx.try_recv(){return Some(v);} pump(0.03);} None
}
fn serve(mut s: TcpStream)->std::io::Result<()>{
 let mut r=BufReader::new(s.try_clone()?); let mut l=String::new(); if r.read_line(&mut l)?==0{return Ok(());} loop{let mut h=String::new(); if r.read_line(&mut h)?==0||h.trim_end().is_empty(){break;}}
 let head=format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",PAGE.len());
 s.write_all(head.as_bytes())?; s.write_all(PAGE.as_bytes())?; Ok(())
}
fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-dom-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser/adblock")).unwrap(); std::env::set_var("HOME",&root);
 let cfg=root.join("Library/Application Support/X1Browser");
 std::fs::write(cfg.join("adblock/rules-0.json"),RULES).unwrap(); std::fs::write(cfg.join("adblock/meta.txt"),"4\n0\n1\n").unwrap();
 let mut p=lite_core::prefs::Prefs::default(); p.adblock_enabled=true; p.save();
 let listener=TcpListener::bind("127.0.0.1:0").unwrap(); let port=listener.local_addr().unwrap().port();
 std::thread::spawn(move||{for s in listener.incoming(){if let Ok(s)=s{std::thread::spawn(move||{let _=serve(s);});}}});
 let sh=Shell::build("about:blank");
 let _=wait_until(&sh,10.0,|| adblock::status().0>0);
 sh.new_tab(&format!("http://sub.localhost:{port}/"));
 let _=wait_until(&sh,10.0,|| sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading()));
 let js=r#"JSON.stringify(['a','b','c','d'].map(c=>getComputedStyle(document.querySelector('.'+c)).display))"#;
 println!("displays a,b,c,d = {:?}", eval(&sh,js));
 std::process::exit(0);
 }); }
