//! 历史面板自检——窗口不上屏，不联网（只打自检自带的回环小网站）：
//!
//!   cargo run -p shell-windows --example history_selftest
//!
//! 通过标准：
//! - 导航过的页面记进历史，新的在前；点一条记录在当前标签打开，没固定的抽屉收起、固定的不动；
//!   点行尾删掉那一条；
//! - 编辑模式：点记录是选中、「全选」行全选 / 取消、「删除所选」批量删并给出提示；
//! - 搜索框回车才搜，清掉搜索词回车就恢复；
//! - 时间范围：小时 / 天 / 月的区间滑块，鼠标拖拇指实时筛，近端越不过远端；
//! - 记录多了能用滚轮卷；
//! - 清空历史尊重清理白名单，提示里说明保留了多少条；清数据给出提示；
//! - 每次打开抽屉回到浏览模式；
//! - 「合并相同网站」的选择记在设置文件里：新开的窗口照上次的来。
//!
//! 时间范围那一段的用例和 macOS 版的 history_range_selftest 一致。

mod support;

use shell_windows::drawer::{self, Drawer};
use shell_windows::history_panel::testing as hist;
use shell_windows::overlay::{self, testing as ov};
use shell_windows::shell;
use shell_windows::tabbar::TABBAR_H;
use shell_windows::toolbar::{self, Tool};
use shell_windows::tooltip;
use shell_windows::window::{self, testing as ui};
use std::time::{SystemTime, UNIX_EPOCH};
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;

type Spot = (f32, f32);

fn current() -> Option<shell::testing::Current> {
    shell::testing::current()
}

/// 点工具栏上的一个按钮，等它的动作处理完（动作是投递给窗口过程的）
fn click_tool(tool: Tool) {
    let (x, y) = tool.origin(ui::window_width());
    ui::click(x + toolbar::BTN_W / 2.0, TABBAR_H + y + toolbar::BTN_H / 2.0);
    support::run_for(40);
}

/// 打开历史抽屉（开着就不动），回到浏览模式
fn open_history() {
    if shell::testing::drawer() != Some(Drawer::History) {
        click_tool(Tool::History);
    }
    if hist::editing() {
        hist::toggle_edit();
    }
}

/// 在面板的某个位置点一下左键，让消息处理完
fn click(spot: Option<Spot>, what: &str) {
    match spot {
        Some((x, y)) => {
            ov::click(x, y);
            support::run_for(40);
        }
        None => {
            check(false, format!("{what}：找不到这个位置"));
        }
    }
}

/// 地址栏输入一个地址回车，等它加载完
fn go(url: &str, what: &str) {
    ui::set_address_text(url);
    ui::address_key(VK_RETURN);
    support::wait(20_000, what, || current().is_some_and(|c| c.url == url && !c.loading));
}

/// 把图钉点成想要的状态
fn set_pinned(want: bool) {
    open_history();
    if shell::testing::drawer_pinned() != want {
        let (_, r) = ov::parts().0.expect("抽屉的矩形");
        let p = drawer::pin_rect(r.2);
        ov::click(r.0 + p.0 + p.2 / 2.0, r.1 + p.1 + p.3 / 2.0);
    }
    assert_eq!(shell::testing::drawer_pinned(), want);
}

/// 列表里各条记录的地址
fn urls() -> Vec<String> {
    hist::entries().into_iter().map(|(_, u)| u).collect()
}

/// 各条记录地址的最后一段（30min / 2h / 3d …），比长短不一的网址好读
fn tails() -> Vec<String> {
    urls().iter().map(|u| u.rsplit('/').next().unwrap_or("").to_string()).collect()
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn status() -> Option<String> {
    shell::status()
}

fn main() {
    support::init();
    let home = support::site(&[
        ("/a", "<!doctype html><html><head><title>Page A</title></head><body>a</body></html>"),
        ("/b", "<!doctype html><html><head><title>Page B</title></head><body>b</body></html>"),
    ]);
    let (a, b) = (format!("{home}/a"), format!("{home}/b"));
    check(ui::hidden_window(Some(a.clone())), "建窗口，打开页面 A");
    support::wait(20_000, "页面 A 加载完", || current().is_some_and(|c| c.url == a && !c.loading));
    go(&b, "页面 B 加载完");
    check(shell::testing::history_count() == 2, "两个页面都记进了历史");

    // ---- 列表 ----
    click_tool(Tool::History);
    check(shell::testing::drawer() == Some(Drawer::History), "历史抽屉打开");
    check(!hist::editing(), "打开时是浏览模式");
    check(urls() == [b.clone(), a.clone()], "列表里两条，新的在前");
    check(hist::row_rect(0).is_some() && hist::row_rect(2).is_none(), "可点的记录正好两条");
    let second = hist::entries()[1].0;
    let row = hist::row_center(1).expect("第 2 条");
    ov::move_to(row.0, row.1);
    check(hist::hover_row() == Some(second), "移到一条记录上：悬停在这一条");

    // ---- 点记录：在当前标签打开；没固定的抽屉收起 ----
    set_pinned(false);
    click(hist::row_center(1), "第 2 条记录");
    support::wait(20_000, "点记录后在当前标签打开", || {
        current().is_some_and(|c| c.url == a && !c.loading)
    });
    check(shell::testing::drawer().is_none(), "没固定的抽屉：点记录后收起");

    // ---- 固定的抽屉：点记录不收 ----
    set_pinned(true);
    click(hist::row_center(0), "第 1 条记录");
    support::wait(20_000, "在当前标签重新打开", || {
        current().is_some_and(|c| c.url == a && !c.loading)
    });
    check(shell::testing::drawer() == Some(Drawer::History), "固定的抽屉：点记录后不收");

    // ---- 行尾删除 ----
    let before = urls();
    check(before == [a.clone(), b.clone(), a.clone()], "刚才又访问了一次 A：三条，新的在前");
    click(hist::delete_spot(1), "第 2 条的行尾");
    check(urls() == [a.clone(), a.clone()], "点行尾：这一条从列表里删掉");
    check(shell::testing::history_count() == 2, "数据库里也删了");

    // ---- 编辑模式 ----
    click(hist::edit_button(), "「编辑」");
    check(hist::editing(), "进入编辑模式");
    check(!hist::search_shown(), "编辑模式：搜索框藏起来");
    // rows：各条记录按列表顺序的 id；比较选中项用它排好序的样子
    let rows: Vec<i64> = hist::entries().iter().map(|(id, _)| *id).collect();
    let mut sorted_rows = rows.clone();
    sorted_rows.sort();
    click(hist::row_center(0), "编辑模式下的第 1 条");
    check(hist::selected() == [rows[0]], "点一条：选中它");
    click(hist::select_all_row(), "「全选」行");
    check(hist::selected() == sorted_rows, "点「全选」：全选");
    click(hist::select_all_row(), "「全选」行");
    check(hist::selected().is_empty(), "再点「全选」：全不选");
    click(hist::row_center(1), "编辑模式下的第 2 条");
    check(hist::selected() == [rows[1]], "选中第 2 条");
    click(hist::bulk_button(), "「删除所选」");
    let left = hist::entries();
    check(left.len() == 1 && left[0].0 == rows[0], "「删除所选」：只删选中的那条");
    check(status().as_deref() == Some("✓ 已删除所选记录"), "给出提示");
    click(hist::edit_button(), "「完成」");
    check(!hist::editing() && hist::selected().is_empty(), "退出编辑模式，选中清空");

    // ---- 搜索：回车才搜 ----
    // （窗口不上屏、不是活动窗口，系统不给它键盘焦点：这里只看输入框显示出来没有）
    check(!hist::search_shown(), "搜索框没内容、也没在输入：藏着，底板上画提示");
    click(hist::search_pill(), "搜索框");
    check(hist::search_shown(), "点搜索框：输入框显示出来");
    hist::set_search("no-such-page");
    check(hist::entries().len() == 1, "输入的过程中不搜");
    hist::search_key(VK_RETURN);
    check(hist::entries().is_empty(), "回车：按搜索词筛，没有匹配的");
    hist::set_search("");
    hist::search_key(VK_RETURN);
    check(hist::entries().len() == 1, "清掉搜索词回车：全部回来");

    // ---- 时间范围（和 macOS 版 history_range_selftest 相同的用例）----
    hist::clear_history();
    let n = now();
    shell::testing::add_history("https://a.example.com/30min", "A 三十分钟前", n - 1800);
    shell::testing::add_history("https://b.test.com/2h", "B 两小时前", n - 7200);
    shell::testing::add_history("https://c.example.com/3d", "C 三天前", n - 3 * 86400);
    shell::testing::add_history("https://d.old.com/40d", "D 四十天前", n - 40 * 86400);
    hist::set_range(3, 0, 0);
    check(tails() == ["30min", "2h", "3d", "40d"], "「全部」：4 条");
    check(hist::range_label() == "全部记录", "范围文字：全部记录");
    hist::set_range(0, 0, 1);
    check(tails() == ["30min"], "最近 1 小时 → 只有 A");
    hist::set_range(0, 0, 3);
    check(tails() == ["30min", "2h"], "最近 3 小时 → A B");
    hist::set_range(0, 1, 3);
    check(tails() == ["2h"], "前 1~3 小时（取中间）→ 只有 B");
    hist::set_range(1, 0, 1);
    check(tails() == ["30min", "2h"], "最近 1 天 → A B");
    hist::set_range(1, 0, 7);
    check(tails() == ["30min", "2h", "3d"], "最近 7 天 → A B C");
    hist::set_range(1, 1, 7);
    check(tails() == ["3d"], "前 1~7 天（取中间）→ 只有 C");
    hist::set_range(2, 0, 1);
    check(tails() == ["30min", "2h", "3d"], "最近 1 个月 → A B C（40 天的 D 不算）");
    hist::set_range(2, 0, 2);
    check(tails() == ["30min", "2h", "3d", "40d"], "最近 2 个月 → 全部 4 条");
    hist::set_range(2, 1, 2);
    check(tails() == ["40d"], "前 1~2 个月（取中间）→ 只有 D");

    // ---- 拖区间滑块 ----
    hist::set_range(1, 0, 7);
    hist::drag_thumb(false, 2);
    check(tails() == ["3d"], "把近端拇指拖到 2 天：只剩 C");
    check(hist::range_label() == "前 2~7 天", "范围文字：前 2~7 天");
    hist::drag_thumb(true, 5);
    check(hist::range_label() == "前 2~5 天", "把远端拇指拖到 5 天：前 2~5 天");
    hist::drag_thumb(false, 20);
    check(hist::range_label() == "前 5~5 天", "近端拖过了头：停在远端上");
    check(hist::entries().is_empty(), "这个区间里没有记录");

    // ---- 范围单位：每个单位记着自己上次的区间 ----
    hist::select_unit(2);
    check(
        hist::range_label() == "前 1~2 个月" && tails() == ["40d"],
        format!("切到「月」：还是这个单位上次的区间（{}，{:?}）", hist::range_label(), tails()),
    );
    hist::select_unit(0);
    check(
        hist::range_label() == "前 1~3 小时" && tails() == ["2h"],
        format!("切到「小时」：同样是上次的区间（{}，{:?}）", hist::range_label(), tails()),
    );
    hist::select_unit(1);
    check(hist::range_label() == "前 5~5 天", "切回「天」：还是刚才拖出来的区间");
    hist::select_unit(3);
    check(hist::entries().len() == 4, "切到「全部」：不筛");

    // ---- 滚动 ----
    for i in 0..40 {
        shell::testing::add_history(&format!("https://s{i}.example.com/"), "滚动用", n - 100_000 - i * 60);
    }
    hist::set_range(3, 0, 0);
    check(hist::entries().len() == 44, "44 条记录");
    check(hist::scroll_offset() == 0.0, "列表在顶部");
    let list = hist::row_center(3).expect("第 4 条");
    ov::wheel(list.0, list.1, -120);
    let one = hist::scroll_offset();
    check(one > 0.0, "滚轮向下：列表往上卷");
    for _ in 0..40 {
        ov::wheel(list.0, list.1, -120);
    }
    let bottom = hist::scroll_offset();
    check(bottom > one, "一直往下滚：越卷越多");
    for _ in 0..40 {
        ov::wheel(list.0, list.1, 120);
    }
    check(hist::scroll_offset() == 0.0, "往上滚：回到顶部，不出头");

    // ---- 清数据 ----
    hist::clear_data();
    check(status().as_deref() == Some("✓ 已清除 Cookie"), "清数据：内存模式下提示「已清除 Cookie」");

    // ---- 清空历史：白名单里的域名保留 ----
    shell::testing::set_pref(|p| p.clear_whitelist = "*.example.com".to_string());
    hist::clear_history();
    let kept = hist::entries();
    check(
        !kept.is_empty() && kept.iter().all(|(_, u)| u.contains("example.com")),
        "清空历史：*.example.com 的都留着，别的删掉",
    );
    check(shell::testing::history_count() == kept.len(), "数据库里也只剩这些");
    let kept_n = kept.len();
    check(
        status() == Some(format!("✓ 已清空（白名单保留 {kept_n} 条）")),
        "提示里说明保留了多少条",
    );
    shell::testing::set_pref(|p| p.clear_whitelist = String::new());
    hist::clear_history();
    check(hist::entries().is_empty() && status().as_deref() == Some("✓ 已清空浏览记录"), "没有白名单：全清");

    // ---- 「全部」档热力条：桶计数、色档、悬停读数 ----
    for i in 0..12 {
        shell::testing::add_history(&format!("https://heat.example/{i}"), "热力", n - 100_000 + i * 3600);
    }
    hist::set_range(3, 0, 0);
    let (tiers, buckets) = hist::heat();
    check(tiers.len() == buckets.len() && buckets.len() >= 8, "热力条按时间段分成至少 8 段");
    check(buckets.iter().map(|(_, _, count)| *count).sum::<usize>() == 12, "所有热力桶合起来正好是 12 条");
    hist::hover_heat(Some(1));
    let tip = hist::heat_tip().unwrap_or_default();
    check(tip.contains(" ~ ") && tip.ends_with(" 条"), format!("悬停热力段显示起止时间和条数：{tip}"));
    hist::hover_heat(None);

    // 读数很长：合并开关右边放得下才画进右侧标签；默认宽度放不下，改由指针旁的 tooltip 显示，
    // 不压到「合并相同网站」上
    let spot = hist::heat_spot(1);
    check(spot.is_some(), "热力条上取得到段的位置");
    let (hx, hy) = spot.unwrap_or_default();
    ov::move_to(hx, hy);
    let hovered = hist::heat_tip().is_some();
    let boxed = tooltip::text(overlay::hwnd());
    check(hovered && !hist::heat_tip_in_label(), "默认宽度：鼠标落在热力段上，读数不画进右侧标签");
    check(
        boxed.as_deref().is_some_and(|text| text.contains(" ~ ") && text.ends_with(" 条")),
        format!("默认宽度：读数改由 tooltip 显示：{}", boxed.unwrap_or_default()),
    );
    // 原地不动再来一条移动消息：同一条消息里收藏栏先清悬停（收起 tooltip），面板再把它同步回来。
    // 真收一下再显示，系统会补发一条原地不动的移动消息，于是再收再显示——提示就一直闪
    let hides = tooltip::hides();
    ov::move_to(hx, hy);
    ov::move_to(hx, hy);
    check(
        tooltip::text(overlay::hwnd()).is_some() && tooltip::hides() == hides,
        "原地不动的移动消息：tooltip 不收起重显示（否则会一直闪）",
    );
    // 自检的窗口不上屏，系统马上补一条「鼠标离开」：悬停和 tooltip 一起收掉（收起排到消息处理完才执行）
    support::run_for(120);
    check(
        hist::heat_tip().is_none() && tooltip::text(overlay::hwnd()).is_none() && tooltip::hides() > hides,
        "鼠标离开面板：热力段悬停和 tooltip 收掉",
    );
    // 拉宽到放得下：读数回到右侧标签，不用 tooltip
    shell::resize_drawer(Drawer::History, 760.0);
    support::run_for(120);
    hist::hover_heat(Some(1));
    check(
        hist::heat_tip_in_label() && tooltip::text(overlay::hwnd()).is_none(),
        "拉宽抽屉：读数画回右侧标签，tooltip 不出现",
    );
    // 悬停中把抽屉拉窄：读数改走 tooltip
    shell::resize_drawer(Drawer::History, 440.0);
    support::run_for(120);
    check(
        !hist::heat_tip_in_label() && tooltip::text(overlay::hwnd()).is_some(),
        "悬停中把抽屉拉窄：读数改走 tooltip",
    );
    hist::hover_heat(None);

    // ---- 合并相同网站：子域归主域，展开只铺当前页 ----
    hist::clear_history();
    shell::testing::add_history("https://www.163.com/a", "163 A", n - 100);
    shell::testing::add_history("https://example.com/x", "example X", n - 200);
    shell::testing::add_history("https://dy.163.com/b", "163 B", n - 300);
    shell::testing::add_history("https://news.example.com/y", "example Y", n - 400);
    shell::testing::add_history("https://other.com/z", "other Z", n - 500);
    hist::set_range(3, 0, 0);
    hist::toggle_merge();
    check(lite_core::prefs::Prefs::load().history_merge_sites, "打开「合并相同网站」：记进设置文件");
    let kinds = hist::item_kinds();
    check(
        kinds == ["site:163.com:2:false", "site:example.com:2:false", "site:other.com:1:false"],
        format!("合并后按站点分组（{:?}）", kinds),
    );
    check(hist::page_info() == (0, 1, 3, 100), "合并模式分页的总数是站点组数");
    hist::toggle_site("163.com");
    let kinds = hist::item_kinds();
    check(
        hist::site_expanded("163.com")
            && kinds.contains(&"child:https://www.163.com/a".to_string())
            && kinds.contains(&"child:https://dy.163.com/b".to_string())
            && !kinds.contains(&"child:https://example.com/x".to_string()),
        "展开 163.com：只铺它的两条子记录",
    );
    hist::set_page_size(1);
    check(hist::page_info() == (0, 3, 3, 1), "每组一页：第一页 1 / 3");
    hist::page_next();
    check(hist::page_info().0 == 1 && !hist::item_kinds().iter().any(|k| k.starts_with("child:https://www.163.com")), "下一页不再带上一站的子记录");
    hist::page_next();
    check(hist::page_info().0 == 2, "翻到最后一组");
    hist::page_next();
    check(hist::page_info().0 == 2, "再往后不会越过最后一页");
    hist::page_prev();
    check(hist::page_info().0 == 1, "上一页回到第二组");
    hist::set_page_size(200);
    check(hist::page_info() == (0, 1, 3, 200), "每页 200：站点组重新合成一页");
    hist::toggle_merge();
    check(!hist::merge(), "关掉合并：回到按日期分组的普通列表");
    check(!lite_core::prefs::Prefs::load().history_merge_sites, "关掉「合并相同网站」：设置文件里也关了");

    // ---- 250 条普通记录的分页：100 / 200 / 500 与页码夹取 ----
    hist::clear_history();
    hist::set_page_size(100);
    for i in 0..250 {
        shell::testing::add_history(&format!("https://page.example/{i}"), "分页", n - 200_000 - i * 60);
    }
    hist::set_range(3, 0, 0);
    check(hist::page_info() == (0, 3, 250, 100), "250 条、每页 100：共 3 页");
    check(hist::entries().len() == 100, "第一页正好 100 条");
    hist::page_next();
    hist::page_next();
    check(hist::page_info().0 == 2 && hist::entries().len() == 50, "最后一页 50 条");
    hist::page_next();
    check(hist::page_info().0 == 2, "最后一页再点下一页不动");
    hist::page_prev();
    check(hist::page_info().0 == 1, "上一页回到第二页");
    hist::set_page_size(200);
    check(hist::page_info() == (0, 2, 250, 200), "每页 200：共 2 页");
    hist::set_page_size(500);
    check(hist::page_info() == (0, 1, 250, 500) && hist::entries().len() == 250, "每页 500：全部回到一页");
    hist::clear_history();

    // ---- 每次打开抽屉回到浏览模式 ----
    hist::toggle_edit();
    check(hist::editing(), "进编辑模式");
    ov::key(VK_ESCAPE);
    check(shell::testing::drawer().is_none(), "Esc：关抽屉");
    click_tool(Tool::History);
    check(shell::testing::drawer() == Some(Drawer::History) && !hist::editing(), "再打开：回到浏览模式");

    // ---- 「合并相同网站」的选择记在设置里：以后建的窗口照上次的来 ----
    // 面板是一个窗口一份、第一次用到才建。设置是所有窗口共用的一份，所以这里验的是「新建的面板初值取自设置」；
    // 重新启动后从文件读回来那一步由核心库的单元测试覆盖（lite-core 的 prefs 测试）
    hist::toggle_merge();
    check(hist::merge() && lite_core::prefs::Prefs::load().history_merge_sites, "打开合并：记进设置文件");
    let first = ui::main_window();
    check(ui::hidden_window(None), "再开一个窗口");
    support::wait(20_000, "第二个窗口建好", || shell::testing::window_count() == 2);
    let second = shell::all_shells().into_iter().find(|sh| sh.hwnd != first).map(|sh| sh.hwnd).expect("第二个窗口");
    // 等待期间另一个窗口的定时器会把当前窗口切走：读之前先切过去
    window::set_context(second);
    check(shell::testing::drawer().is_none(), "新窗口的抽屉都关着");
    shell::toggle_drawer(Drawer::History);
    check(
        shell::testing::drawer() == Some(Drawer::History) && hist::merge(),
        "新窗口的历史抽屉按设置里的来：合并开着",
    );
    check(window::post_message(WM_CLOSE, 0, 0), "关掉第二个窗口");
    support::wait(10_000, "第二个窗口关掉", || shell::testing::window_count() == 1);
    window::set_context(first);
    check(shell::testing::drawer() == Some(Drawer::History) && hist::merge(), "回到第一个窗口：它的抽屉和开关都没动");

    support::finish();
}
