//! 历史分页自检（不上屏）：每页 100/200/500 可调、默认 100、翻页/夹取/按钮可用态
//!   cargo run -p shell-macos --example history_page_selftest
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
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplicationActivationPolicy;
use shell::Shell;
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-hpage-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.history_enabled=true; p.cache_backend="memory".into(); p.adblock_enabled=false; p.persist_cookies=false; p.save(); }
 let sh=Shell::build("about:blank");
 let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
 { let h=sh.history.borrow(); let h=h.as_ref().unwrap();
   for i in 0..250 { h.add(&format!("https://example.com/p{i}"), &format!("页{i}"), now - i*60); } }
 sh.show_drawer(drawer::Drawer::History);
 let mut ok=true;
 let (page,pages,total,ps)=history_panel::debug_page_info();
 ok &= expect(page==0 && pages==3 && total==250 && ps==100, "默认每页100：250条=3页");
 ok &= expect(history_panel::debug_entries().len()==100, "第0页显示100条");
 ok &= expect(history_panel::debug_pager_enabled()==(false,true), "第0页：上一页禁用/下一页可用");
 history_panel::debug_page_next();
 ok &= expect(history_panel::debug_page_info().0==1 && history_panel::debug_entries().len()==100, "翻到第1页100条");
 history_panel::debug_page_next();
 ok &= expect(history_panel::debug_page_info().0==2 && history_panel::debug_entries().len()==50, "第2页50条");
 ok &= expect(history_panel::debug_pager_enabled()==(true,false), "末页：上一页可用/下一页禁用");
 history_panel::debug_page_next();
 ok &= expect(history_panel::debug_page_info().0==2, "末页再翻被夹取");
 history_panel::debug_page_prev();
 ok &= expect(history_panel::debug_page_info().0==1, "上一页回第1页");
 history_panel::debug_set_page_size(200);
 let (pg2,pa2,_,ps2)=history_panel::debug_page_info();
 ok &= expect(pg2==0 && pa2==2 && ps2==200 && history_panel::debug_entries().len()==200, "每页200：回第0页2页");
 history_panel::debug_set_page_size(500);
 ok &= expect(history_panel::debug_page_info().1==1 && history_panel::debug_entries().len()==250, "每页500：1页全显");
 // 「全部」档：热力条替代滑块；色段含最高档红；切时间段互斥换回滑块
 let (hv, sv, tiers) = history_panel::debug_heat_info();
 ok &= expect(hv && !sv && !tiers.is_empty(), "全部档：热力条显示/滑块隐藏/有色段");
 ok &= expect(tiers.contains(&0), "存在最高浏览量红色段");
 history_panel::debug_set_range(1, 0, 7);
 let (hv2, sv2, _) = history_panel::debug_heat_info();
 ok &= expect(!hv2 && sv2, "切时间段：热力条隐藏/滑块显示");
 history_panel::debug_set_range(3, 0, 0);
 let (hv3, sv3, _) = history_panel::debug_heat_info();
 ok &= expect(hv3 && !sv3, "切回全部：热力条恢复");
 // 热力色段：分桶连续覆盖、计数和=总数、悬停提示含时间范围
 let buckets=history_panel::debug_heat_buckets();
 ok &= expect(!buckets.is_empty(), "全部档有热力分桶");
 ok &= expect(buckets.iter().map(|b|b.2).sum::<usize>()==250, "分桶计数和=250");
 ok &= expect(buckets.windows(2).all(|w| w[0].1==w[1].0), "分桶时间连续");
 let tip=history_panel::debug_heat_tooltip(0).unwrap_or_default();
 ok &= expect(tip.contains("~") && tip.contains("条"), "悬停提示含时间范围与条数");
 // 驱动 HeatBar mouseMoved：右侧标签应即时显示该段范围
 let heat=sh.history_drawer_heat_for_test();
 let hb=heat.bounds();
 let ev=objc2_app_kit::NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
   objc2_app_kit::NSEventType::MouseMoved, objc2_foundation::NSPoint::new(hb.size.width*0.1, hb.size.height/2.0),
   objc2_app_kit::NSEventModifierFlags::empty(), 0.0, sh.window.windowNumber(), None, 0, 0, 0.0).unwrap();
 let _: () = objc2::msg_send![&*heat, mouseMoved: &*ev];
 let shown=history_panel::debug_range_text();
 ok &= expect(shown.contains("~") && shown.contains("条"), "悬停色块右侧标签即时显示范围");
 if ok { println!("✅ 历史分页自检全部通过"); std::process::exit(0); }
 println!("❌ 历史分页自检有失败项"); std::process::exit(1);
});}
