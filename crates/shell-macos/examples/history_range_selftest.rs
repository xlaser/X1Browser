//! 历史：时间范围筛选 + 批量删除 + 白名单清空（不上屏、不联网）
//!   cargo run -p shell-macos --example history_range_selftest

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

use objc2::MainThreadMarker;
use objc2_app_kit::NSApplicationActivationPolicy;
use shell::Shell;
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-hr-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.history_enabled=true; p.save(); }
 let sh=Shell::build("about:blank");
 let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
 {
  let h=sh.history.borrow();
  let h=h.as_ref().unwrap();
  h.add("https://a.example.com/30min","A 三十分钟前",now-1800);
  h.add("https://b.test.com/2h","B 两小时前",now-7200);
  h.add("https://c.example.com/3d","C 三天前",now-3*86400);
  h.add("https://d.old.com/40d","D 四十天前",now-40*86400);
 }
 sh.show_drawer(drawer::Drawer::History);
 let mut ok=true;
 let n=history_panel::debug_entries().len();
 ok &= expect(n==4, "默认「全部」显示 4 条");

 history_panel::debug_set_range(0,0,1);
 ok &= expect(history_panel::debug_entries().len()==1, "左0右1（最近 1 小时）→ 仅 A");
 history_panel::debug_set_range(0,0,3);
 ok &= expect(history_panel::debug_entries().len()==2, "左0右3（最近 3 小时）→ A+B");
 // 左1右3 = 前 1~3 小时（取中间）：只有 B（2 小时前），30 分钟前的 A 排除
 history_panel::debug_set_range(0,1,3);
 let mid=history_panel::debug_entries();
 ok &= expect(mid.len()==1 && mid[0].1.contains("test.com"), "前 1~3 小时（取中间）→ 仅 B");
 history_panel::debug_set_range(1,0,1);
 ok &= expect(history_panel::debug_entries().len()==2, "最近 1 天 → A+B");
 history_panel::debug_set_range(1,0,7);
 ok &= expect(history_panel::debug_entries().len()==3, "最近 7 天 → A+B+C");
 // 前 1~7 天 → 只有 C（3 天前）
 history_panel::debug_set_range(1,1,7);
 let mid=history_panel::debug_entries();
 ok &= expect(mid.len()==1 && mid[0].1.contains("3d"), "前 1~7 天（取中间）→ 仅 C");
 history_panel::debug_set_range(2,0,1);
 ok &= expect(history_panel::debug_entries().len()==3, "最近 1 个月 → A+B+C（40 天的 D 排除）");
 history_panel::debug_set_range(2,0,2);
 ok &= expect(history_panel::debug_entries().len()==4, "最近 2 个月 → 全部 4 条");
 // 前 1~2 个月 → 只有 D（40 天前）
 history_panel::debug_set_range(2,1,2);
 let mid=history_panel::debug_entries();
 ok &= expect(mid.len()==1 && mid[0].1.contains("40d"), "前 1~2 个月（取中间）→ 仅 D");
 history_panel::debug_set_range(3,0,0);
 ok &= expect(history_panel::debug_entries().len()==4, "全部 → 4 条");
 // 批量删除 A+B
 let ids:Vec<i64>=history_panel::debug_entries().iter().filter(|(_,u)|u.contains("example.com/30min")||u.contains("test.com")).map(|(id,_)|*id).collect();
 history_panel::debug_select(&ids);
 history_panel::debug_delete_selected();
 let left=history_panel::debug_entries();
 ok &= expect(left.len()==2 && left.iter().all(|(_,u)|u.contains("3d")||u.contains("40d")), "批量删除 A+B 后剩 C+D");

 // 白名单清空：*.example.com 保留 C
 { let mut p=sh.prefs.borrow_mut(); p.clear_whitelist="*.example.com".into(); p.save(); }
 history_panel::debug_clear_history();
 let left=history_panel::debug_entries();
 ok &= expect(left.len()==1 && left[0].1.contains("c.example.com"), "清空时白名单 *.example.com 保留 C");
 ok &= expect(sh.history.borrow().as_ref().unwrap().count()==1, "数据库里也确实只剩 1 条");

 if ok { println!("✅ 历史范围/批量/白名单自检通过"); std::process::exit(0); }
 println!("❌ 历史范围/批量/白名单自检失败"); std::process::exit(1);
});}
