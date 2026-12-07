//! 状态面板自检——不上屏、不联网：
//!
//!   cargo run -p shell-macos --example stats_selftest
//!   LITE_STATS_PREVIEW=1 cargo run -p shell-macos --example stats_selftest
//!
//! 打开两个 about:blank 标签，打印面板统计（phys_footprint），并验证打开立即、
//! 关闭十秒低频采样且零重绘、重开立即，以及临时 HOME 中无状态历史落盘。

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
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

fn file_fingerprint(
    root: &std::path::Path,
) -> std::collections::BTreeMap<std::path::PathBuf, (u64, SystemTime)> {
    fn visit(
        dir: &std::path::Path,
        root: &std::path::Path,
        out: &mut std::collections::BTreeMap<std::path::PathBuf, (u64, SystemTime)>,
    ) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                visit(&path, root, out);
            } else if kind.is_file() {
                let metadata = entry.metadata().unwrap();
                out.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    (metadata.len(), metadata.modified().unwrap_or(UNIX_EPOCH)),
                );
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    visit(root, root, &mut out);
    out
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        #[cfg(debug_assertions)]
        if std::env::var("LITE_STATS_PREVIEW").ok().as_deref() == Some("1") {
            stats::render_preview();
            return;
        }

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
            stats::report_text().contains("[网页]") && stats::page_memory_total() > 0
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

        let processes_complete =
            ready && !stats::report_text().contains("[读取失败]") && stats::page_memory_total() > 0;
        if !processes_complete {
            println!("❌ 进程读取不完整");
            std::process::exit(1);
        }

        let files_before = file_fingerprint(&root);
        let (before_samples, before_redraws) = stats::debug_counters();
        sh.stats_drawer.setHidden(false);
        stats::refresh_data();
        let (open_samples, open_redraws) = stats::debug_counters();
        assert_eq!(
            open_samples,
            before_samples + 1,
            "进程读取不完整：打开必须立即追加有效样本"
        );
        assert_eq!(open_redraws, before_redraws + 1, "打开必须重绘一次");
        println!(
            "打开立即采样: 样本 {} -> {}，重绘 {} -> {}",
            before_samples, open_samples, before_redraws, open_redraws
        );

        sh.stats_drawer.setHidden(true);
        let (hidden_samples, hidden_redraws) = stats::debug_counters();
        let hidden_until = Instant::now() + Duration::from_secs(11);
        while Instant::now() < hidden_until {
            sh.poll_current();
            pump(0.05);
        }
        let (after_samples, after_redraws) = stats::debug_counters();
        assert!(
            after_samples >= hidden_samples + 1,
            "进程读取不完整：关闭后十秒仍记录总量"
        );
        assert_eq!(after_redraws, hidden_redraws, "关闭后不得重绘");
        println!(
            "关闭 11 秒: 样本 {} -> {}，重绘 {} -> {}",
            hidden_samples, after_samples, hidden_redraws, after_redraws
        );

        sh.stats_drawer.setHidden(false);
        stats::refresh_data();
        let (reopened_samples, _) = stats::debug_counters();
        assert_eq!(
            reopened_samples,
            after_samples + 1,
            "进程读取不完整：重开不等待下一秒"
        );
        println!(
            "重开立即采样: 样本 {} -> {}",
            after_samples, reopened_samples
        );

        sh.stats_drawer.setHidden(true);
        sh.debug_suspend_current_tab();
        assert!(
            sh.current_tab()
                .and_then(|tab| tab.webview())
                .is_none(),
            "回归必须真实制造当前标签无 WebView"
        );
        let (no_webview_samples, no_webview_redraws) = stats::debug_counters();
        let no_webview_until = Instant::now() + Duration::from_secs(11);
        while Instant::now() < no_webview_until {
            sh.poll_current();
            pump(0.05);
        }
        let (after_no_webview_samples, after_no_webview_redraws) = stats::debug_counters();
        assert!(
            after_no_webview_samples >= no_webview_samples + 1,
            "当前标签无 WebView 时，后台十秒仍必须记录总量"
        );
        assert_eq!(
            after_no_webview_redraws, no_webview_redraws,
            "当前标签无 WebView 时，后台采样不得重绘"
        );
        println!(
            "无 WebView 关闭 11 秒: 样本 {} -> {}，重绘 {} -> {}",
            no_webview_samples,
            after_no_webview_samples,
            no_webview_redraws,
            after_no_webview_redraws
        );

        let files_after = file_fingerprint(&root);
        let files_unchanged = files_after == files_before;
        assert_eq!(files_after, files_before, "状态采样不得创建或修改历史文件");
        sh.stats_drawer.setHidden(true);
        assert!(!sh.window.isVisible());

        let ok = ready && processes_complete && files_unchanged && !sh.window.isVisible();
        if ok {
            println!("无状态历史落盘");
            println!("✅ 状态面板自检通过");
            std::process::exit(0);
        } else {
            println!("❌ 状态面板自检失败（进程读取或调度检查失败）");
            std::process::exit(1);
        }
    });
}
