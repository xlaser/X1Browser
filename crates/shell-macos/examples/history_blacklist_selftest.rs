//! 历史黑名单自检：不记录、保存清除已有、Cookie 可选保留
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
use objc2_foundation::{NSString, NSDictionary, NSHTTPCookie};
use shell::Shell;
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn pump(s: f64){ unsafe {
 let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
 let m=NSString::from_str("kCFRunLoopDefaultMode");
 let u: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: s];
 let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*m, beforeDate: &*u];
}}
fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-hbl-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.history_enabled=true; p.cache_backend="memory".into(); p.adblock_enabled=false; p.persist_cookies=true; p.blacklist="*.163.com".into(); p.blacklist_keep_cookies=false; p.save(); }
 let sh=Shell::build("about:blank");
 let mut ok=true;
 // 记录路径跳过黑名单
 sh.record_url_title("https://www.163.com/a".into(),"网易A".into());
 sh.record_url_title("https://example.com/x".into(),"例X".into());
 pump(0.2);
 let urls: Vec<String> = sh.history.borrow().as_ref().unwrap().recent(10).iter().map(|e|e.url.clone()).collect();
 ok &= expect(!urls.iter().any(|u|u.contains("163.com")), "黑名单域名不记录");
 ok &= expect(urls.iter().any(|u|u.contains("example.com")), "非黑名单正常记录");
 // 已有黑名单历史被清除
 { let h=sh.history.borrow(); let h=h.as_ref().unwrap(); h.add("https://dy.163.com/old","旧",1000); }
 let rules=lite_core::whitelist::parse(&sh.prefs.borrow().blacklist);
 let removed=sh.history.borrow().as_ref().unwrap().remove_matching(&rules);
 ok &= expect(removed>=1, "remove_matching 清除黑名单历史");
 // Cookie：不保留时清除黑名单 Cookie
 let mk=|dom:&str,val:&str| {
   let vals=[NSString::from_str("t"),NSString::from_str(val),NSString::from_str(dom),NSString::from_str("/")];
   let refs: Vec<&NSString> = vals.iter().map(|v| &**v).collect();
   let vals_any: Vec<&objc2::runtime::AnyObject> = refs.iter().map(|r| { &*(*r as *const NSString as *const objc2::runtime::AnyObject) }).collect();
   let dict: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> = NSDictionary::from_slices(
     &[objc2_foundation::NSHTTPCookieName,objc2_foundation::NSHTTPCookieValue,objc2_foundation::NSHTTPCookieDomain,objc2_foundation::NSHTTPCookiePath],
     &vals_any);
   NSHTTPCookie::cookieWithProperties(&dict).unwrap()
 };
 let c163=mk(".163.com","v163"); let cex=mk(".example.com","vex");
 sh.data_store.httpCookieStore().setCookie_completionHandler(&c163,None);
 sh.data_store.httpCookieStore().setCookie_completionHandler(&cex,None);
 pump(0.3);
 cookies::purge_matching(&sh.data_store,&rules);
 pump(0.3);
 let (tx,rx)=std::sync::mpsc::channel();
 let blk=block2::RcBlock::new(move |list: std::ptr::NonNull<objc2_foundation::NSArray<NSHTTPCookie>>| {
   let v: Vec<String> = list.as_ref().iter().map(|c|c.domain().to_string()).collect();
   let _=tx.send(v);
 });
 sh.data_store.httpCookieStore().getAllCookies(&blk);
 let mut doms=Vec::new();
 let dl=std::time::Instant::now()+std::time::Duration::from_secs(2);
 while std::time::Instant::now()<dl {
   if let Ok(v)=rx.try_recv(){ doms=v; break; }
   pump(0.03);
 }
 ok &= expect(!doms.iter().any(|d|d.contains("163.com")), "不保留时黑名单 Cookie 被清除");
 ok &= expect(doms.iter().any(|d|d.contains("example.com")), "非黑名单 Cookie 保留");
 if ok { println!("✅ 历史黑名单自检全部通过"); std::process::exit(0); }
 println!("❌ 历史黑名单自检有失败项"); std::process::exit(1);
});}
