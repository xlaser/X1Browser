//! 标签溢出收纳自检（不上屏）：
//!   cargo run -p shell-macos --example tab_overflow_selftest
//! 验证：最小宽度限制、超宽收进 chevron 菜单、菜单项=溢出标签、选中溢出标签
//! 切换并滚进可见范围、加宽后溢出消失。NSMenu 超高滚动为原生行为不在此断言。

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
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use shell::Shell;
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-overflow-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.cache_backend="memory".into(); p.adblock_enabled=false; p.history_enabled=false; p.persist_cookies=false; p.save(); }
 let sh=Shell::build("about:blank");
 let mut ok=true;
 // 12 个标签
 for i in 0..11 { sh.new_tab(&format!("about:blank#{i}")); }
 pump(&sh,0.2);
 let n=sh.tabs.borrow().len();
 ok &= expect(n==12, "12 个标签");

 // 窄窗：溢出出现，可见标签不小于最小宽度
 sh.window.setFrame_display(NSRect::new(NSPoint::new(0.0,0.0), NSSize::new(500.0,700.0)), false);
 sh.tabbar.setNeedsDisplay(true);
 let (w, visible, overflow, _sc) = sh.tabbar.debug_tab_layout();
 ok &= expect(overflow, "窄窗出现溢出收纳");
 ok &= expect(w >= 120.0, "可见标签宽度不小于最小宽度 120");
 ok &= expect(visible < n, "可见数小于总数");
 // chevron 命中
 let lay_chevron_x = 96.0 + visible as f64 * w;
 let t = tabbar::target_for_pub(lay_chevron_x + 5.0, n, 500.0, sh.tabbar.scroll_get());
 ok &= expect(matches!(t, tabbar::Target::Chevron), "chevron 区域命中");
 // 菜单项 = 溢出标签
 let menu = sh.tabbar.debug_overflow_menu();
 ok &= expect(menu.numberOfItems() as usize == n - visible, "菜单项数=溢出标签数");
 // 选中一个溢出标签 → 切换 + 滚进可见范围
 let overflow_idx = n - 1;
 let id_at_tag = sh.tabs.borrow()[overflow_idx].id;
 let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
     objc2_app_kit::NSMenuItem::alloc(mtm),
     &objc2_foundation::NSString::from_str("x"), None, &objc2_foundation::NSString::from_str(""));
 item.setTag(overflow_idx as isize);
 let _: () = msg_send![&*sh.tabbar, overflowSelect: &*item];
 ok &= expect(sh.current.get()==0 && sh.tabs.borrow()[0].id==id_at_tag, "选中溢出标签移到最左并成为 current");
 sh.tabbar.sync_scroll();
 let (_, vis2, _, sc2) = sh.tabbar.debug_tab_layout();
 // 左锚定：可见窗恒为最左若干个，首标签始终可见
 ok &= expect(sc2 == 0, "左锚定：滚动偏移恒 0");
 ok &= expect(matches!(tabbar::target_for_pub(96.0 + 1.0, n, 500.0, sc2), tabbar::Target::Tab(0)), "最左标签始终可见");
 let _ = vis2;

 // 不断新增标签：最左标签始终可见（不被顶出）
 for i in 0..6 { sh.new_tab(&format!("about:blank#extra{i}")); }
 sh.tabbar.sync_scroll();
 let n2=sh.tabs.borrow().len();
 let (_, vis4, _, sc4) = sh.tabbar.debug_tab_layout();
 ok &= expect(sc4==0 && matches!(tabbar::target_for_pub(96.0+1.0, n2, 500.0, sc4), tabbar::Target::Tab(0)), "新增标签后最左仍可见");
 let _ = vis4;
 // 加宽：溢出消失
 sh.window.setFrame_display(NSRect::new(NSPoint::new(0.0,0.0), NSSize::new(2600.0,700.0)), false);
 let (_, vis3, ov3, _) = sh.tabbar.debug_tab_layout();
 ok &= expect(!ov3 && vis3==n2, "加宽后全部可见无溢出");

 if ok { println!("✅ 标签溢出收纳自检全部通过"); std::process::exit(0); }
 println!("❌ 标签溢出收纳自检有失败项"); std::process::exit(1);
});}

fn pump(sh: &std::rc::Rc<Shell>, s: f64) { unsafe {
 let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
 let m = objc2_foundation::NSString::from_str("kCFRunLoopDefaultMode");
 let u: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: s];
 let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*m, beforeDate: &*u];
 let _ = sh;
}}
