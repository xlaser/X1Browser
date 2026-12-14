//! 地址栏实时同步自检（不上屏）：
//!   cargo run -p shell-macos --example url_sync_selftest
//!
//! 覆盖：点击收藏当前标签打开后地址栏立即变；页面内 JS 导航后更新；重定向后显示最终 URL。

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
 let mut r=BufReader::new(s.try_clone()?); let mut l=String::new(); if r.read_line(&mut l)?==0{return Ok(());}
 let path=l.split_whitespace().nth(1).unwrap_or("/").to_string();
 loop{let mut h=String::new(); if r.read_line(&mut h)?==0||h.trim_end().is_empty(){break;}}
 if path.starts_with("/r") {
   s.write_all(b"HTTP/1.1 302 Found\r\nLocation: /b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?; return Ok(());
 }
 let body=format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>{path}</title></head><body>{path}</body></html>");
 let head=format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len());
 s.write_all(head.as_bytes())?; s.write_all(body.as_bytes())?; Ok(())
}
fn entry(sh: &Shell) -> String { sh.entry.stringValue().to_string() }
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-urlsync-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.cache_backend="memory".into(); p.adblock_enabled=false; p.history_enabled=false; p.persist_cookies=false; p.save(); }
 let listener=TcpListener::bind("127.0.0.1:0").unwrap(); let port=listener.local_addr().unwrap().port();
 std::thread::spawn(move||{for s in listener.incoming(){if let Ok(s)=s{std::thread::spawn(move||{let _=serve(s);});}}});
 let a=format!("http://127.0.0.1:{port}/a"); let b=format!("http://127.0.0.1:{port}/b"); let r=format!("http://127.0.0.1:{port}/r");
 let sh=Shell::build(&a);
 let _=wait_until(&sh,10.0,|| sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading()));
 let mut ok=true;
 ok &= expect(entry(&sh).contains("/a"), "初始页面地址正确");

 sh.bookmarks.add(&b, "B");
 sh.open_bookmark(0, false);
 ok &= expect(entry(&sh).contains("/b"), "点击收藏后地址栏立即显示新网址");
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/b")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 pump(0.5);
 ok &= expect(entry(&sh).contains("/b"), "加载完成后仍是新网址");

 let _=eval(&sh, &format!("location.href='{a}'"));
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/a")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 pump(0.5);
 ok &= expect(entry(&sh).contains("/a"), "页面内导航后地址栏更新");

 let _=eval(&sh, &format!("location.href='{r}'"));
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/b")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 pump(0.5);
 ok &= expect(entry(&sh).contains("/b"), "重定向后显示最终地址");

 // ---- 空白新标签复用规则 ----
 sh.prefs.borrow_mut().new_tab_links = true;
 sh.bookmarks.add(&a, "A");
 let ia = sh.bookmarks.all().iter().position(|x| x.url == a).unwrap();
 // 当前是非空白页：按开关应新开标签
 let n0 = sh.tabs.borrow().len();
 sh.open_bookmark_by_pref(ia);
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/a")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 ok &= expect(sh.tabs.borrow().len() == n0 + 1, "非空白页 + 开关开 → 新标签打开");

 // 新建空白标签 → 点收藏复用当前标签，不再多开
 sh.new_tab("about:blank");
 let n1 = sh.tabs.borrow().len();
 pump(0.3);
 sh.open_bookmark_by_pref(ia);
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/a")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 ok &= expect(sh.tabs.borrow().len() == n1, "空白新标签 → 复用当前标签");

 // 再开一个空白标签，仍然只匹配当前激活的那个
 sh.new_tab("about:blank");
 let n2 = sh.tabs.borrow().len();
 pump(0.3);
 sh.open_bookmark_by_pref(ia);
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/a")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 ok &= expect(sh.tabs.borrow().len() == n2, "多个空白标签只复用当前激活的");

 // 开关关闭时普通页面也在当前标签打开
 sh.prefs.borrow_mut().new_tab_links = false;
 let n3 = sh.tabs.borrow().len();
 sh.open_bookmark_by_pref(ia);
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/a")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 ok &= expect(sh.tabs.borrow().len() == n3, "开关关 → 当前标签打开");

 // 自定义主页的新标签也算新标签页：复用而不是再开
 sh.prefs.borrow_mut().new_tab_links = true;
 sh.prefs.borrow_mut().homepage = format!("http://127.0.0.1:{port}/home");
 sh.new_tab("about:start");
 let n4 = sh.tabs.borrow().len();
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/home")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 pump(0.4);
 sh.open_bookmark_by_pref(ia);
 let _=wait_until(&sh,10.0,|| sh.current_tab().map(|t| t.url.borrow().contains("/a")).unwrap_or(false) && !sh.current_tab().unwrap().webview().unwrap().isLoading());
 ok &= expect(sh.tabs.borrow().len() == n4, "自定义主页的新标签也复用当前标签");

 if ok { println!("✅ 地址栏实时同步自检通过"); std::process::exit(0); }
 println!("❌ 地址栏实时同步自检失败"); std::process::exit(1);
 }); }
