//! 状态面板自检（不上屏；只连本机回环上本次运行自己起的服务器）：
//!
//!   cargo run -p shell-windows --example stats_drawer_selftest
//!
//! 和 macOS 版的 stats_selftest 用例一一对应。开两个标签，打印进程统计，验证：
//! 启动后先等后台采样、再经真实入口打开抽屉：各区段按最新快照排版并整幅重绘；
//! 三档切换、排序切换不采样，只重绘该重绘的区段（这边走真实的鼠标消息）；
//! 可见 2 秒采样、进程列表变了重绘进程区、关闭十秒低频采样且任何区段都不重绘、重开立即；
//! 以及自检的数据目录里没有状态历史落盘（页面引擎自己的数据目录不算）。

mod support;

use shell_windows::drawer::{Drawer, HEADER_H};
use shell_windows::overlay::testing as ov;
use shell_windows::shell;
use shell_windows::stats::{self, testing as view, ProcessFilter, ProcessSortKey, TrendRange};
use shell_windows::window::testing as ui;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use support::check;

/// 时间档位的名字
fn label(range: TrendRange) -> &'static str {
    match range {
        TrendRange::OneMinute => "1 分钟",
        TrendRange::ThreeMinutes => "3 分钟",
        TrendRange::FiveMinutes => "5 分钟",
    }
}

/// 当前标签的地址对、标题对、加载完
fn loaded(url: &str, title: &str) -> bool {
    shell::testing::current().is_some_and(|c| c.url == url && c.title == title && !c.loading)
}

/// 浏览器自己那份数据（数据目录下的 X1Browser）的文件指纹：路径 → (大小, 修改时间)。
/// 页面引擎的数据目录（webview2）不算：它按自己的节奏写缓存、整理数据库，和这边无关。
/// 数据目录下别的目录也不算：自检把 APPDATA 指到这里，本机别的程序（比如输入法）会往里写东西
fn fingerprint(root: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    fn visit(dir: &Path, root: &Path, out: &mut BTreeMap<PathBuf, (u64, SystemTime)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if entry.file_name() != "webview2" {
                    visit(&path, root, out);
                }
            } else if kind.is_file() {
                let Ok(meta) = entry.metadata() else { continue };
                out.insert(path.strip_prefix(root).unwrap_or(&path).to_path_buf(), (meta.len(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

/// 空转 `ms` 毫秒（让 0.3 秒的轮询跑）。返回这段时间里样本数一直没变（一直是 `samples`）
fn quiet_for(ms: u64, samples: usize) -> bool {
    let until = Instant::now() + Duration::from_millis(ms);
    let mut quiet = true;
    while Instant::now() < until {
        support::run_for(50);
        quiet &= stats::debug_counters().0 == samples;
    }
    quiet
}

/// 四个区段从抽屉标题栏下面起一个接一个排下来，宽度和抽屉一样，都没有越出抽屉
fn sections_stack() -> bool {
    let Some((_, drawer)) = ov::parts().0 else { return false };
    let mut top = drawer.1 + HEADER_H;
    for index in 0..4 {
        let Some(r) = view::section(index) else { return false };
        if (r.0 - drawer.0).abs() > 0.01 || (r.2 - drawer.2).abs() > 0.01 || (r.1 - top).abs() > 0.01 {
            return false;
        }
        top = r.1 + r.3;
    }
    top <= drawer.1 + drawer.3 + 0.01
}

/// 点一个矩形的中心（真实的鼠标消息：移过去、按下、抬起）
fn click(r: shell_windows::drawer::Rect) {
    ov::move_to(r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
    ov::click(r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
}

/// 让第 `index` 个标签休眠，关掉它的页面、释放内存（和 macOS 版自检里的 debug_suspend_current_tab 对应）。
/// 返回它之前是不是醒着的
fn suspend(index: usize) -> bool {
    shell::testing::suspend_tab(index)
}

fn main() {
    support::init();
    let site = support::site(&[
        ("/a", "<!doctype html><html><head><title>stats a</title></head><body>a</body></html>"),
        ("/b", "<!doctype html><html><head><title>stats b</title></head><body>b</body></html>"),
    ]);
    let (a, b) = (format!("{site}/a"), format!("{site}/b"));
    check(ui::hidden_window(Some(a.clone())), "建窗口，第一个标签开在回环站点上");
    support::wait(15_000, "第一个标签加载完", || loaded(&a, "stats a"));
    shell::open_url(&b, true);
    support::wait(15_000, "第二个标签加载完", || loaded(&b, "stats b"));

    // 两个页面进程都起来、产生内存
    support::wait(15_000, "页面进程读得到内存", || {
        stats::report_text().contains("[网页]") && stats::page_memory_total() > 0
    });
    let report = stats::report_text();
    eprintln!("{}", report.trim_end());
    eprintln!("内存压力等级: {}", stats::memory_pressure_level());
    let pages = report.lines().filter(|line| line.starts_with("  页面进程 ")).count();
    check(
        !report.contains("[读取失败]") && report.contains("X1Browser（本体）") && pages >= 1,
        format!("进程读得全：壳、引擎和 {pages} 个页面进程"),
    );
    check(pages >= 2, format!("两个标签各有自己的页面进程（{pages} 个）"));

    // 真实启动路径：用户不会在启动十秒内打开状态抽屉，首次打开前后台已有样本。
    // 此前内容是按「没有快照」排的版，打开时必须按真实行数重排。
    support::wait(15_000, "关闭状态下十秒内完成首次后台采样", || stats::debug_counters().0 >= 1);
    let dir = support::data_dir().join("X1Browser");
    let files_before = fingerprint(&dir);
    let (before_samples, before_redraws) = stats::debug_counters();
    let sections_closed = stats::debug_redraw_sections();
    // 与用户点击工具栏按钮走同一个入口，而不是直接改状态
    shell::toggle_drawer(Drawer::Stats);
    let opened_at = Instant::now();
    check(
        shell::visible_drawer() == Some(Drawer::Stats) && ov::visible(),
        "打开后状态抽屉显示着",
    );
    let (open_samples, open_redraws) = stats::debug_counters();
    // 打开是整幅重绘：关闭期间画面可能落后于最后一次采样。
    check(open_samples == before_samples + 1, "打开必须立即追加一个有效样本");
    check(open_redraws == before_redraws + 1, "打开必须重绘一次");
    let sections_at_open = stats::debug_redraw_sections();
    check(stats::debug_sections_match_layout(), "首次打开后各区段按最新快照排版");
    check(sections_stack(), "四个区段在抽屉里一个接一个排下来");
    // 进程行悬停：PID、完整进程名、内存来源交给系统 tooltip
    let row = view::process_row(0).expect("第一行进程");
    ov::move_to(row.0 + row.2 / 2.0, row.1 + row.3 / 2.0);
    let tip = shell_windows::tooltip::text(shell_windows::overlay::hwnd()).unwrap_or_default();
    check(
        tip.starts_with("PID ") && tip.contains("内存来源：专用提交"),
        format!("进程行悬停显示完整信息（{tip:?}）"),
    );
    ov::move_to(row.0 - 30.0, row.1);
    check(shell_windows::tooltip::text(shell_windows::overlay::hwnd()).is_none(), "离开进程行：tooltip 收掉");
    check(sections_at_open.1 == sections_closed.1 + 1, "打开必须重绘构成区");
    check(sections_at_open.2 == sections_closed.2 + 1, "打开必须重绘进程区");
    eprintln!("打开立即采样: 样本 {before_samples} -> {open_samples}，重绘 {before_redraws} -> {open_redraws}");
    eprintln!("  分区重绘（总览+趋势, 构成, 进程）: {sections_at_open:?}");

    // 三档连续切换（点右上角的时间分段卡）：不采样，只重绘总览和趋势
    let switched_at = stats::debug_counters();
    let mut sections = sections_at_open;
    for range in [TrendRange::ThreeMinutes, TrendRange::FiveMinutes, TrendRange::OneMinute] {
        click(view::trend_range(range).expect("时间分段卡的一项"));
        let next = stats::debug_redraw_sections();
        check(view::current_trend_range() == range, format!("点「{}」切到这一档", label(range)));
        check(next.1 == sections.1 && next.2 == sections.2, "切换档位不重绘构成区、进程区");
        check(next.0 == sections.0 + 1, "切换档位重绘总览和趋势");
        sections = next;
    }
    check(stats::debug_counters() == switched_at, "切换档位不触发采样");
    // 重复点击当前档位不产生任何重绘
    click(view::trend_range(TrendRange::OneMinute).expect("当前档位"));
    check(stats::debug_redraw_sections() == sections, "重复点击当前档位不重绘");

    // 切换排序：不采样，行数与布局不变，每次都请求重绘进程区
    let before_sort = stats::debug_counters();
    let requests = stats::debug_process_redraw_requests();
    for (index, (key, name)) in [
        (ProcessSortKey::Name, "名称"),
        (ProcessSortKey::Name, "名称（再点一次翻转）"),
        (ProcessSortKey::Memory, "内存"),
    ]
    .into_iter()
    .enumerate()
    {
        click(view::sort(key).expect("排序控件"));
        check(stats::debug_counters() == before_sort, format!("点「{name}」不触发采样"));
        check(
            stats::debug_process_redraw_requests() == requests + index as u64 + 1,
            format!("点「{name}」请求重绘进程区"),
        );
        check(stats::debug_sections_match_layout(), "切换排序后各区段排版一致");
    }
    let sort = view::current_sort();
    check(
        sort.key == ProcessSortKey::Memory && sort.descending,
        "最后回到按内存降序（标题是「高占用进程」）",
    );
    // 筛选：点标题行上的「网页」只剩页面进程，「共享」只剩共用的进程，「全部」回来
    let all_rows = view::section(3).map(|r| r.3);
    click(view::filter(ProcessFilter::Web).expect("筛选「网页」"));
    check(view::current_filter() == ProcessFilter::Web && view::expand().is_none(), "筛选「网页」：只剩页面进程，行不多、没有展开行");
    let web_rows = view::section(3).map(|r| r.3);
    click(view::filter(ProcessFilter::Kernel).expect("筛选「共享」"));
    check(view::current_filter() == ProcessFilter::Kernel, "筛选「共享」");
    click(view::filter(ProcessFilter::All).expect("筛选「全部」"));
    check(
        view::current_filter() == ProcessFilter::All && view::section(3).map(|r| r.3) == all_rows,
        "筛选「全部」：进程区回到原来的高度",
    );
    check(all_rows.zip(web_rows).is_some_and(|(all, web)| all > web), "筛选「网页」后进程区变矮");
    // 展开：进程超过 5 个时有「查看全部」
    click(view::expand().expect("「查看全部」那一行"));
    check(view::is_expanded() && stats::debug_sections_match_layout(), "点「查看全部」展开，各区段重新排版");
    check(view::section(3).map(|r| r.3) != all_rows, "展开后进程区变高");
    click(view::expand().expect("「收起」那一行"));
    check(!view::is_expanded() && sections_stack(), "点「收起」：回到折叠，四个区段接着排");

    // 指着趋势图有读数，挪开就没有（悬停状态只能在挪过去之后、跑消息循环之前看）
    let chart = view::chart().expect("趋势图");
    ov::move_to(chart.0 + chart.2 * 0.5, chart.1 + chart.3 * 0.5);
    check(view::hover().is_some(), "指着趋势图：有悬停读数");
    ov::move_to(chart.0 - 20.0, chart.1 + chart.3 * 0.5);
    check(view::hover().is_none(), "挪到纵轴刻度上：读数收掉");

    // 可见采样间隔为 2 秒：打开采样后 1.5 秒内不得再采样，之后必须采到
    let since_open = opened_at.elapsed().as_millis() as u64;
    check(quiet_for(1_500u64.saturating_sub(since_open), open_samples), "打开后 1.5 秒内不再采样");
    support::wait(4_000, "可见时 2 秒后采样", || stats::debug_counters().0 > open_samples);
    let (visible_samples, visible_redraws) = stats::debug_counters();
    let after_tick = stats::debug_redraw_sections();
    check(visible_redraws == open_redraws + 1, "一次可见采样是一批");
    check(after_tick.0 == sections.0 + 1, "每次可见采样重绘总览和趋势");
    eprintln!(
        "可见 2 秒采样: 样本 {open_samples} -> {visible_samples}，重绘 {open_redraws} -> {visible_redraws}，分区 {sections:?} -> {after_tick:?}"
    );

    // 休眠当前标签让进程列表确定发生变化（少一个页面进程）：下一次可见采样必须重绘进程区。
    // 先筛到「网页」：这一档的行数正好是页面进程数，进程区矮下去一行就是它
    click(view::filter(ProcessFilter::Web).expect("筛选「网页」"));
    let web_rows = view::section(3).map(|r| r.3).expect("进程区");
    check(suspend(1), "当前标签休眠");
    support::wait(12_000, "进程内容变化后重绘进程区", || {
        stats::debug_redraw_sections().2 > after_tick.2
            && view::section(3).is_some_and(|r| (r.3 - (web_rows - 28.0)).abs() < 0.01)
    });
    eprintln!(
        "休眠标签后: 样本 {}，分区 {after_tick:?} -> {:?}（环境自然波动时构成区也会重绘）",
        stats::debug_counters().0,
        stats::debug_redraw_sections()
    );
    click(view::filter(ProcessFilter::All).expect("筛选「全部」"));
    shell::testing::switch_tab(0);
    // 关掉抽屉：十秒低频采样，任何区段都不重绘
    shell::hide_drawer();
    let (hidden_samples, hidden_redraws) = stats::debug_counters();
    let hidden_sections = stats::debug_redraw_sections();
    support::run_for(11_000);
    let (after_samples, after_redraws) = stats::debug_counters();
    check(after_samples >= hidden_samples + 1, "关闭后十秒仍记录总量");
    check(after_redraws == hidden_redraws, "关闭后不重绘");
    check(stats::debug_redraw_sections() == hidden_sections, "关闭后任何区段都不重绘");
    eprintln!("关闭 11 秒: 样本 {hidden_samples} -> {after_samples}，重绘 {hidden_redraws} -> {after_redraws}");

    // 重开：不等待下一个 2 秒周期，立即采样、整幅重绘
    shell::toggle_drawer(Drawer::Stats);
    check(ov::visible() && shell::visible_drawer() == Some(Drawer::Stats), "重开后状态抽屉显示着");
    let (reopened_samples, reopened_redraws) = stats::debug_counters();
    check(reopened_samples == after_samples + 1, "重开立即追加一个有效样本");
    check(reopened_redraws == after_redraws + 1, "重开必须重绘一次");
    check(stats::debug_sections_match_layout(), "重开后各区段按最新快照排版");
    let sections_at_reopen = stats::debug_redraw_sections();
    check(sections_at_reopen.1 == hidden_sections.1 + 1, "重开必须重绘构成区");
    check(sections_at_reopen.2 == hidden_sections.2 + 1, "重开必须重绘进程区");
    eprintln!("重开立即采样: 样本 {after_samples} -> {reopened_samples}，重绘 {after_redraws} -> {reopened_redraws}");

    // 关掉抽屉、休眠当前标签（当前标签没有页面了）：后台照样十秒记一次总量，不重绘
    shell::hide_drawer();
    check(suspend(0), "当前标签休眠");
    check(shell::testing::tab_state(0).is_some_and(|s| s.0 && !s.1), "当前标签确实没有页面了");
    let (no_webview_samples, no_webview_redraws) = stats::debug_counters();
    let no_webview_sections = stats::debug_redraw_sections();
    support::run_for(11_000);
    let (after_no_webview_samples, after_no_webview_redraws) = stats::debug_counters();
    check(after_no_webview_samples >= no_webview_samples + 1, "当前标签没有页面时，后台十秒仍记录总量");
    check(after_no_webview_redraws == no_webview_redraws, "当前标签没有页面时，后台采样不重绘");
    check(stats::debug_redraw_sections() == no_webview_sections, "当前标签没有页面时，后台采样不重绘任何区段");
    eprintln!(
        "没有页面的标签关着抽屉 11 秒: 样本 {no_webview_samples} -> {after_no_webview_samples}，重绘 {no_webview_redraws} -> {after_no_webview_redraws}"
    );

    // 状态采样不落盘
    let files_after = fingerprint(&dir);
    let changed: Vec<String> = files_after
        .iter()
        .filter(|(path, _)| files_before.get(*path) != files_after.get(*path))
        .map(|(path, _)| format!("+{}", path.display()))
        .chain(files_before.keys().filter(|path| !files_after.contains_key(*path)).map(|path| format!("-{}", path.display())))
        .collect();
    check(files_after == files_before, format!("状态采样不创建、不修改数据目录里的文件（页面引擎的除外）{}", changed.join(" ")));
    support::finish();
}
