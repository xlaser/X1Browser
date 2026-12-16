//! 多窗口自检——窗口不上屏，不联网（只打自检自带的回环小网站）：
//!
//!   cargo run -p shell-windows --example multiwindow_selftest
//!
//! 覆盖：单标签窗口不可撕离、撕离时的跟随预览卡、撕离成新窗口、每窗口的抽屉状态、
//! 合并回源窗（拖拽 / 标签右键菜单 / 直接调用）、右键动作落在收到右键的窗口上、
//! 关空一个窗口不退出其它窗口、单实例激活、
//! 设置是所有窗口共用的一份（A 改了设置、B 再保存，A 的改动不丢；B 改的排版 A 也跟着变）。

mod support;

use shell_windows::bookmark_bar;
use shell_windows::drawer::Drawer;
use shell_windows::settings_panel::{self, Ctl};
use shell_windows::shell;
use shell_windows::tabbar;
use shell_windows::tear_preview;
use shell_windows::win::Scale;
use shell_windows::window::{self, testing as ui};
use shell_windows::win::testing as win_test;
use support::check;
use std::rc::Rc;
use windows::Win32::Foundation::HWND;

fn loaded(url: &str) -> bool {
    shell::testing::current().is_some_and(|c| c.url == url && !c.loading)
}

fn current_tab(hwnd: HWND) -> Option<Rc<shell::Tab>> {
    let sh = shell::all_shells().into_iter().find(|sh| sh.hwnd == hwnd)?;
    let tabs = sh.tabs.borrow();
    tabs.get(sh.current.get()).cloned()
}

/// 指定窗口的当前标签是不是加载完的 `url`。不看「此刻的当前窗口」是谁：
/// 消息循环一跑，哪个窗口的定时器先到，当前窗口就切到哪个
fn current_loaded(hwnd: HWND, url: &str) -> bool {
    current_tab(hwnd).is_some_and(|tab| *tab.url.borrow() == url && !tab.loading.get())
}

fn current_title(hwnd: HWND) -> String {
    current_tab(hwnd).map_or_else(String::new, |tab| tab.title.borrow().clone())
}

/// 窗口里第 `index` 个标签的页面引擎建好了、也加载完了
fn tab_settled(hwnd: HWND, index: usize) -> bool {
    let Some(sh) = shell::all_shells().into_iter().find(|sh| sh.hwnd == hwnd) else {
        return false;
    };
    let tab = sh.tabs.borrow().get(index).cloned();
    tab.is_some_and(|tab| tab.webview.borrow().is_some() && !tab.loading.get())
}

fn main() {
    support::init();
    let home = support::site(&[
        ("/a", "<!doctype html><html><head><title>Multi A</title></head><body style='margin:0;background:#dcfce7;color:#14532d'><h1>Page A</h1><p>source document</p></body></html>"),
        ("/b", "<!doctype html><html><head><title>Multi B</title></head><body style='margin:0;background:#dbeafe;color:#1e3a8a'><h1>Page B</h1><p>tear-off preview</p></body></html>"),
    ]);
    let (a, b) = (format!("{home}/a"), format!("{home}/b"));
    check(ui::hidden_window(Some(a.clone())), "建第一个窗口，打开 A");
    support::wait(20_000, "A 加载完", || loaded(&a));
    let source = ui::main_window();

    // 单标签：拖出和右键「移到新窗口」都不能换掉原窗口或留下空壳
    let one_w = tabbar::tab_width(1, ui::window_width());
    let one_x = tabbar::TAB_START + one_w / 2.0;
    ui::drag(one_x, 20.0, one_x + 40.0, tabbar::TABBAR_H + 120.0);
    support::run_for(100);
    check(
        shell::testing::window_count() == 1 && ui::main_window() == source && shell::testing::tab_count() == 1 && loaded(&a),
        "单标签拖出不撕离，原窗口和页面都保留",
    );
    check(!tear_preview::testing::active(), "单标签拖出不显示撕离预览卡");
    win_test::menu_choice(Some(1));
    ui::right_down(one_x, 20.0);
    win_test::menu_choice(None);
    check(
        shell::testing::window_count() == 1 && ui::main_window() == source && shell::testing::tab_count() == 1 && loaded(&a),
        "单标签右键「移到新窗口」也不撕离",
    );
    check(!shell::tear_off_tab(0), "统一撕离开口拒绝单标签窗口");

    shell::open_url(&b, true);
    support::wait(20_000, "第一个窗口再开 B", || loaded(&b));
    shell::toggle_drawer(Drawer::History);
    support::run_for(80);
    check(shell::testing::drawer() == Some(Drawer::History), "源窗先开着历史抽屉");
    let draft = "https://draft.example/".to_string();
    ui::set_address_text(&draft);
    ui::address_user_update();

    // 给源页一个 DOM 标记：撕离时其它窗口的就绪回调不能重建、清空这个页面
    shell::testing::switch_tab(0);
    shell::testing::execute("window.__tearSource = 42; document.title = 'Source kept'");
    support::wait(3_000, "源页 DOM 标记已设置", || {
        shell::testing::current().is_some_and(|current| current.title == "Source kept")
    });
    shell::testing::switch_tab(1);
    support::run_for(100);

    // 撕离：预览卡跟随、真实页面截图、取消路径都先逐项停住检查
    let w = tabbar::tab_width(2, ui::window_width());
    let drag_x = tabbar::TAB_START + w + w / 2.0;
    ui::left_down(drag_x, 20.0);
    ui::move_to(drag_x, tabbar::TABBAR_H + 90.0);
    check(
        tear_preview::testing::active() && tear_preview::testing::capture_requested(),
        "多标签拖出：显示预览卡并请求页面快照",
    );
    let first = tear_preview::testing::rect();
    ui::move_to(drag_x + 48.0, tabbar::TABBAR_H + 120.0);
    let second = tear_preview::testing::rect();
    check(
        first.zip(second).is_some_and(|(a, b)| b.0 > a.0 && b.1 > a.1),
        "预览卡跟随指针移动",
    );
    support::wait(10_000, "WebView2 页面预览快照到达", tear_preview::testing::snapshot_ready);
    if let Some(dir) = std::env::var_os("LITE_SELFTEST_SNAP") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("windows-tear-preview.png");
        check(tear_preview::testing::save_png(&path.to_string_lossy()), "离屏保存撕离预览卡");
    }
    ui::move_to(drag_x, 20.0);
    check(!tear_preview::testing::active(), "拖回标签栏：预览卡取消");
    check(shell::testing::window_count() == 1, "拖回标签栏：不生成新窗口");
    ui::move_to(drag_x, tabbar::TABBAR_H + 120.0);
    check(tear_preview::testing::active(), "再次拖出：预览卡重新出现");
    ui::capture_changed();
    check(!tear_preview::testing::active(), "鼠标捕获丢失：预览卡销毁");
    check(shell::testing::window_count() == 1, "鼠标捕获丢失：不生成新窗口");
    ui::left_up(drag_x, tabbar::TABBAR_H + 120.0);

    // 用真实的拖拽消息把第二个标签拖出标签栏并松手，完成撕离
    ui::left_down(drag_x, 20.0);
    ui::move_to(drag_x, tabbar::TABBAR_H + 120.0);
    check(tear_preview::testing::active(), "正式撕离前预览卡存在");
    ui::left_up(drag_x, tabbar::TABBAR_H + 120.0);
    check(!tear_preview::testing::active(), "松手后预览卡销毁");
    support::wait(5_000, "拖出后新窗口出现", || shell::testing::window_count() == 2);
    let second = shell::all_shells().into_iter().find(|sh| sh.hwnd != source).map(|sh| sh.hwnd).expect("撕离出的新窗口");
    support::wait(20_000, "新窗口的 B 加载完", || current_loaded(second, &b));
    check(shell::testing::window_count() == 2, "撕离后有两个窗口");
    window::set_context(second);
    let second = ui::main_window();
    check(shell::testing::tab_count() == 1 && shell::testing::drawer().is_none(), "新窗口只有 B，抽屉不继承源窗状态");
    window::set_context(source);
    check(shell::testing::tab_count() == 1 && loaded(&a), "源窗只剩 A");
    shell::testing::execute("document.title = window.__tearSource === 42 ? 'Source alive' : 'Source lost'");
    support::wait(3_000, "撕离后源窗仍保留原 DOM", || current_title(source) == "Source alive");
    // 等待期间另一个窗口的定时器会把当前窗口切走：接着读抽屉、往地址栏敲草稿之前先切回源窗
    // （漏了这一句时这两项时过时不过：抽屉读成「没开」，草稿敲进了另一个窗口）
    window::set_context(source);
    check(shell::testing::drawer() == Some(Drawer::History), "源窗的历史抽屉还开着");
    ui::set_address_text(&draft);
    ui::address_user_update();
    window::set_context(second);
    shell::testing::execute("document.title = 'Multi B changed'");
    support::run_for(300);
    window::set_context(source);
    check(ui::address_text() == draft, "另一个窗口的回调不会清掉正在输入的地址");

    // 通过标签右键「合并到窗口」回到源窗。真菜单是模态的，开着的时候别的窗口的定时器照跑、
    // 当前窗口会被切走：这里让「弹菜单」的那一刻就把当前窗口换成源窗，动作仍必须落在收到右键的窗口上
    window::set_context(second);
    let flipped = source;
    win_test::menu_opened(move || window::set_context(flipped));
    win_test::menu_choice(Some(100));
    ui::right_down(tabbar::TAB_START + tabbar::tab_width(1, ui::window_width()) / 2.0, 20.0);
    win_test::menu_choice(None);
    win_test::menu_opened_clear();
    support::wait(20_000, "合并后 B 在源窗加载完", || current_loaded(source, &b));
    support::wait(5_000, "空的窗口自己关闭", || shell::testing::window_count() == 1);
    window::set_context(source);
    check(shell::testing::window_count() == 1, "合并后只剩源窗");
    check(shell::testing::tab_count() == 2 && shell::testing::drawer() == Some(Drawer::History), "源窗有 A + B，历史抽屉没丢");
    check(shell::testing::current_index() == 1, "合并回来的 B 是当前标签");

    // 右键菜单「移到新窗口」也走同一实现
    window::set_context(source);
    shell::open_url(&b, true);
    support::wait(20_000, "再次打开 B", || current_loaded(source, &b));
    window::set_context(source);
    win_test::menu_choice(Some(1));
    ui::right_down(tabbar::TAB_START + w + w / 2.0, 20.0);
    win_test::menu_choice(None);
    let second = shell::all_shells().into_iter().find(|sh| sh.hwnd != source).map(|sh| sh.hwnd).expect("右键撕离出的新窗口");
    check(shell::testing::window_count() == 2, "右键「移到新窗口」也撕离成功");

    // 两个窗口都在时，右键「关闭标签」关的是收到右键的窗口里的标签，不是当前窗口（可能已被切走）里的
    window::set_context(source);
    shell::open_url(&b, true);
    support::wait(20_000, "源窗再开一个 B", || current_loaded(source, &b));
    window::set_context(source);
    let flipped = second;
    win_test::menu_opened(move || window::set_context(flipped));
    win_test::menu_choice(Some(2));
    ui::right_down(tabbar::TAB_START + w + w + w / 2.0, 20.0);
    win_test::menu_choice(None);
    win_test::menu_opened_clear();
    check(shell::testing::window_count() == 2, "右键「关闭标签」没有关到别的窗口");
    window::set_context(source);
    check(shell::testing::tab_count() == 2, "右键「关闭标签」关的是收到右键的窗口里的标签");
    window::set_context(second);
    check(shell::testing::tab_count() == 1, "另一个窗口的标签原样保留");

    // ---- 设置是所有窗口共用的一份：窗口 A 改了一项，早就开着的窗口 B 再保存设置，A 的改动不能被盖掉 ----
    // （以前每个窗口各读一份设置放在自己的壳里，B 存盘时把它手里那份旧值整份写回，A 刚改的就没了）
    window::set_context(source);
    check(!shell::history_merge_sites(), "起点：「合并相同网站」关着");
    shell::set_history_merge_sites(true);
    let source_top = shell::testing::webview_bounds().map(|b| b.top);
    window::set_context(second);
    check(shell::history_merge_sites(), "窗口 B 读到的已经是窗口 A 改的值，不用重开窗口");
    // 窗口 B 在设置抽屉里把收藏栏改成常显，点保存
    shell::toggle_drawer(Drawer::Settings);
    check(shell::testing::drawer() == Some(Drawer::Settings), "窗口 B 打开设置抽屉");
    settings_panel::testing::toggle(Ctl::BookmarkAutoHide);
    settings_panel::testing::save();
    window::set_context(second);
    let saved = lite_core::prefs::Prefs::load();
    check(saved.history_merge_sites, "窗口 B 保存之后，窗口 A 改的「合并相同网站」还在设置文件里");
    let bar = Scale::for_window(second).px(bookmark_bar::BAR_H);
    let second_top = shell::testing::webview_bounds().map(|b| b.top);
    check(
        saved.bookmark_bar_visible && !saved.bookmark_bar_auto_hide && second_top == source_top.map(|top| top + bar),
        format!("窗口 B 的收藏栏改成常显：B 的内容区让出 {bar} 像素（{source_top:?} → {second_top:?}）"),
    );
    window::set_context(source);
    let followed = shell::testing::webview_bounds().map(|b| b.top);
    check(
        followed == second_top,
        format!("窗口 A 的收藏栏也跟着常显、内容区已经让位，不用等重新启动（{followed:?}）"),
    );
    // 改回去，不然后面的用例排版不一样
    window::set_context(second);
    shell::toggle_drawer(Drawer::Settings);
    settings_panel::testing::toggle(Ctl::BookmarkAutoHide);
    settings_panel::testing::save();
    window::set_context(source);
    check(
        shell::testing::webview_bounds().map(|b| b.top) == source_top,
        "改回去：窗口 A 的内容区顶边回到原处",
    );
    // 接下来的合并是在窗口 B 上做的：当前窗口切回 B
    window::set_context(second);

    // 直接调用合并回去；目标窗销毁后再合并到它：失败，且源标签不丢
    check(shell::testing::merge_tab_into(0, source), "把右键撕离的 B 合并回去");
    window::set_context(source);
    support::wait(5_000, "第二次合并后空窗关闭", || shell::testing::window_count() == 1);
    check(!ui::has_ui_state(second), "空窗销毁后不保留可继承的 UI 状态");
    window::set_context(source);
    let before_invalid_merge = shell::testing::tab_urls();
    let invalid_merge = shell::merge_tab_into(0, second);
    check(
        !invalid_merge && shell::testing::tab_urls() == before_invalid_merge,
        "目标窗已销毁：合并失败且源标签不丢",
    );

    // 没有 WebView 时不能把截图请求闩锁成「已发起」；拖回后原标签可以恢复
    window::set_context(source);
    let sleeping = shell::testing::current_index();
    check(shell::testing::suspend_tab(sleeping), "让被拖标签暂时没有 WebView");
    let sleep_w = tabbar::tab_width(shell::testing::tab_count(), ui::window_width());
    let sleep_x = tabbar::tab_left(sleeping, shell::testing::tab_count(), ui::window_width(), 0.0) + sleep_w / 2.0;
    ui::left_down(sleep_x, 20.0);
    ui::move_to(sleep_x, tabbar::TABBAR_H + 120.0);
    check(
        tear_preview::testing::active() && !tear_preview::testing::capture_requested(),
        "页面未接好：显示占位卡但不闩锁截图请求",
    );
    ui::move_to(sleep_x + 12.0, tabbar::TABBAR_H + 132.0);
    check(!tear_preview::testing::capture_requested(), "页面仍未接好：后续移动允许重试");
    ui::capture_changed();
    ui::left_up(sleep_x + 12.0, tabbar::TABBAR_H + 132.0);
    shell::testing::switch_tab(sleeping);
    support::wait(20_000, "占位预览取消后原标签恢复", || tab_settled(source, sleeping));

    // 单实例：第一次登记互斥体，第二次启动只激活已有窗口，不新增窗口
    window::set_context(source);
    check(!window::activate_existing(), "第一次登记单实例互斥体：按新实例处理");
    check(window::activate_existing(), "第二次启动：激活已有实例");
    check(shell::testing::window_count() == 1, "激活没有新增窗口");

    let target = ui::main_window();
    let alive = unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(target)).as_bool() };
    let posted = window::post_message(windows::Win32::UI::WindowsAndMessaging::WM_CLOSE, 0, 0);
    check(alive && posted, "最后一个空窗销毁后，上下文仍指向存活窗口");
    check(ui::pump_until_quit(3_000), "关窗口后正常退出");
    support::done();
}
