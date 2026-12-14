//! 新建标签焦点自检（不上屏）：
//!   cargo run -p shell-macos --example newtab_focus_selftest
//! 验证：显式新建标签（加号 / Cmd+T 走的 new_tab_focused）后焦点落地址栏
//! 可直接输入；普通 new_tab（收藏/历史/链接开新标签）不抢焦点；
//! 「自动切换新标签」关闭时新标签在后台、也不抢焦点。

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
use objc2_app_kit::{NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_foundation::{NSPoint, NSString};
use shell::Shell;
use std::rc::Rc;

fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn pump(seconds: f64) { unsafe {
    let rl: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
    let mode = NSString::from_str("kCFRunLoopDefaultMode");
    let until: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
    let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*mode, beforeDate: &*until];
}}
fn editing(sh: &Rc<Shell>) -> bool { sh.entry.currentEditor().is_some() }
fn end_edit(sh: &Rc<Shell>) { let _ = sh.window.makeFirstResponder(None); }

/// 合成左键按下+抬起（不上屏窗口不派发鼠标事件，手动驱动；先走窗口入口切活动窗）
fn click(sh: &Rc<Shell>, x: f64, y: f64) { unsafe {
    let wp = sh.tabbar.convertPoint_toView(NSPoint::new(x, y), None);
    let win = sh.window.windowNumber();
    let down = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown, wp, NSEventModifierFlags::empty(), 0.0, win, None, 1, 1, 0.0).unwrap();
    let _: () = msg_send![&*sh.window, sendEvent: &*down];
    let _: () = msg_send![&*sh.tabbar, mouseDown: &*down];
    let up = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseUp, wp, NSEventModifierFlags::empty(), 0.0, win, None, 1, 1, 0.0).unwrap();
    let _: () = msg_send![&*sh.tabbar, mouseUp: &*up];
}}

fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
    let mtm = MainThreadMarker::new().unwrap();
    objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let root = std::env::temp_dir().join(format!("lite-newtab-focus-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
    std::env::set_var("HOME", &root);
    { let mut p = lite_core::prefs::Prefs::default(); p.cache_backend = "memory".into(); p.adblock_enabled = false; p.history_enabled = false; p.persist_cookies = false; p.auto_switch_new_tab = true; p.save(); }
    let sh = Shell::build("about:blank");
    let mut ok = true;

    // 1) 显式新建（Cmd+T 同路径）：切到前台 + 焦点落地址栏
    sh.new_tab_focused("about:blank");
    pump(0.05);
    ok &= expect(sh.current.get() == 1, "新标签切到前台");
    ok &= expect(editing(&sh), "新建后地址栏进入编辑状态（可直接输入）");

    // 编辑中输入不被轮询覆盖
    sh.entry.setStringValue(&NSString::from_str("example.com"));
    for _ in 0..5 { sh.poll_current(); }
    ok &= expect(sh.entry.stringValue().to_string() == "example.com", "聚焦输入后轮询不覆盖");
    end_edit(&sh);

    // 2) 普通 new_tab（收藏/历史/链接开新标签）：不抢焦点
    sh.new_tab("about:blank");
    pump(0.05);
    ok &= expect(sh.current.get() == 2, "普通新标签也切前台（自动切换开）");
    ok &= expect(!editing(&sh), "普通 new_tab 不抢地址栏焦点");

    // 3) 加号按钮真实点击路径：命中 Plus → new_tab_focused
    let (w, visible, overflow, _sc) = sh.tabbar.debug_tab_layout();
    // plus_x = TAB_START + visible*w +（溢出时 chevron 宽 28）
    let plus_x = tabbar::TAB_START + visible as f64 * w + if overflow { 28.0 } else { 0.0 };
    let n_before = sh.tabs.borrow().len();
    click(&sh, plus_x + 10.0, tabbar::TABBAR_H / 2.0);
    pump(0.05);
    ok &= expect(sh.tabs.borrow().len() == n_before + 1, "点加号新建了一个标签");
    ok &= expect(sh.current.get() == n_before, "加号新标签切到前台");
    ok &= expect(editing(&sh), "点加号后焦点落地址栏");
    end_edit(&sh);

    // 4) 关闭「自动切换新标签」：新标签在后台，不抢焦点
    sh.prefs.borrow_mut().auto_switch_new_tab = false;
    let cur = sh.current.get();
    sh.new_tab_focused("about:blank");
    pump(0.05);
    ok &= expect(sh.current.get() == cur, "后台新标签不切换当前标签");
    ok &= expect(!editing(&sh), "后台新标签不抢地址栏焦点");

    println!("{}", if ok { "newtab_focus_selftest: ✅ 新建标签焦点自检全部通过" } else { "newtab_focus_selftest: ❌ 有失败项" });
    std::process::exit(if ok { 0 } else { 1 });
})}