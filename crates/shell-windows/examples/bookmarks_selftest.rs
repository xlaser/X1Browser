//! 收藏自检——窗口不上屏，不联网（只打自检自带的回环小网站）：
//!
//!   cargo run -p shell-windows --example bookmarks_selftest
//!
//! 通过标准：
//! - 工具栏的星标是收藏抽屉的入口；「添加当前页」把当前页加进去，收过的、起始页加不了；Ctrl+D 收藏 / 取消；
//! - 浏览模式：点一行打开那条收藏——「新标签打开」关着就在当前标签打开，开着开新标签，
//!   空白的新标签页就地复用；没固定的抽屉打开后收起、固定的不收；右键菜单的三项；收藏多了能卷；
//! - 编辑模式：复选框、全选行、上移 / 下移、行尾删除、删除所选；退出时清空选中，重新打开回到浏览模式；
//! - 「编辑收藏」对话框：改标题和网址、没写协议的网址补 https://、标题空了用网址、
//!   网址和别的收藏重复时提示并保持原样；
//! - 收藏栏：常显时占着一行、页面在它下面，点按钮打开收藏，放不下的收进「»」；
//!   自动隐藏时鼠标到地址栏上滑出、停在栏上不收、离开半秒后收回；关掉之后什么都不占；全屏时不显示。
//!
//! 弹出菜单、对话框、系统提示在自检里都不真弹：菜单走「相当于选了第 N 项」的入口，
//! 对话框的答案事先摆好（dialog 的 auto_answer），提示只记文字。

mod support;

use shell_windows::bookmark_bar::{self, Hit};
use shell_windows::bookmark_bar::testing as bar;
use shell_windows::bookmarks_panel::testing as bm;
use shell_windows::bookmarks_panel::{BarAction, ROW_H};
use shell_windows::dialog::testing as dlg;
use shell_windows::drawer::Drawer;
use shell_windows::gfx::Rect;
use shell_windows::overlay::testing as ov;
use shell_windows::shell::{self, Action};
use shell_windows::tabbar::TABBAR_H;
use shell_windows::toolbar::{self, Tool};
use shell_windows::win::testing as win_test;
use shell_windows::win::Scale;
use shell_windows::window::testing as ui;
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_RETURN};

/// 顶部一条（标签栏 + 工具栏）的高度，也是收藏栏的顶边
const TOP: f32 = TABBAR_H + toolbar::TOOLBAR_H;
type Spot = (f32, f32);

fn current() -> Option<shell::testing::Current> {
    shell::testing::current()
}

/// 收藏列表：(标题, 网址)，按顺序
fn list() -> Vec<(String, String)> {
    shell::bookmarks().into_iter().map(|b| (b.title, b.url)).collect()
}

fn urls() -> Vec<String> {
    list().into_iter().map(|(_, u)| u).collect()
}

/// 一行里的网址（取网址最后一段，比长短不一的地址好读）
fn tails() -> Vec<String> {
    urls().iter().map(|u| u.rsplit('/').next().unwrap_or("").to_string()).collect()
}

/// (a, b, …) 排好序之后的网址
fn sorted_of(urls: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
    v.sort();
    v
}

/// 点工具栏上的一个按钮，等它的动作处理完（动作是投递给窗口过程的）
fn click_tool(tool: Tool) {
    let (x, y) = tool.origin(ui::window_width());
    ui::click(x + toolbar::BTN_W / 2.0, TABBAR_H + y + toolbar::BTN_H / 2.0);
    support::run_for(40);
}

/// 矩形的中心
fn spot_of(r: Option<Rect>) -> Option<Spot> {
    r.map(|r| (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0))
}

/// 在浮层的某个位置点一下左键，让消息处理完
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

/// 投递一个动作，等它处理完
fn act(action: Action) {
    ui::post_action(action, 0);
    support::run_for(40);
}

/// 打开收藏抽屉（开着就不动），回到浏览模式
fn open_bookmarks() {
    if shell::testing::drawer() != Some(Drawer::Bookmarks) {
        click_tool(Tool::Star);
    }
    if bm::editing() {
        bm::toggle_edit();
    }
}

/// 把图钉点成想要的状态
fn set_pinned(want: bool) {
    open_bookmarks();
    if shell::testing::drawer_pinned() != want {
        let (_, r) = ov::parts().0.expect("抽屉的矩形");
        let p = shell_windows::drawer::pin_rect(r.2);
        ov::click(r.0 + p.0 + p.2 / 2.0, r.1 + p.1 + p.3 / 2.0);
    }
    assert_eq!(shell::testing::drawer_pinned(), want);
}

/// 回到只有一个标签、停在 `url` 上
fn one_tab(url: &str, what: &str) {
    while shell::testing::tab_count() > 1 {
        act(Action::CloseCurrent);
    }
    go(url, what);
}

/// 当前标签的页面在窗口里的位置（设备像素）；页面还没建好是 None
fn page_top() -> Option<i32> {
    shell::testing::webview_bounds().map(|b| b.top)
}

/// 当前窗口的缩放
fn px(v: f32) -> i32 {
    Scale::for_window(shell_windows::window::window()).px(v)
}

fn main() {
    support::init();
    let page = |i: usize| format!("/s{i}");
    let mut pages: Vec<(String, String)> = Vec::new();
    for i in 0..8 {
        pages.push((page(i), format!("<!doctype html><html><head><title>Site {i}</title></head><body>{i}</body></html>")));
    }
    for (path, title) in [("/a", "Page A"), ("/b", "Page B"), ("/c", "Page C")] {
        pages.push((path.to_string(), format!("<!doctype html><html><head><title>{title}</title></head><body>{title}</body></html>")));
    }
    let pages: Vec<(&str, &str)> = pages.iter().map(|(p, h)| (p.as_str(), h.as_str())).collect();
    let home = support::site(&pages);
    let (a, b, c) = (format!("{home}/a"), format!("{home}/b"), format!("{home}/c"));
    let site = |i: usize| format!("{home}/s{i}");
    check(ui::hidden_window(Some(a.clone())), "建窗口，打开页面 A");
    support::wait(20_000, "页面 A 加载完", || current().is_some_and(|x| x.url == a && !x.loading));
    // 标题是轮询时读来的，比导航完成晚一点：收藏用的是当时的标题，先等它到
    support::wait(5_000, "页面 A 的标题到了", || shell::tab_titles().0.first().map(String::as_str) == Some("Page A"));
    shell::testing::clear_bookmarks();
    check(list().is_empty(), "自检从一份空的收藏开始");

    // ---- 入口：工具栏的星标 ----
    click_tool(Tool::Star);
    check(shell::testing::drawer() == Some(Drawer::Bookmarks), "点星标：收藏抽屉打开");
    check(!bm::editing(), "打开时是浏览模式");
    check(bm::row_rect(0).is_some() && bm::bar_button(BarAction::AddCurrent).is_some(), "面板排出来了");
    click_tool(Tool::Star);
    check(shell::testing::drawer().is_none(), "再点一次：收起");

    // ---- 添加当前页 / Ctrl+D ----
    open_bookmarks();
    click(spot_of(bm::bar_button(BarAction::AddCurrent)), "「+ 添加当前页」");
    check(list() == [("Page A".to_string(), a.clone())], "当前页加进收藏，标题是页面标题");
    click(spot_of(bm::bar_button(BarAction::AddCurrent)), "再点一次「添加当前页」");
    check(urls() == [a.clone()], "收过的不再重复加");
    go(&b, "打开页面 B");
    click(spot_of(bm::bar_button(BarAction::AddCurrent)), "「+ 添加当前页」");
    check(urls() == [a.clone(), b.clone()], "B 也加进来，排在后面");
    act(Action::ToggleBookmark);
    check(urls() == [a.clone()], "Ctrl+D：当前页已经收过 → 取消");
    act(Action::ToggleBookmark);
    check(urls() == [a.clone(), b.clone()], "再按一次：又收回来，排在最后");
    check(shell::testing::add_bookmark(&c, "Page C"), "再加一条 C");
    check(urls() == [a.clone(), b.clone(), c.clone()], "一共三条");

    // ---- 浏览模式：点一行打开 ----
    go(&c, "当前标签停在 C");
    set_pinned(false);
    click(spot_of(bm::row_rect(0)), "第 1 条收藏（A）");
    support::wait(20_000, "点收藏后在当前标签打开", || {
        current().is_some_and(|x| x.url == a && !x.loading)
    });
    check(shell::testing::drawer().is_none(), "没固定的抽屉：打开后收起");
    check(shell::testing::tab_count() == 1, "「新标签打开」关着：不开新标签");

    open_bookmarks();
    set_pinned(true);
    let r = bm::row_rect(1).expect("第 2 行");
    ov::move_to(r.0 + 100.0, r.1 + 10.0);
    check(bm::hover_row() == Some(1), "移到一行上：悬停在这一行");
    click(Some((r.0 + 100.0, r.1 + 30.0)), "第 2 条收藏（B）");
    support::wait(20_000, "在当前标签打开 B", || {
        current().is_some_and(|x| x.url == b && !x.loading)
    });
    check(shell::testing::drawer() == Some(Drawer::Bookmarks), "固定的抽屉：打开后不收");

    // 「新标签打开」开着：开新标签；空白的新标签页就地复用
    shell::testing::set_pref(|p| p.new_tab_links = true);
    let n = shell::testing::tab_count();
    click(spot_of(bm::row_rect(0)), "「新标签打开」开着，点 A");
    support::wait(20_000, "开新标签打开 A", || {
        shell::testing::tab_count() == n + 1 && current().is_some_and(|x| x.url == a && !x.loading)
    });
    act(Action::NewTab);
    let n = shell::testing::tab_count();
    support::wait(20_000, "新标签页是起始页", || {
        current().is_some_and(|x| x.url == "about:start" && !x.loading)
    });
    click(spot_of(bm::bar_button(BarAction::AddCurrent)), "起始页上点「添加当前页」");
    check(shell::testing::tab_count() == n && urls() == [a.clone(), b.clone(), c.clone()], "起始页加不进收藏");
    click(spot_of(bm::row_rect(2)), "空白的新标签页上点 C");
    support::wait(20_000, "就地打开 C", || {
        shell::testing::tab_count() == n && current().is_some_and(|x| x.url == c && !x.loading)
    });
    check(shell::testing::tab_count() == n, "空白的新标签页就地复用，不再开新的");
    shell::testing::set_pref(|p| p.new_tab_links = false);
    one_tab(&c, "回到一个标签，停在 C");

    // ---- 右键菜单（不真弹：按位置算出作用到哪一条，再按「选了第 N 项」执行）----
    open_bookmarks();
    let r = bm::row_rect(1).expect("第 2 行");
    check(bm::context_url(r.0 + 100.0, r.1 + 20.0).as_deref() == Some(b.as_str()), "在第 2 条上点右键：作用到这一条");
    check(bm::context_url(r.0 + 100.0, r.1 + ROW_H * 4.0).is_none(), "空白处点右键：什么都不算");
    check(bm::context_url(r.0 + 100.0, 10.0).is_none(), "顶部一条上点右键：也不算");
    set_pinned(false);
    bm::context_pick(&a, 2);
    support::wait(20_000, "「在当前标签页打开」", || {
        current().is_some_and(|x| x.url == a && !x.loading)
    });
    check(shell::testing::drawer().is_none(), "没固定：打开后抽屉收起");
    let n = shell::testing::tab_count();
    bm::context_pick(&b, 1);
    support::wait(20_000, "「在新标签页打开」", || {
        shell::testing::tab_count() == n + 1 && current().is_some_and(|x| x.url == b && !x.loading)
    });
    act(Action::CloseCurrent);
    check(shell::testing::tab_count() == n, "关掉新开的标签");

    // ---- 编辑模式 ----
    open_bookmarks();
    click(spot_of(bm::bar_button(BarAction::ToggleEdit)), "「编辑」");
    check(bm::editing(), "进入编辑模式");
    check(bm::bar_button(BarAction::AddCurrent).is_none(), "编辑模式没有「添加当前页」");
    check(bm::bar_button(BarAction::DeleteSelected).is_some(), "换成「删除所选」");
    click(spot_of(bm::check_box(1)), "第 2 行的复选框");
    check(bm::selected() == [b.clone()], "勾上第 2 条");
    let r = bm::row_rect(0).expect("第 1 行");
    click(Some((r.0 + 120.0, r.1 + 8.0)), "编辑模式下点第 1 行的空白");
    check(bm::selected() == sorted_of(&[&a, &b]), "点行内空白也是勾选");
    click(Some((r.0 + 120.0, r.1 + 8.0)), "再点一次");
    check(bm::selected() == [b.clone()], "再点：取消");
    click(spot_of(bm::header_check()), "「全选」行");
    check(bm::selected() == sorted_of(&[&a, &b, &c]), "全选");
    click(spot_of(bm::header_check()), "「全选」行");
    check(bm::selected().is_empty(), "再点：全不选");
    // 上移 / 下移
    click(spot_of(bm::row_button(1, 1)), "第 2 条的上移");
    check(tails() == ["b", "a", "c"], "上移一位");
    click(spot_of(bm::row_button(0, 2)), "第 1 条的下移");
    check(tails() == ["a", "b", "c"], "下移一位：回到原位");
    click(spot_of(bm::row_button(0, 1)), "第 1 条的上移");
    check(tails() == ["a", "b", "c"], "已经在最上面：不动");
    // 行尾删除
    click(spot_of(bm::row_button(2, 3)), "第 3 条的删除");
    check(tails() == ["a", "b"], "删掉这一条");
    // 删除所选
    click(spot_of(bm::check_box(0)), "勾上第 1 条");
    click(spot_of(bm::bar_button(BarAction::DeleteSelected)), "「删除所选」");
    check(tails() == ["b"], "只删选中的那条");
    check(
        bm::selected().is_empty() && shell::status().as_deref() == Some("✓ 已删除所选收藏"),
        format!("选中清空，给出提示（{:?}）", shell::status()),
    );
    click(spot_of(bm::bar_button(BarAction::ToggleEdit)), "「完成」");
    check(!bm::editing() && bm::selected().is_empty(), "退出编辑模式");
    // 重新打开抽屉：回到浏览模式，勾选清空
    click(spot_of(bm::bar_button(BarAction::ToggleEdit)), "「编辑」");
    click(spot_of(bm::check_box(0)), "勾一条");
    check(bm::selected() == [b.clone()], "退出前先勾上一条");
    shell::hide_drawer();
    click_tool(Tool::Star);
    check(!bm::editing() && bm::selected().is_empty(), "重新打开抽屉：回到浏览模式，勾选清空");

    // ---- 收藏多了：滚轮卷 ----
    for i in 0..20 {
        shell::testing::add_bookmark(&format!("{}/x{i}", home), &format!("X {i}"));
    }
    let before = bm::row_rect(20).expect("最后一条");
    check(before.1 + before.3 > 800.0, format!("最后一条在窗口下面：看不全（底边 {}）", before.1 + before.3));
    let (x, y) = (before.0 + 100.0, 400.0);
    ov::wheel(x, y, -2400);
    check(bm::scroll_offset() > 0.0, "滚轮向下：列表卷上去");
    let after = bm::row_rect(20).expect("最后一条");
    check(after.1 + after.3 <= 800.0 + 0.001, format!("最后一条进到可视区（底边 {}）", after.1 + after.3));
    ov::wheel(x, y, 2400);
    check(bm::scroll_offset() == 0.0, "滚轮向上：回到顶部");

    // ---- 「编辑收藏」对话框（不真弹：答案事先摆好）----
    shell::hide_drawer();
    shell::testing::clear_bookmarks();
    shell::testing::add_bookmark(&b, "Page B");
    shell::testing::add_bookmark(&a, "Page A");
    dlg::silence_alerts(true);
    dlg::auto_answer(Some(vec!["新标题".to_string(), "example.com/new".to_string()]));
    bm::context_pick(&b, 3);
    let new = "https://example.com/new".to_string();
    check(
        list() == [("新标题".to_string(), new.clone()), ("Page A".to_string(), a.clone())],
        format!("标题和网址都改了；没写协议的网址补上 https://：{:?}", list()),
    );
    // 对话框本身：建出来、输入框里是原值、按确定 / 取消
    let form = shell_windows::dialog::Form {
        title: "编辑收藏",
        text: "可以修改标题和网址",
        fields: vec![("标题", "新标题".to_string()), ("网址", new.clone())],
        ok: "确定",
        cancel: "取消",
    };
    let owner = shell_windows::window::window();
    check(dlg::open_dialog(owner, &form), "建出对话框（不上屏）");
    check(dlg::fields() == ["新标题", new.as_str()], "输入框里是原来的标题和网址");
    // 逻辑尺寸 400×190。从设备像素换算回来时带着取整的零头（显示缩放 125% 时高是 190.4）
    let (w, h) = dlg::client_size();
    check((w - 400.0).abs() < 0.5 && (h - 190.0).abs() < 0.5, format!("大小：{:?}", dlg::client_size()));
    check(dlg::button(true).0 > dlg::button(false).0 && dlg::button(true).1 == dlg::button(false).1, "「确定」在「取消」右边");
    dlg::set_field(1, "another.example/path");
    check(
        dlg::finish_dialog(true) == Some(vec!["新标题".to_string(), "another.example/path".to_string()]),
        "按确定：交回两个输入框的内容",
    );
    check(dlg::open_dialog(owner, &form), "再建一个");
    // 退格是编辑文字的：只删光标前的一个字，不该把对话框关掉（早先退格也被当成了「取消」）
    dlg::field_key(0, VK_BACK);
    check(dlg::fields() == ["新标", new.as_str()], "标题里按退格：删掉一个字");
    // 对话框里的输入框不设「第一次点进来就全选」（那是地址栏的事）：点一下，光标落在点击处
    dlg::field_click(0, 12, 5);
    let selection = dlg::field_selection(0);
    check(
        selection.is_some_and(|(from, to)| from == to),
        format!("对话框的输入框里点一下：光标落在点击处，不全选（选区 {selection:?}）"),
    );
    check(
        dlg::finish_dialog(true) == Some(vec!["新标".to_string(), new.clone()]),
        "按过退格之后对话框还开着：按确定，交回删过的标题",
    );
    check(dlg::open_dialog(owner, &form), "再建一个");
    check(dlg::finish_dialog(false).is_none(), "按取消：什么都不交回");
    // 标题空了：用网址当标题；网址空了：保持原来的
    dlg::auto_answer(Some(vec!["".to_string(), "https://x.test/".to_string()]));
    bm::context_pick(&new, 3);
    check(
        list()[0] == ("https://x.test/".to_string(), "https://x.test/".to_string()),
        format!("标题留空：用网址当标题（{:?}）", list()[0]),
    );
    dlg::auto_answer(Some(vec!["只有标题".to_string(), "".to_string()]));
    bm::context_pick("https://x.test/", 3);
    check(
        list()[0] == ("只有标题".to_string(), "https://x.test/".to_string()),
        "网址留空：网址不变，只改标题",
    );
    dlg::auto_answer(None);
    bm::context_pick("https://x.test/", 3);
    check(list()[0].0 == "只有标题", "按取消：保持原样");
    // 网址和别的收藏重复：提示一句，保持原样
    dlg::auto_answer(Some(vec!["重复".to_string(), a.clone()]));
    bm::context_pick("https://x.test/", 3);
    check(dlg::alerts() == ["这个网址已经在收藏里了"], "网址和别的收藏重复：提示一句");
    check(list()[0].0 == "只有标题" && list()[1].1 == a, "这一条保持原样");

    // ---- 收藏栏：常显 ----
    shell::hide_drawer();
    shell::testing::clear_bookmarks();
    // 八条标题很长的收藏：每个按钮都顶到宽度上限，1200 宽的窗口放不下
    for i in 0..8 {
        shell::testing::add_bookmark(&site(i), &format!("第{i}条：一个很长很长的标题用来把收藏栏挤满"));
    }
    bar::set_prefs(true, false);
    let width = ui::window_width();
    check(
        bar::height() == bookmark_bar::BAR_H && bar::visible_rect() == Some((0.0, TOP, width, bookmark_bar::BAR_H)),
        format!("常显：一直展开，贴在地址栏下面（{:?}）", bar::visible_rect()),
    );
    check(page_top() == Some(px(TOP + bookmark_bar::BAR_H)), format!("页面让出一行，从收藏栏下面开始（{:?}）", page_top()));
    check(ov::visible() && ov::in_region(600.0, TOP + 14.0), "收藏栏这一块在浮层上：点得到");
    check(!ov::in_region(600.0, TOP + bookmark_bar::BAR_H + 20.0), "页面区域不归浮层：鼠标穿到页面");
    let (b0, b1) = (bar::button(0).expect("第 1 个按钮"), bar::button(1).expect("第 2 个按钮"));
    check(b0.0 == bookmark_bar::START_X && b1.0 > b0.0 + b0.2, "按钮从左往右排，中间留缝");
    check(bar::overflow_items() == [4, 5, 6, 7], format!("放不下的收进「»」：{:?}", bar::overflow_items()));
    let more = bar::more_button().expect("「»」");
    check(more.2 == bookmark_bar::OVERFLOW_W && more.0 + more.2 <= width - 8.0 + 0.001, "「»」贴着右端");
    check(bar::button(4).is_none(), "收进「»」的收藏在栏上没有按钮");
    ov::move_to(b0.0 + 10.0, b0.1 + 12.0);
    check(bar::hover() == Some(Hit::Bookmark(0)), "移到按钮上：悬停");
    check(shell_windows::tooltip::attached(shell_windows::overlay::hwnd()), "tooltip 控件已挂到浮层");
    let tip = shell_windows::tooltip::text(shell_windows::overlay::hwnd()).unwrap_or_default();
    check(
        tip == format!("{}\n{}", shell::bookmarks()[0].title, shell::bookmarks()[0].url),
        "收藏按钮 tooltip 是完整标题和完整网址",
    );
    // 提示贴着按钮的正下方，不跟着鼠标：鼠标偏上时跟着鼠标的提示会压在按钮上
    check(
        shell_windows::tooltip::placed_below(shell_windows::overlay::hwnd()),
        "收藏按钮的 tooltip 贴着按钮的正下方，不跟着鼠标走",
    );
    // 鼠标偏上、偏下：提示的文字和摆法都不变
    ov::move_to(b0.0 + 10.0, b0.1 + 1.0);
    check(
        shell_windows::tooltip::text(shell_windows::overlay::hwnd()).as_deref() == Some(tip.as_str())
            && shell_windows::tooltip::placed_below(shell_windows::overlay::hwnd()),
        "鼠标贴着按钮上沿：提示还是那一个，还贴在按钮正下方",
    );
    ov::move_to(b0.0 + 10.0, b0.1 + b0.3 - 1.0);
    check(
        shell_windows::tooltip::text(shell_windows::overlay::hwnd()).as_deref() == Some(tip.as_str())
            && shell_windows::tooltip::placed_below(shell_windows::overlay::hwnd()),
        "鼠标贴着按钮下沿：提示还是那一个，还贴在按钮正下方",
    );
    ov::move_to(b1.0 + 10.0, b1.1 + 12.0);
    check(bar::hover() == Some(Hit::Bookmark(1)), "移到下一个：换一个");
    ov::move_to(more.0 + 14.0, more.1 + 12.0);
    check(bar::hover() == Some(Hit::More), "移到「»」上");
    check(shell_windows::tooltip::text(shell_windows::overlay::hwnd()).as_deref() == Some("更多收藏"), "「»」的 tooltip 是「更多收藏」");
    check(
        shell_windows::tooltip::placed_below(shell_windows::overlay::hwnd()),
        "「»」的 tooltip 也贴着按钮正下方",
    );
    // 点按钮：打开那条收藏（当前标签是真实页面、「新标签打开」关着 → 就地打开）
    let n = shell::testing::tab_count();
    ov::click(b1.0 + b1.2 / 2.0, b1.1 + b1.3 / 2.0);
    support::wait(20_000, "点收藏栏的按钮打开收藏", || {
        shell::testing::tab_count() == n && current().is_some_and(|x| x.url == site(1) && !x.loading)
    });
    // 按下去、挪到别的按钮上再松开：不算点击
    let before = current().map(|x| x.url);
    ov::move_to(b0.0 + 10.0, b0.1 + 12.0);
    ov::left_down(b0.0 + 10.0, b0.1 + 12.0);
    ov::move_to(b1.0 + 10.0, b1.1 + 12.0);
    ov::left_up(b1.0 + 10.0, b1.1 + 12.0);
    support::run_for(60);
    check(current().map(|x| x.url) == before, "按下去、挪到别的按钮上再松开：不算点击");
    // 鼠标走到页面上：悬停清掉
    ov::move_to(600.0, TOP + 200.0);
    check(bar::hover().is_none(), "鼠标离开栏：悬停清掉");
    check(shell_windows::tooltip::text(shell_windows::overlay::hwnd()).is_none(), "离开栏：tooltip 也收掉");
    // 真走一次「»」菜单：标题不截断，每一项都带网站图标（没有图标时是地球）
    let more = bar::more_button().expect("「»」");
    win_test::menu_choice(Some(0));
    ov::click(more.0 + more.2 / 2.0, more.1 + more.3 / 2.0);
    support::run_for(40);
    win_test::menu_choice(None);
    let menu = win_test::last_menu();
    check(
        menu.len() == 4 && menu[0].0 == shell::bookmarks()[4].title && menu.iter().all(|(_, icon)| *icon),
        format!("「»」菜单显示完整标题并带网站图标（{:?}）", menu),
    );
    // 「»」菜单里的四项
    bar::overflow_pick(4, 1);
    support::wait(20_000, "「»」→ 打开", || {
        current().is_some_and(|x| x.url == site(4) && !x.loading)
    });
    let n = shell::testing::tab_count();
    bar::overflow_pick(5, 2);
    support::wait(20_000, "「»」→ 在新标签页打开", || {
        shell::testing::tab_count() == n + 1 && current().is_some_and(|x| x.url == site(5) && !x.loading)
    });
    act(Action::CloseCurrent);
    check(shell::testing::tab_count() == n, "关掉新开的标签");
    dlg::auto_answer(Some(vec!["改过的".to_string(), site(5)]));
    bar::overflow_pick(5, 3);
    check(shell::bookmarks()[5].title == "改过的", "「»」→ 编辑…：改了标题");
    bar::overflow_pick(6, 4);
    check(list().len() == 7 && tails() == ["s0", "s1", "s2", "s3", "s4", "s5", "s7"], "「»」→ 删除");
    // 窗口变宽：放不下的回到栏上；变窄：收进去
    ui::resize(2400.0, 800.0);
    check(bar::overflow_items().is_empty() && bar::more_button().is_none(), format!("窗口够宽：全部放得下，「»」不见（{:?}）", bar::overflow_items()));
    ui::resize(700.0, 600.0);
    check(bar::overflow_items() == [2, 3, 4, 5, 6], format!("窗口变窄：只剩两个放得下（{:?}）", bar::overflow_items()));
    ui::resize(1200.0, 800.0);
    check(bar::overflow_items() == [4, 5, 6], format!("窗口恢复：四个放得下（{:?}）", bar::overflow_items()));

    // ---- 收藏栏：自动隐藏 ----
    bar::set_prefs(true, true);
    // 刚才常显着呢：换成自动隐藏后鼠标不在栏上，就按计划收回去
    support::wait(3_000, "从常显换成自动隐藏：鼠标不在栏上，收回去", || bar::height() == 0.0);
    check(bar::visible_rect().is_none(), "自动隐藏：平时收着");
    check(page_top() == Some(px(TOP)), "页面不让位");
    bar::mouse(600.0, 500.0);
    check(!bar::animating(), "鼠标在页面上：不出现");
    bar::mouse(300.0, TOP - 20.0);
    check(bar::animating(), "鼠标到了地址栏上：开始滑出");
    support::wait(2_000, "滑出动画走完", || bar::height() == bookmark_bar::BAR_H);
    check(bar::shown() && !bar::animating(), "停在展开的位置，动画停下");
    check(ov::visible() && ov::in_region(600.0, TOP + 14.0), "露出来的这一块点得到");
    check(ov::bar().map(|r| r.3) == Some(bookmark_bar::BAR_H), "浮层上就是栏这一条");
    // 停在栏上：一直展开
    bar::mouse(600.0, TOP + 14.0);
    support::run_for(1_200);
    check(bar::height() == bookmark_bar::BAR_H && !bar::hide_scheduled(), "鼠标停在栏上：不收");
    // 离开：半秒后收回
    bar::mouse(600.0, 500.0);
    check(bar::hide_scheduled(), "鼠标离开：定下收起的时刻");
    support::wait(3_000, "收回去", || bar::height() == 0.0);
    check(!bar::shown() && bar::visible_rect().is_none(), "收起来之后什么都不占");
    // 不到半秒就回来：不收
    bar::mouse(300.0, TOP - 20.0);
    support::wait(2_000, "再滑出", || bar::height() == bookmark_bar::BAR_H);
    bar::mouse(600.0, 500.0);
    check(bar::hide_scheduled(), "离开");
    support::run_for(200);
    bar::mouse(300.0, TOP - 20.0);
    check(!bar::hide_scheduled(), "半秒之内回到地址栏：收回作废");
    support::run_for(1_200);
    check(bar::height() == bookmark_bar::BAR_H, "还开着");
    // 鼠标停着不动（没有移动消息）：靠轮询发现它已经不在栏上
    bar::park_mouse(600.0, 500.0);
    support::wait(3_000, "轮询发现鼠标不在栏上，收回去", || bar::height() == 0.0);

    // ---- 关掉收藏栏 ----
    bar::set_prefs(false, true);
    check(bar::height() == 0.0 && !bar::animating(), "设置里关掉：收起来");
    bar::mouse(300.0, TOP - 20.0);
    support::run_for(400);
    check(bar::height() == 0.0 && bar::visible_rect().is_none(), "鼠标到地址栏上也不出现");
    check(page_top() == Some(px(TOP)), "页面不让位");

    // ---- 全屏 ----
    bar::set_prefs(true, false);
    act(Action::ToggleFullscreen);
    check(bar::visible_rect().is_none(), "全屏：界面上只有页面，收藏栏不显示");
    act(Action::ToggleFullscreen);
    check(bar::visible_rect().is_some() && bar::height() == bookmark_bar::BAR_H, "退出全屏：回来");

    bar::set_prefs(true, true);
    support::finish();
}
