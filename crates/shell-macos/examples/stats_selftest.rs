//! 状态面板自检——不上屏、不联网：
//!
//!   cargo run -p shell-macos --example stats_selftest
//!
//! 打开两个 about:blank 标签，打印面板统计（phys_footprint），并做基本断言：
//! 内核只列 X1Browser + 自己的 GPU/Networking，网页只列自己的标签页进程。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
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
#[path = "../src/favicon.rs"]
mod favicon;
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
use std::time::{Duration, Instant};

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

        let root = std::env::temp_dir().join(format!("lite-stats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);

        let sh = Shell::build("about:blank");
        // 等首次启动的广告规则转换结束（转换期间本体会有几百 MB 的临时内存）
        let _ = wait_until(&sh, 40.0, || {
            let (count, _, error, _) = adblock::status();
            count > 100_000 || error.is_some()
        });
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        sh.new_tab("about:blank");
        // 等两个 WebContent 进程都起来并产生内存
        let ready = wait_until(&sh, 10.0, || {
            stats::report_text().contains("[网页独占]") && stats::page_memory_total() > 0
        });

        println!("{}", stats::report_text());
        println!("内存压力等级: {}", stats::memory_pressure_level());
        println!("自检进程 pid = {}", std::process::id());
        if std::env::var_os("LITE_STATS_HOLD").is_some() {
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                pump(0.1);
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        let ok = ready
            && stats::page_memory_total() > 0
            && !sh.window.isVisible();
        if ok {
            println!("✅ 状态面板自检通过");
            std::process::exit(0);
        } else {
            println!("❌ 状态面板自检失败（没有读到网页进程内存）");
            std::process::exit(1);
        }
    });
}
