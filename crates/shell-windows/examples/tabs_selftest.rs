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
//! - 标签多到放不下时可以滚动，切到的标签自动滚进可视范围，左边距不算标签；
//! - 关掉最后一个标签，程序自己退出。
//!
//! 起因（左边距那条）：写测试时发现标签栏滚动之后，最左边 8 像素的留白会被判成滚出来的标签。

mod support;

use shell_windows::{shell, tabbar, tabbar::Target};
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

    // ---- 放不下：开到 30 个（每个 40 宽，一共 1200，超出标签区）----
    for _ in 0..28 {
        new_tab();
    }
    check(shell::testing::tab_count() == 30 && index() == 29, "开到 30 个标签，当前是最后一个");
    let max = tabbar::max_scroll(30, width);
    check(max > 0.0, "30 个标签放不下，需要滚动");
    check(ui::tab_scroll() == max, "切到最后一个：标签栏滚到底");
    // 滚轮向上：往回滚一格（一个标签的宽度）
    ui::wheel(300.0, 18.0, 120);
    let step = tabbar::tab_width(30, width);
    check(
        (ui::tab_scroll() - (max - step)).abs() < 0.01,
        "滚轮向上一格，往回滚一个标签的宽度",
    );
    // 一直往上滚：停在开头
    for _ in 0..20 {
        ui::wheel(300.0, 18.0, 120);
    }
    check(ui::tab_scroll() == 0.0, "滚到头停在开头");
    ui::wheel(300.0, 18.0, -120);
    check(ui::tab_scroll() > 0.0, "滚轮向下：往后滚");
    // 滚动之后，左边距不算标签（起因见文件头）
    ui::move_to(tabbar::TAB_START - 4.0, 18.0);
    check(ui::hover().0 == Target::None, "滚动之后左边距不算标签");
    // 切到第一个：滚回开头；再切到最后一个：滚到底
    ui::post_action(shell::Action::Select, 0);
    support::run_for(30);
    check(ui::tab_scroll() == 0.0, "切到第一个标签：滚回开头");
    ui::post_action(shell::Action::Select, -1);
    support::run_for(30);
    check(ui::tab_scroll() == max, "切到最后一个标签：滚到底");

    // ---- 关掉所有标签：最后一个关掉时程序自己退出 ----
    for _ in 0..30 {
        ui::post_action(shell::Action::CloseCurrent, 0);
    }
    std::thread::sleep(Duration::from_millis(10));
    support::finish_after_quit();
}
