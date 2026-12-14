//! 首次启动自检：没有用户规则缓存时，直接用随包分发的完整规则转换并编译（不上屏）。
//!
//!   cargo run -p shell-macos --example adblock_bundle_selftest
//!
//! 通过标准：规则条数 > 10 万（四个官方订阅转换后的规模）。拦截链路本身由
//! adblock_selftest 覆盖（官方规则不匹配本地 127.0.0.1 的测试脚本）。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/cookies.rs"]
mod cookies;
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
use objc2_foundation::NSString;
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
        pump(0.05);
    }
    f()
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 临时 HOME，且**不放任何规则缓存**：模拟新用户第一次启动
        let root = std::env::temp_dir().join(format!("lite-adblock-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.adblock_enabled = true;
            p.save();
        }

        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }

        // 包内规则转换（约 1 秒）+ 分块编译（约 3 秒）
        let ready = wait_until(&sh, 40.0, || adblock::status().0 > 100_000);
        let (count, _updated, error, _running) = adblock::status();
        if let Some(e) = &error {
            println!("  错误: {e}");
        }
        if ready {
            println!("✅ 首次启动自检通过：随包分发的规则已加载（{count} 条）");
            std::process::exit(0);
        } else {
            println!("❌ 首次启动自检失败：规则没有加载（{count} 条）");
            std::process::exit(1);
        }
    });
}
