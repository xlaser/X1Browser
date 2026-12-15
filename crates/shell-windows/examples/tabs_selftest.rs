//! 标签页自检——窗口不上屏，不联网（只打自检自带的回环小网站）：
//!
//!   cargo run -p shell-windows --example tabs_selftest
//!
//! 通过标准：
//! - 点「+」新开标签并切过去，地址栏同步；点标签体切换；
//! - 同样的点击和拖拽改成投进消息队列（真实鼠标走的那条路：队列 + 鼠标钩子）也一样灵；
//! - 点 ×、中键、Ctrl+W（投递的动作）都能关，关完选相邻的标签；
//! - 按住标签拖过另一个，两个换位，当前标签还是原来那个；
//! - 循环切换、按序号选中都对；
//! - 标签多到放不下时左锚定可见标签，其余收进 chevron；从菜单选中后移到最左，左边距不算标签；
//! - 标签右键菜单能关闭标签；
//! - 关掉最后一个标签，程序自己退出。
//!
//! 起因（左边距那条）：写测试时发现标签栏滚动之后，最左边 8 像素的留白会被判成滚出来的标签。

mod support;

use shell_windows::{shell, tabbar, tabbar::Target};
use shell_windows::win::testing as win_test;
use shell_windows::window::testing as ui;
use support::check;
use std::time::Duration;

fn current() -> Option<shell::testing::Current> {
    shell::testing::current()
}

fn index() -> usize {
    shell::testing::current_index()
}

fn urls() -> Vec<String> {
    shell::testing::tab_urls()
}

/// 开一个新标签，等它的动作处理完（动作是投递给窗口过程的）
fn new_tab() {
    ui::post_action(shell::Action::NewTab, 0);
    support::run_for(30);
}

fn main() {
    support::init();
    let home = support::site(&[("/a", "<!doctype html><html><head><title>Tab A</title></head><body>a</body></html>")]);
    let a = format!("{home}/a");
    let start = "about:start".to_string();

    check(ui::hidden_window(Some(a.clone())), "建窗口，打开第一个页面");
    support::wait(20_000, "第一个页面加载完", || {
        current().is_some_and(|c| c.url == a && !c.loading)
    });
    let width = ui::window_width();

    // ---- 点「+」新开标签 ----
    ui::click(tabbar::plus_x(1, width) + 18.0, 18.0);
    check(
        shell::testing::tab_count() == 2 && index() == 1,
        "点「+」新开标签并切过去",
    );
    check(
        current().is_some_and(|c| c.url == start) && ui::address_text() == start,
        "新标签是起始页，地址栏同步",
    );
    // 新标签的地址栏整段选中：接着敲地址就是替换，不会接在 about:start 前后
    check(
        ui::address_selection() == (0, start.len()),
        format!(
            "新标签的地址栏整段选中（选区 {:?}，有焦点={}）",
            ui::address_selection(),
            ui::address_focused()
        ),
    );
    // 起始页的页面引擎是异步接上的：接上、画完之后选区也不能丢
    support::wait(20_000, "新标签的起始页加载完", || {
        current().is_some_and(|c| c.url == start && !c.loading)
    });
    check(
        ui::address_selection() == (0, start.len()),
        format!(
            "起始页加载完，地址栏仍然整段选中（选区 {:?}，有焦点={}）",
            ui::address_selection(),
            ui::address_focused()
        ),
    );
    // 接着输入：第一个字就替换掉整段内容（启动后地址栏一直有焦点时，第一个新标签曾经是接在 about:start 前面）
    ui::address_char(b'x' as u32);
    check(ui::address_text() == "x", format!("新标签后直接输入：about:start 被替换（地址栏是「{}」）", ui::address_text()));
    // Ctrl+L：地址栏已经有焦点、光标停在末尾时也整段选中
    ui::post_action(shell::Action::FocusAddress, 0);
    support::run_for(30);
    check(
        ui::address_selection() == (0, 1),
        format!("地址栏已有焦点时 Ctrl+L 仍然整段选中（选区 {:?}）", ui::address_selection()),
    );

    // ---- 点标签体切换 ----
    let w = tabbar::tab_width(2, width);
    ui::click(tabbar::TAB_START + w / 2.0, 20.0);
    check(index() == 0, "点标签体切换");
    check(ui::address_text() == a, "切换后地址栏是这个标签的地址");

    // ---- 经消息队列的点击和拖拽 ----
    // 系统处理真实鼠标时，就是把这几条消息投进队列：先过鼠标钩子，再分发到窗口过程。
    // 上面的 click / drag 是直接送给窗口过程的，两条路都得灵
    ui::post_click(tabbar::TAB_START + w + w / 2.0, 20.0);
    support::wait(3_000, "经消息队列点标签：切到第 2 个", || index() == 1);
    check(
        current().is_some_and(|c| c.url == start) && ui::address_text() == start,
        "经消息队列点标签：地址栏跟着切",
    );
    ui::post_click(tabbar::TAB_START + w / 2.0, 20.0);
    support::wait(3_000, "经消息队列点标签：切回第 1 个", || index() == 0);
    check(current().is_some_and(|c| c.url == a), "经消息队列点标签：切回第 1 个");
    ui::post_drag(tabbar::TAB_START + w + w / 2.0, 20.0, tabbar::TAB_START + w / 2.0, 20.0);
    support::wait(3_000, "经消息队列拖拽换位", || urls() == [start.clone(), a.clone()]);
    check(index() == 1, "经消息队列拖拽换位：当前标签还是原来那个");
    ui::post_drag(tabbar::TAB_START + w / 2.0, 20.0, tabbar::TAB_START + w + w / 2.0, 20.0);
    support::wait(3_000, "经消息队列拖回去", || urls() == [a.clone(), start.clone()]);
    check(index() == 0, "经消息队列拖回去：当前标签还是原来那个");

    // ---- 拖拽换位：把第 2 个拖到第 1 个的位置 ----
    ui::drag(
        tabbar::TAB_START + w + w / 2.0,
        20.0,
        tabbar::TAB_START + w / 2.0,
        20.0,
    );
    check(urls() == [start.clone(), a.clone()], "拖拽换位");
    check(
        index() == 1 && current().is_some_and(|c| c.url == a),
        "换位后当前标签还是原来那个",
    );

    // ---- 中键关闭（现在起始页在第 1 个位置）----
    ui::middle_click(tabbar::TAB_START + w / 2.0, 20.0);
    check(shell::testing::tab_count() == 1 && urls() == [a.clone()], "中键关闭标签");
    check(index() == 0 && current().is_some_and(|c| c.url == a), "关闭后选相邻的标签");

    // ---- 投递「新标签」动作（Ctrl+T 走的就是它），再点 × 关掉 ----
    new_tab();
    check(shell::testing::tab_count() == 2 && index() == 1, "新标签动作");
    ui::click(tabbar::tab_left(1, 2, width, 0.0) + w - 10.0, 20.0);
    check(shell::testing::tab_count() == 1, "点 × 关闭标签");
    check(index() == 0, "关掉的是当前标签：接替它的是原来位置上的那个");

    // ---- 关当前（Ctrl+W）、循环切换、按序号选中 ----
    new_tab();
    new_tab();
    check(shell::testing::tab_count() == 3 && index() == 2, "开到 3 个标签");
    ui::post_action(shell::Action::CloseCurrent, 0);
    support::run_for(30);
    check(shell::testing::tab_count() == 2 && index() == 1, "关掉当前的：剩下 2 个，选到最后那个");
    ui::post_action(shell::Action::Cycle, 1);
    support::run_for(30);
    check(index() == 0, "Ctrl+Tab：下一个");
    ui::post_action(shell::Action::Cycle, -1);
    support::run_for(30);
    check(index() == 1, "Ctrl+Shift+Tab：上一个");
    ui::post_action(shell::Action::Select, 0);
    support::run_for(30);
    check(index() == 0, "Ctrl+1：第 1 个");
    ui::post_action(shell::Action::Select, -1);
    support::run_for(30);
    check(index() == 1, "Ctrl+9：最后一个");
    ui::post_action(shell::Action::Select, 9);
    support::run_for(30);
    check(index() == 1, "越界的序号收到最后一个");

    // ---- 放不下：左锚定可见标签，其余收进 chevron ----
    for _ in 0..28 {
        new_tab();
    }
    check(shell::testing::tab_count() == 30 && index() == 29, "开到 30 个标签，当前是最后一个（在隐藏菜单里）");
    check(tabbar::visible_tabs(30, width) == 8, "可见标签只有最左的 8 个");
    check(tabbar::max_scroll(30, width) == 0.0 && ui::tab_scroll() == 0.0, "左锚定：没有滚动偏移");
    let (cx, cw) = tabbar::chevron_rect(30, width).expect("30 个标签有 chevron");
    ui::move_to(cx + cw / 2.0, 18.0);
    check(ui::hover().0 == Target::Chevron, "移到 chevron 上：命中溢出收纳");
    ui::move_to(tabbar::TAB_START - 4.0, 18.0);
    check(ui::hover().0 == Target::None, "左边距不算标签");
    // 从隐藏菜单选最后一个（编号 = 下标 + 1）：移到最左并切过去
    win_test::menu_choice(Some(30));
    ui::click(cx + cw / 2.0, 18.0);
    support::run_for(40);
    win_test::menu_choice(None);
    check(index() == 0 && urls().first().is_some_and(|u| u == &start), "从 chevron 选最后一个：移到最左并切过去");
    check(shell::testing::tab_count() == 30 && ui::tab_scroll() == 0.0, "选中隐藏标签后仍是 30 个、无滚动");
    // 标签右键菜单：关闭当前第一个（1 = 移到新窗口，2 = 关闭标签）
    win_test::menu_choice(Some(2));
    ui::right_down(tabbar::TAB_START + tabbar::tab_width(30, width) / 2.0, 20.0);
    support::run_for(40);
    win_test::menu_choice(None);
    check(shell::testing::tab_count() == 29, "标签右键菜单：关闭标签");

    // ---- 关掉所有标签：最后一个关掉时程序自己退出 ----
    for _ in 0..29 {
        ui::post_action(shell::Action::CloseCurrent, 0);
    }
    std::thread::sleep(Duration::from_millis(10));
    support::finish_after_quit();
}
