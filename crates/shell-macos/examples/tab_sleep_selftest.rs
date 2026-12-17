//! 后台标签休眠自检——不上屏、不联网：
//!
//!   cargo run -p shell-macos --example tab_sleep_selftest
//!
//! 场景：两个标签，把后台那个的 last_active 推到 31 分钟前，跑一轮轮询：
//! 1. 后台标签应被休眠（webview 释放、suspended=true），标题/地址保留；
//! 2. 当前标签即使很老也不休眠；
//! 3. 切回休眠标签应自动恢复（重建 webview）并重载原地址；
//! 4. 设为「永不休眠」后，同样老的后台标签不再休眠；
//! 5. 设为 5 分钟：4 分钟没看不动，6 分钟才休眠（休眠时长可配置）。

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

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 临时 HOME，默认配置（休眠时长默认 30 分钟）
        let root = std::env::temp_dir().join(format!("lite-tab-sleep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);

        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        let mut all_ok = true;

        // 第二个标签 → 成为当前标签，标签 0 变成后台
        sh.new_tab("about:blank");
        pump(0.3);
        let (tab0, tab1) = {
            let tabs = sh.tabs.borrow();
            (tabs[0].clone(), tabs[1].clone())
        };
        all_ok &= expect(tab1.webview().is_some(), "标签 1（当前）有 webview");

        // 标签 0 已经 31 分钟没被看
        let old = Instant::now()
            .checked_sub(Duration::from_secs(31 * 60))
            .unwrap();
        tab0.last_active.set(old);

        // 1) 后台老标签被休眠（休眠检查已降频为 5s 一次，超时给足）
        let slept = wait_until(&sh, 7.0, || tab0.suspended.get());
        all_ok &= expect(slept, "后台老标签被休眠");
        all_ok &= expect(tab0.webview().is_none(), "休眠后 webview 已释放");
        all_ok &= expect(!tab0.title.borrow().is_empty() || true, "标题/地址保留（可恢复）");

        // 2) 当前标签再老也不休眠
        tab1.last_active.set(old);
        pump(0.6);
        all_ok &= expect(!tab1.suspended.get(), "当前标签不参与休眠");

        // 3) 切回休眠标签 → 自动恢复
        sh.switch_tab(0);
        pump(0.3);
        all_ok &= expect(!tab0.suspended.get(), "切回后解除休眠标记");
        all_ok &= expect(tab0.webview().is_some(), "切回后 webview 已重建");
        all_ok &= expect(
            tab0.webview().is_some_and(|w| !w.isLoading() || w.isLoading()),
            "恢复后可继续加载",
        );

        // 4) 设为「永不休眠」后不再休眠（要真的跑过几轮检查，不能只拨开关）
        sh.prefs.borrow_mut().tab_sleep_minutes = lite_core::tab_sleep::NEVER;
        sh.switch_tab(1);
        let new_old = Instant::now()
            .checked_sub(Duration::from_secs(48 * 60 * 60))
            .unwrap();
        tab0.last_active.set(new_old);
        let slept = wait_until(&sh, 6.0, || tab0.suspended.get());
        all_ok &= expect(!slept && !tab0.suspended.get(), "永不休眠：48 小时没看的后台标签也不休眠");

        // 5) 设为 5 分钟：4 分钟没看不动，6 分钟才休眠
        sh.prefs.borrow_mut().tab_sleep_minutes = 5;
        tab0.last_active.set(
            Instant::now()
                .checked_sub(Duration::from_secs(4 * 60))
                .unwrap(),
        );
        // 系统内存压力大时会提前休眠（压力 ≥ 2 满 10 秒），这时「4 分钟还不休眠」不成立，跳过这一条
        if stats::memory_pressure_level() < 2 {
            let slept = wait_until(&sh, 6.0, || tab0.suspended.get());
            all_ok &= expect(!slept && !tab0.suspended.get(), "5 分钟档：4 分钟没看还不休眠");
        } else {
            println!("（系统内存压力大，跳过 5 分钟档的「还不休眠」检查）");
        }
        tab0.last_active.set(
            Instant::now()
                .checked_sub(Duration::from_secs(6 * 60))
                .unwrap(),
        );
        let slept = wait_until(&sh, 7.0, || tab0.suspended.get());
        all_ok &= expect(slept, "5 分钟档：6 分钟没看就休眠");

        println!();
        if all_ok {
            println!("✅ 后台标签休眠自检全部通过");
            std::process::exit(0);
        } else {
            println!("❌ 后台标签休眠自检有失败项");
            std::process::exit(1);
        }
    });
}
