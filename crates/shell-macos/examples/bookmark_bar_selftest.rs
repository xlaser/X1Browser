//! 收藏栏自动展开/收起自检（不上屏）：
//!   cargo run -p shell-macos --example bookmark_bar_selftest
//!
//! 覆盖：鼠标进地址栏 → 滑出；停留在收藏栏 → 一直显示；
//! 离开到网页 → 2 秒后滑回收起；关掉开关后不再展开。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/cookies.rs"]
mod cookies;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/history_panel.rs"]
mod history_panel;
#[path = "../src/hover.rs"]
mod hover;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/site_list_editor.rs"]
mod site_list_editor;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::rc::Retained;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::{NSPoint, NSString};
use shell::Shell;
use std::rc::Rc;
use std::time::Instant;

fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < timeout {
        sh.poll_current();
        if f() {
            return true;
        }
        pump(0.03);
    }
    f()
}

fn height(sh: &Shell) -> f64 {
    sh.bm_container.frame().size.height
}

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let root = std::env::temp_dir().join(format!("lite-bmbar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.bookmark_bar_visible = true;
            p.save();
        }

        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        let content = sh.window.contentView().expect("content view");
        let mut all_ok = true;
        all_ok &= expect(height(&sh) < 0.5, "初始状态收藏栏收起");

        // 地址栏中心 → 窗口坐标
        let ef = sh.entry.frame();
        let addr_root = NSPoint::new(ef.origin.x + ef.size.width / 2.0, ef.origin.y + ef.size.height / 2.0);
        let addr_win = content.convertPoint_toView(addr_root, None);
        sh.note_mouse_position(addr_win);
        let shown = wait_until(&sh, 2.0, || height(&sh) > 27.0);
        all_ok &= expect(shown, "鼠标进入地址栏 → 收藏栏滑出");

        // 鼠标移到收藏栏区域内 → 一直显示（超过 2 秒也不收）
        let bar = sh.bm_container.frame();
        let bar_root = NSPoint::new(bar.size.width / 2.0, bar.origin.y + 10.0);
        let bar_win = content.convertPoint_toView(bar_root, None);
        sh.note_mouse_position(bar_win);
        pump(2.5);
        all_ok &= expect(height(&sh) > 27.0, "停留在收藏栏 → 保持展开");

        // 移到网页区 → 2 秒后滑回收起
        let page_root = NSPoint::new(content.bounds().size.width / 2.0, 500.0);
        let page_win = content.convertPoint_toView(page_root, None);
        sh.note_mouse_position(page_win);
        pump(0.2);
        all_ok &= expect(height(&sh) > 27.0, "离开后 0.5 秒内仍保持显示");
        let hidden = wait_until(&sh, 6.0, || height(&sh) < 0.5);
        all_ok &= expect(hidden, "离开网页区 0.5 秒后滑回收起");

        // 关闭开关后不再展开
        sh.prefs.borrow_mut().bookmark_bar_visible = false;
        sh.note_mouse_position(addr_win);
        pump(0.6);
        all_ok &= expect(height(&sh) < 0.5, "关闭收藏栏开关后不再展开");

        // ---- 常显模式（显示收藏栏 + 关自动隐藏）----
        {
            let mut p = sh.prefs.borrow_mut();
            p.bookmark_bar_visible = true;
            p.bookmark_bar_auto_hide = false;
        }
        sh.apply_layout();
        all_ok &= expect((height(&sh) - 28.0).abs() < 0.5 && !sh.bm_container.isHidden(), "常显：收藏栏始终展开");
        let pinned_content_y = sh.content.frame().origin.y;
        // 常显时页面下移 28，收藏栏不遮挡内容
        let auto_content_y = {
            sh.prefs.borrow_mut().bookmark_bar_auto_hide = true;
            sh.apply_layout();
            sh.content.frame().origin.y
        };
        all_ok &= expect((pinned_content_y - auto_content_y - 28.0).abs() < 0.5, "常显时内容区下移，收藏栏不遮挡页面");
        // 常显：鼠标移到网页、等 2 秒也不收起
        sh.prefs.borrow_mut().bookmark_bar_auto_hide = false;
        sh.apply_layout();
        sh.note_mouse_position(page_win);
        pump(2.0);
        all_ok &= expect((height(&sh) - 28.0).abs() < 0.5, "常显：离开地址栏也不收起");
        // 切回自动隐藏：恢复离开收起
        sh.prefs.borrow_mut().bookmark_bar_auto_hide = true;
        sh.apply_layout();
        sh.note_mouse_position(page_win);
        let hidden_again = wait_until(&sh, 6.0, || height(&sh) < 0.5);
        all_ok &= expect(hidden_again, "切回自动隐藏后恢复离开收起");
        sh.prefs.borrow_mut().bookmark_bar_visible = false;
        sh.apply_layout();

        println!();
        if all_ok {
            println!("✅ 收藏栏自动展开/收起自检全部通过");
            std::process::exit(0);
        } else {
            println!("❌ 收藏栏自动展开/收起自检有失败项");
            std::process::exit(1);
        }
    });
}
