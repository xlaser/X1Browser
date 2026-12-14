//! 状态面板自检——不上屏、不联网：
//!
//!   cargo run -p shell-macos --example stats_selftest
//!   LITE_STATS_PREVIEW=1 cargo run -p shell-macos --example stats_selftest
//!
//! 打开两个 about:blank 标签，打印面板统计（phys_footprint），并验证：
//! 启动后先等后台采样再经真实入口打开抽屉、各区段按最新快照排版并整幅重绘、
//! 可见 2 秒采样、关闭十秒低频采样且任何区段都不重绘、重开立即、
//! 三档切换只重绘总览与趋势、切换排序不采样、进程内容变化后重绘进程区，
//! 以及临时 HOME 中无状态历史落盘（文件指纹覆盖以上全部路径）。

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

        // 真实启动路径：用户不会在启动十秒内打开状态抽屉，首次打开前后台已有样本。
        // 此前内容视图是按「没有快照」排的版，打开时必须按真实行数重排。
        let sampled_while_hidden = wait_until(&sh, 15.0, || stats::debug_counters().0 >= 1);
        assert!(sampled_while_hidden, "关闭状态下十秒内必须完成首次后台采样");
        println!("打开前后台采样: 样本数 {}", stats::debug_counters().0);

        let files_before = file_fingerprint(&root);
        let (before_samples, before_redraws) = stats::debug_counters();
        let sections_closed = stats::debug_redraw_sections();
        // 与用户点击工具栏按钮走同一个入口，而不是直接改隐藏标记。
        sh.toggle_drawer(drawer::Drawer::Stats);
        assert!(!sh.stats_drawer.isHidden(), "打开后状态抽屉必须可见");
        let (open_samples, open_redraws) = stats::debug_counters();
        assert_eq!(
            open_samples,
            before_samples + 1,
            "进程读取不完整：打开必须立即追加有效样本"
        );
        assert_eq!(open_redraws, before_redraws + 1, "打开必须重绘一次");
        let sections_at_open = stats::debug_redraw_sections();
        assert!(
            stats::debug_sections_match_layout(),
            "首次打开后各区段必须按最新快照排版"
        );
        // 打开是整幅重绘：关闭期间画面可能落后于最后一次采样。
        assert_eq!(
            sections_at_open.1,
            sections_closed.1 + 1,
            "打开必须重绘构成区"
        );
        assert_eq!(
            sections_at_open.2,
            sections_closed.2 + 1,
            "打开必须重绘进程区"
        );
        println!(
            "打开立即采样: 样本 {} -> {}，重绘 {} -> {}",
            before_samples, open_samples, before_redraws, open_redraws
        );
        println!(
            "  分区重绘（总览+趋势, 构成, 进程）: {:?}",
            sections_at_open
        );

        // 三档连续切换：不采样，只重绘总览和趋势。
        let switched_at = stats::debug_counters();
        let mut sections = sections_at_open;
        for range in [
            stats::TrendRange::ThreeMinutes,
            stats::TrendRange::FiveMinutes,
            stats::TrendRange::OneMinute,
        ] {
            stats::set_trend_range(range);
            let next = stats::debug_redraw_sections();
            assert_eq!(next.1, sections.1, "切换档位不得重绘构成区");
            assert_eq!(next.2, sections.2, "切换档位不得重绘进程区");
            assert_eq!(next.0, sections.0 + 1, "切换档位必须重绘总览和趋势");
            sections = next;
        }
        assert_eq!(stats::debug_counters(), switched_at, "切换档位不得触发采样");
        // 重复点击当前档位不产生任何重绘。
        stats::set_trend_range(stats::TrendRange::OneMinute);
        assert_eq!(stats::debug_redraw_sections(), sections);
        println!(
            "三档切换 3 次: 总览+趋势 {} -> {}，构成 {}，进程 {}",
            sections_at_open.0, sections.0, sections.1, sections.2
        );

        // 切换排序：不采样，行数与布局不变，并且每次都请求重绘进程区。
        let before_sort = stats::debug_counters();
        let requests = stats::debug_process_redraw_requests();
        for (index, sort) in [
            stats::ProcessSort::BY_NAME,
            stats::ProcessSort::BY_NAME.flipped(),
            stats::ProcessSort::BY_MEMORY,
        ]
        .into_iter()
        .enumerate()
        {
            stats::set_sort(sort);
            assert_eq!(stats::debug_counters(), before_sort, "切换排序不得触发采样");
            assert_eq!(
                stats::debug_process_redraw_requests(),
                requests + index as u64 + 1,
                "切换排序必须请求重绘进程区"
            );
            assert!(
                stats::debug_sections_match_layout(),
                "切换排序后各区段排版必须一致"
            );
        }
        // 排序没变就不必重绘。
        stats::set_sort(stats::ProcessSort::BY_MEMORY);
        assert_eq!(
            stats::debug_process_redraw_requests(),
            requests + 3,
            "排序未变化时不得请求重绘"
        );
        println!("切换排序 3 次: 不采样，排版不变，每次都请求重绘进程区");

        // 可见采样间隔为 2 秒：打开采样后 1.5 秒内不得再采样，之后必须采到。
        let quiet_until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < quiet_until {
            sh.poll_current();
            pump(0.05);
        }
        assert_eq!(
            stats::debug_counters().0,
            open_samples,
            "可见采样不得早于 2 秒"
        );
        assert!(
            wait_until(&sh, 4.0, || stats::debug_counters().0 > open_samples),
            "可见时 2 秒后必须采样"
        );
        let (visible_samples, visible_redraws) = stats::debug_counters();
        let after_tick = stats::debug_redraw_sections();
        assert_eq!(visible_redraws, open_redraws + 1);
        assert_eq!(after_tick.0, sections.0 + 1, "每次可见采样重绘总览和趋势");
        println!(
            "可见 2 秒采样: 样本 {} -> {}，重绘 {} -> {}，分区 {:?} -> {:?}",
            open_samples, visible_samples, open_redraws, visible_redraws, sections, after_tick
        );

        // 休眠当前标签让进程列表确定发生变化：下一次可见采样必须重绘进程区。
        sh.debug_suspend_current_tab();
        let process_changed =
            wait_until(&sh, 6.0, || stats::debug_redraw_sections().2 > after_tick.2);
        assert!(process_changed, "进程内容变化后必须重绘进程区");
        let after_change = stats::debug_redraw_sections();
        let after_change_counters = stats::debug_counters();
        println!(
            "休眠标签后: 样本 {} -> {}，重绘 {} -> {}，分区 {:?} -> {:?}（环境自然波动时构成区也会重绘）",
            visible_samples,
            after_change_counters.0,
            visible_redraws,
            after_change_counters.1,
            after_tick,
            after_change
        );
        sh.switch_tab(0);

        sh.hide_drawer(drawer::Drawer::Stats);
        let (hidden_samples, hidden_redraws) = stats::debug_counters();
        let hidden_sections = stats::debug_redraw_sections();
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
        assert_eq!(
            stats::debug_redraw_sections(),
            hidden_sections,
            "关闭后任何区段都不得重绘"
        );
        println!(
            "关闭 11 秒: 样本 {} -> {}，重绘 {} -> {}",
            hidden_samples, after_samples, hidden_redraws, after_redraws
        );

        sh.show_drawer(drawer::Drawer::Stats);
        assert!(!sh.stats_drawer.isHidden(), "重开后状态抽屉必须可见");
        let (reopened_samples, reopened_redraws) = stats::debug_counters();
        assert_eq!(
            reopened_samples,
            after_samples + 1,
            "进程读取不完整：重开不等待下一个 2 秒周期"
        );
        assert_eq!(reopened_redraws, after_redraws + 1, "重开必须重绘一次");
        assert!(
            stats::debug_sections_match_layout(),
            "重开后各区段必须按最新快照排版"
        );
        let sections_at_reopen = stats::debug_redraw_sections();
        assert_eq!(
            sections_at_reopen.1,
            hidden_sections.1 + 1,
            "重开必须重绘构成区"
        );
        assert_eq!(
            sections_at_reopen.2,
            hidden_sections.2 + 1,
            "重开必须重绘进程区"
        );
        println!(
            "重开立即采样: 样本 {} -> {}，重绘 {} -> {}",
            after_samples, reopened_samples, after_redraws, reopened_redraws
        );

        sh.hide_drawer(drawer::Drawer::Stats);
        sh.debug_suspend_current_tab();
        assert!(
            sh.current_tab()
                .and_then(|tab| tab.webview())
                .is_none(),
            "回归必须真实制造当前标签无 WebView"
        );
        let (no_webview_samples, no_webview_redraws) = stats::debug_counters();
        let no_webview_sections = stats::debug_redraw_sections();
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
        assert_eq!(
            stats::debug_redraw_sections(),
            no_webview_sections,
            "当前标签无 WebView 时，后台采样不得重绘任何区段"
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
        sh.hide_drawer(drawer::Drawer::Stats);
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
