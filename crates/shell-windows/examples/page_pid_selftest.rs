//! 页面进程归属自检（不上屏；只连本机回环上本次运行自己起的服务器）：
//!
//!   cargo run -p shell-windows --example page_pid_selftest
//!
//! 状态面板里页面进程显示的是它渲染的那个标签的标题。WebView2 不公开这层对应关系，
//! 面板靠一次探测自己查（见 stats::pids）。这里验证：
//! - 抽屉没打开时不去查，页面进程按编号列；
//! - 打开抽屉后查出来：两个标签各自的页面进程行显示各自的标题，编号对得上真实存在的页面进程；
//! - 两个标签换各自的地址互相跳过去之后（页面进程会换），行标题跟着对到新的进程上。

mod support;

use shell_windows::drawer::Drawer;
use shell_windows::shell;
use shell_windows::stats::{self, pid_testing};
use shell_windows::window::testing as ui;
use support::check;

/// 标签的地址和标题都对上、加载完
fn loaded(url: &str, title: &str) -> bool {
    shell::testing::current().is_some_and(|c| c.url == url && c.title == title && !c.loading)
}

/// 当前标签是第几个
fn index() -> usize {
    shell::testing::current_index()
}

fn main() {
    support::init();
    let site = support::site(&[
        ("/a", "<!doctype html><html><head><title>pid a</title></head><body>a</body></html>"),
        ("/b", "<!doctype html><html><head><title>pid b</title></head><body>b</body></html>"),
    ]);
    let (a, b) = (format!("{site}/a"), format!("{site}/b"));
    check(ui::hidden_window(Some(a.clone())), "建窗口，第一个标签开在回环站点上");
    support::wait(15_000, "第一个标签加载完", || loaded(&a, "pid a"));
    shell::open_url(&b, true);
    support::wait(15_000, "第二个标签加载完", || loaded(&b, "pid b"));
    support::wait(15_000, "页面进程读得到内存", || {
        stats::report_text().contains("[网页]") && stats::page_memory_total() > 0
    });

    // 抽屉关着：不去查，行按编号列
    let report = stats::report_text();
    check(
        report.lines().filter(|line| line.starts_with("  页面进程 ")).count() >= 2 && !pid_testing::probing(),
        "抽屉没打开：页面进程按编号列，也没有在探测",
    );

    shell::toggle_drawer(Drawer::Stats);
    check(shell::visible_drawer() == Some(Drawer::Stats), "打开后状态抽屉显示着");
    let mapped = support::wait(20_000, "打开抽屉后页面进程对上了标签", || {
        let report = stats::report_text();
        report.lines().any(|line| line.contains("pid a") && line.contains("(pid "))
            && report.lines().any(|line| line.contains("pid b") && line.contains("(pid "))
    });
    let report = stats::report_text();
    eprintln!("{}", report.trim_end());
    check(mapped, "两个标签的页面进程行显示各自的标题");
    for (id, data) in pid_testing::trace_data() {
        let marks = data.matches("x1b.page.").count();
        let processes: Vec<u32> = {
            let mut out = Vec::new();
            let mut at = 0;
            while let Some(found) = data[at..].find("\"process_name\"") {
                let start = at + found;
                if let Some(pid_at) = data[start..].find("\"pid\":") {
                    let rest = &data[start + pid_at + 6..];
                    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                    if let Ok(pid) = digits.parse() {
                        out.push(pid);
                    }
                }
                at = start + 16;
            }
            out
        };
        eprintln!("标签 {id}：{} 字节的追踪数据，标记名出现 {marks} 次，进程：{processes:?}", data.len());
    }

    // 每个活着的标签都查到了编号，而且这些编号都是列表里真实存在的页面进程
    let listed: Vec<u32> = report
        .lines()
        .filter(|line| line.contains("(pid "))
        .filter_map(|line| line.split("(pid ").nth(1).and_then(|rest| rest.trim_end_matches(')').parse().ok()))
        .collect();
    let pids = pid_testing::tab_pids();
    eprintln!("标签 → 页面进程：{pids:?}；列表里的进程：{listed:?}");
    check(pids.len() == 2 && pids.iter().all(|pid| pid.is_some_and(|pid| listed.contains(&pid))), "查到的编号都是真实存在的进程");

    // 两个标签互换地址（当前在第二个标签）：跨文档导航，页面进程可能换，标题和编号要跟着对
    shell::open_url(&a, false);
    support::wait(15_000, "第二个标签换成 a", || loaded(&a, "pid a"));
    shell::testing::switch_tab(0);
    support::wait(15_000, "切到第一个标签", || index() == 0);
    shell::open_url(&b, false);
    support::wait(15_000, "第一个标签换成 b", || loaded(&b, "pid b"));
    let remapped = support::wait(20_000, "换了地址之后行标题还是对得上", || {
        let report = stats::report_text();
        report.lines().any(|line| line.contains("pid a") && line.contains("(pid "))
            && report.lines().any(|line| line.contains("pid b") && line.contains("(pid "))
    });
    check(remapped, "换了地址之后行标题还是对得上");

    support::finish();
}
