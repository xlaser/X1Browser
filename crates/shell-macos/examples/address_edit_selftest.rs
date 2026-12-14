//! 地址栏编辑保护自检（不上屏）：
//!   cargo run -p shell-macos --example address_edit_selftest
//! 回归：曾经 poll_current 每 0.3s 无条件同步 URL，把正在输入的字符清空。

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
use shell::Shell;
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn pump(seconds: f64) { unsafe {
 let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
 let mode = objc2_foundation::NSString::from_str("kCFRunLoopDefaultMode");
 let until: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
 let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*mode, beforeDate: &*until];
}}
fn serve() -> u16 {
 use std::io::{Read, Write};
 let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
 let port = l.local_addr().unwrap().port();
 std::thread::spawn(move || {
  for st in l.incoming() { if let Ok(mut st) = st {
   let mut buf=[0u8;2048]; let _=st.read(&mut buf);
   let body="<!doctype html><title>Addr Test</title>ok";
   let head=format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
   let _=st.write_all(head.as_bytes()); let _=st.write_all(body.as_bytes());
  }}
 });
 port
}
fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-addr-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 let sh=Shell::build("about:blank");
 let mut ok=true;
 let port=serve();
 let url=format!("http://127.0.0.1:{port}/page");
 sh.new_tab(&url);
 for _ in 0..200 { sh.poll_current(); if sh.current_tab().unwrap().webview().unwrap().URL().is_some() { break; } pump(0.03); }
 for _ in 0..5 { sh.poll_current(); pump(0.02); }
 let before=sh.entry.stringValue().to_string();
 println!("加载后地址栏: {before}");
 ok &= expect(before==url, "导航后地址栏显示真实 URL");

 // 进入编辑（field editor 接管）
 sh.window.makeFirstResponder(Some(&sh.entry));
 let editing = sh.entry.currentEditor().is_some();
 ok &= expect(editing, "地址栏进入编辑状态（currentEditor 非空）");

 let typed = "example.com/path?x=1";
 sh.entry.setStringValue(&objc2_foundation::NSString::from_str(typed));
 for _ in 0..5 { sh.poll_current(); }
 ok &= expect(sh.entry.stringValue().to_string()==typed, "编辑中 poll_current 不覆盖输入");

 // 编辑中收到导航回调（后台重定向）也不覆盖
 let w = sh.current_tab().unwrap().webview().unwrap();
 sh.sync_url_now(&w);
 ok &= expect(sh.entry.stringValue().to_string()==typed, "编辑中 sync_url_now 不覆盖输入");

 // 结束编辑：轮询把地址栏恢复为真实 URL
 sh.window.makeFirstResponder(None);
 ok &= expect(sh.entry.currentEditor().is_none(), "结束编辑");
 sh.poll_current();
 ok &= expect(sh.entry.stringValue().to_string()==before, "结束编辑后恢复显示真实 URL");

 if ok { println!("✅ 地址栏编辑保护自检通过"); std::process::exit(0); }
 println!("❌ 地址栏编辑保护自检失败"); std::process::exit(1);
});}
