//! 抽屉宽度拖拽/持久化自检（不上屏）：
//!   cargo run -p shell-macos --example drawer_resize_selftest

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

use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSApplicationActivationPolicy};
use shell::Shell;
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-dw-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 let sh=Shell::build("about:blank");
 let mut ok=true;
 let win_w=sh.window.contentView().unwrap().bounds().size.width;

 sh.show_drawer(drawer::Drawer::History);
 ok &= expect((sh.history_drawer.frame().size.width-440.0).abs()<0.5, "历史抽屉默认 440");
 sh.set_drawer_width_live(drawer::Drawer::History, 600.0);
 ok &= expect((sh.history_drawer.frame().size.width-600.0).abs()<0.5, "历史抽屉可加宽到 600");
 ok &= expect((sh.drawer_resize.frame().origin.x-(win_w-600.0-8.0)).abs()<0.5 && !sh.drawer_resize.isHidden(), "拖拽手柄贴在抽屉左边缘外侧");
 let hf=sh.drawer_resize.frame(); let hc=objc2_foundation::NSPoint::new(hf.origin.x+hf.size.width/2.0,hf.origin.y+hf.size.height/2.0);
 ok &= expect(!sh.click_guard(hc), "点击拖拽条不会被当成“点到抽屉外”吞掉");
 let win_no=sh.window.windowNumber();
 let me=|kind:NSEventType,p:objc2_foundation::NSPoint| NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(kind,p,NSEventModifierFlags::empty(),0.0,win_no,None,1,1,0.0).unwrap();
 let down=me(NSEventType::LeftMouseDown,hc);
 let dragged=me(NSEventType::LeftMouseDragged,objc2_foundation::NSPoint::new(hc.x-100.0,hc.y));
 let up=me(NSEventType::LeftMouseUp,objc2_foundation::NSPoint::new(hc.x-100.0,hc.y));
 let _:()=msg_send![&*sh.drawer_resize,mouseDown:&*down];
 let _:()=msg_send![&*sh.drawer_resize,mouseDragged:&*dragged];
 ok &= expect((sh.history_drawer.frame().size.width-600.0).abs()<0.5, "拖动中抽屉不重排：仍是 600");
 let df=sh.history_drawer.frame();
 ok &= expect(sh.drawer_resize_mask.shown().is_some_and(|(s,k)|
   k==lite_core::drawer_resize::Mask::Widen
   && (s.x as f64-(win_w-700.0)).abs()<0.5 && (s.w as f64-100.0).abs()<0.5
   && (s.y as f64-df.origin.y).abs()<0.5 && (s.h as f64-df.size.height).abs()<0.5),
   "向左拉宽：蓝蒙版盖住抽屉左边多出来的 100pt");
 let _:()=msg_send![&*sh.drawer_resize,mouseUp:&*up];
 ok &= expect((sh.history_drawer.frame().size.width-700.0).abs()<0.5, "模拟向左拖 100pt，松手后宽度 700");
 ok &= expect(sh.drawer_resize_mask.shown().is_none(), "松手后蒙版收走");
 // 反向拖窄：拖动中同样只摆红蒙版，松手才回到 600
 let hf=sh.drawer_resize.frame(); let hc=objc2_foundation::NSPoint::new(hf.origin.x+hf.size.width/2.0,hf.origin.y+hf.size.height/2.0);
 let down=me(NSEventType::LeftMouseDown,hc);
 let dragged=me(NSEventType::LeftMouseDragged,objc2_foundation::NSPoint::new(hc.x+100.0,hc.y));
 let up=me(NSEventType::LeftMouseUp,objc2_foundation::NSPoint::new(hc.x+100.0,hc.y));
 let _:()=msg_send![&*sh.drawer_resize,mouseDown:&*down];
 let _:()=msg_send![&*sh.drawer_resize,mouseDragged:&*dragged];
 ok &= expect((sh.history_drawer.frame().size.width-700.0).abs()<0.5, "向右拖动中抽屉仍是 700");
 let df=sh.history_drawer.frame();
 ok &= expect(sh.drawer_resize_mask.shown().is_some_and(|(s,k)|
   k==lite_core::drawer_resize::Mask::Narrow
   && (s.x as f64-df.origin.x).abs()<0.5 && (s.w as f64-100.0).abs()<0.5
   && (s.y as f64-df.origin.y).abs()<0.5 && (s.h as f64-df.size.height).abs()<0.5),
   "向右变窄：红蒙版盖住抽屉最左边要去掉的 100pt");
 let _:()=msg_send![&*sh.drawer_resize,mouseUp:&*up];
 ok &= expect((sh.history_drawer.frame().size.width-600.0).abs()<0.5 && sh.drawer_resize_mask.shown().is_none(), "松手才变窄到 600，红蒙版收走");
 sh.set_drawer_width_live(drawer::Drawer::History, 200.0);
 ok &= expect((sh.history_drawer.frame().size.width-320.0).abs()<0.5, "历史抽屉最小 320");

 sh.show_drawer(drawer::Drawer::Bookmarks);
 sh.set_drawer_width_live(drawer::Drawer::Bookmarks, 380.0);
 ok &= expect((sh.bookmarks_drawer.frame().size.width-380.0).abs()<0.5, "收藏抽屉可独立设为 380");
 ok &= expect((sh.history_drawer.frame().size.width-320.0).abs()<0.5, "历史抽屉宽度不受影响");

 sh.show_drawer(drawer::Drawer::Settings);
 sh.set_drawer_width_live(drawer::Drawer::Settings, 300.0);
 ok &= expect((sh.settings_drawer.frame().size.width-440.0).abs()<0.5, "设置抽屉最小 440");
 sh.set_drawer_width_live(drawer::Drawer::Settings, 700.0);
 ok &= expect((sh.settings_drawer.frame().size.width-700.0).abs()<0.5, "设置抽屉可加宽");
 let (fw,cards,_)=settings::debug_layout();
 ok &= expect((fw-700.0).abs()<0.5 && cards.iter().all(|w|(*w-660.0).abs()<0.5), "设置表单/卡片随抽屉拉宽（无右侧空白）");
 let (_,_,m)=settings::debug_layout();
 let aligned=["engine","homepage","ua","adblock_subs"].iter().all(|n| m.iter().find(|v|v.0==*n).map(|v|(v.2-14.0).abs()<0.5).unwrap_or(false));
 ok &= expect(aligned, "拉宽后控件列右缘依然对齐");

 sh.show_drawer(drawer::Drawer::Downloads);
 sh.set_drawer_width_live(drawer::Drawer::Downloads, 560.0);
 ok &= expect((sh.download_drawer.frame().size.width-560.0).abs()<0.5, "下载抽屉可独立设宽");

 sh.show_drawer(drawer::Drawer::Stats);
 sh.set_drawer_width_live(drawer::Drawer::Stats, 3000.0);
 ok &= expect((sh.stats_drawer.frame().size.width-(win_w-160.0)).abs()<0.5, "超宽时收敛到「窗口宽-160」");

 sh.save_drawer_widths();
 let p=lite_core::prefs::Prefs::load();
 ok &= expect(p.drawer_history_w==320 && p.drawer_bookmarks_w==380 && p.drawer_settings_w==700 && p.drawer_downloads_w==560 && p.drawer_stats_w==(win_w as i32-160), "五个抽屉宽度已持久化");

 if ok { println!("✅ 抽屉宽度自检通过"); std::process::exit(0); }
 println!("❌ 抽屉宽度自检失败"); std::process::exit(1);
});}
