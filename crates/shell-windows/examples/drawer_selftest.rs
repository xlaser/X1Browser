//! 浮层与抽屉自检——窗口不上屏，不联网（只打自检自带的回环小网站）：
//!
//!   cargo run -p shell-windows --example drawer_selftest
//!
//! 通过标准：
//! - 没有抽屉、没有提示时浮层藏着；开抽屉后浮层显示，窗口区域正好是抽屉 + 调宽带，
//!   区域之外鼠标穿到页面；浮层压在页面的子窗口上面，后建出来的页面也盖不住它；
//! - 图钉：固定后页面内容区让出抽屉的宽度；
//! - 拖调宽带：拖的时候抽屉和页面不动、只有一条示意线跟着鼠标，松手才改宽度并写进设置；
//!   最窄、最宽都有界；拖到一半丢了鼠标就不改；设置抽屉不窄于 440；
//! - 换抽屉互斥，再点一次关掉；
//! - 状态提示：出现时浮层上有它的一块，对鼠标透明（HTTRANSPARENT），3 秒后自己消失；
//! - Esc 关抽屉；点页面收起没固定的抽屉，固定的不动，按在抽屉自己身上不算
//!   （走系统通知父窗口的那条路：真实点击只到得了这里）；
//! - 全屏时浮层不显示，退出全屏后抽屉原样回来。

mod support;

use shell_windows::drawer::{self, Drawer, HeaderHit};
use shell_windows::overlay::{self, testing as ov};
use shell_windows::shell;
use shell_windows::tabbar::TABBAR_H;
use shell_windows::toolbar::{self, Tool};
use shell_windows::win::Scale;
use shell_windows::window::{self, testing as ui};
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{HTCLIENT, HTTRANSPARENT};

const HTCLIENT_I: i32 = HTCLIENT as i32;
const HTTRANSPARENT_I: i32 = HTTRANSPARENT;

/// 此刻抽屉的矩形（逻辑坐标，相对窗口左上角）
fn drawer_rect() -> (f32, f32, f32, f32) {
    let Some((_, r)) = ov::parts().0 else { panic!("抽屉没开着") };
    r
}

/// 图钉按钮的中心
fn pin_at(r: (f32, f32, f32, f32)) -> (f32, f32) {
    let p = drawer::pin_rect(r.2);
    (r.0 + p.0 + p.2 / 2.0, r.1 + p.1 + p.3 / 2.0)
}

/// 页面内容区的右边缘（逻辑像素）
fn page_right() -> f32 {
    let s = Scale::for_window(window::window());
    shell::testing::webview_bounds().map_or(-1.0, |b| s.logical(b.right))
}

/// 页面内容区的顶边（逻辑像素）
fn page_top() -> f32 {
    let s = Scale::for_window(window::window());
    shell::testing::webview_bounds().map_or(-1.0, |b| s.logical(b.top))
}

/// 点工具栏上的一个按钮，等它的动作处理完（动作是投递给窗口过程的）
fn click_tool(tool: Tool) {
    let (x, y) = tool.origin(ui::window_width());
    ui::click(x + toolbar::BTN_W / 2.0, TABBAR_H + y + toolbar::BTN_H / 2.0);
    support::run_for(40);
}

fn open_history() -> (f32, f32, f32, f32) {
    if shell::testing::drawer() != Some(Drawer::History) {
        click_tool(Tool::History);
    }
    assert_eq!(shell::testing::drawer(), Some(Drawer::History));
    drawer_rect()
}

/// 把图钉点成想要的状态
fn set_pinned(want: bool) {
    let r = open_history();
    if shell::testing::drawer_pinned() != want {
        let (x, y) = pin_at(r);
        ov::click(x, y);
    }
    assert_eq!(shell::testing::drawer_pinned(), want);
}

fn main() {
    support::init();
    let home = support::site(&[(
        "/a",
        "<!doctype html><html><head><title>Drawer A</title></head><body>a</body></html>",
    )]);
    let a = format!("{home}/a");
    check(ui::hidden_window(Some(a.clone())), "建窗口，打开一个页面");
    support::wait(20_000, "页面加载完", || {
        shell::testing::current().is_some_and(|c| c.url == a && !c.loading)
    });
    let width = ui::window_width();

    // ---- 没有抽屉、没有提示 ----
    check(!ov::visible(), "没有抽屉时浮层是藏着的");
    check(ui::mouse_hook_installed(), "鼠标钩子装上了（鼠标滑到地址栏上时收藏栏马上展开靠它）");
    check(ui::page_window_exists(), "主窗口底下有了页面的子窗口");

    // ---- 工具栏的历史按钮 ----
    click_tool(Tool::History);
    check(shell::testing::drawer() == Some(Drawer::History), "点历史按钮：历史抽屉打开");
    check(ov::visible(), "浮层显示出来");
    let r = drawer_rect();
    check(
        (r.0 - (width - drawer::DEFAULT_W)).abs() < 0.01 && (r.2 - drawer::DEFAULT_W).abs() < 0.01,
        "抽屉贴着右沿，默认宽 440",
    );
    check(
        (r.1 - (TABBAR_H + toolbar::TOOLBAR_H)).abs() < 0.01 && r.3 > 100.0,
        "抽屉从工具栏下面一直到底边",
    );
    let height = r.1 + r.3;
    check(ov::on_top(), "浮层在页面的子窗口上面");
    check(ov::in_region(r.0 + r.2 / 2.0, r.1 + 200.0), "抽屉那一块在浮层的窗口区域里");
    check(ov::in_region(r.0 - 4.0, r.1 + 200.0), "抽屉左边的调宽带也在");
    check(!ov::in_region(100.0, r.1 + 200.0), "页面那一块不在：鼠标穿到页面");
    check(ov::hit_test(r.0 + 200.0, r.1 + 200.0) == HTCLIENT_I, "抽屉上是客户区");
    check((page_right() - width).abs() < 0.6, "抽屉没固定：页面内容区不让位");

    // ---- 悬停：图钉、调宽带；按住后移开再松开不算点击 ----
    let pin = pin_at(r);
    ov::move_to(pin.0, pin.1);
    check(ov::hover().0 == Some(HeaderHit::Pin), "移到图钉上：悬停在图钉");
    ov::move_to(r.0 - 4.0, r.1 + 200.0);
    check(ov::hover().1, "移到调宽带上");
    ov::left_down(pin.0, pin.1);
    ov::move_to(r.0 + 100.0, r.1 + 22.0);
    ov::left_up(r.0 + 100.0, r.1 + 22.0);
    check(!shell::testing::drawer_pinned(), "按住图钉、移开再松开：不算点了图钉");

    // ---- 图钉：固定 ----
    ov::click(pin.0, pin.1);
    check(shell::testing::drawer_pinned(), "点图钉：抽屉固定");
    check(
        (page_right() - (width - drawer::DEFAULT_W)).abs() < 0.6,
        "固定后页面内容区让出抽屉的宽度",
    );

    // ---- 拖调宽带 ----
    // 拖的过程中抽屉和页面都不动，只有一条示意线跟着鼠标；松手才按线的位置改宽度。
    // 鼠标每动一下就重排一遍的话，页面跟不上，会拖出一串影子
    let (before, page_before) = (drawer_rect(), page_right());
    ov::move_to(r.0 - 4.0, r.1 + 200.0);
    check(ov::guide().is_none(), "还没按下去：没有示意线");
    ov::left_down(r.0 - 4.0, r.1 + 200.0);
    check(ov::guide().is_some_and(|(x, _, _)| (x - r.0).abs() < 0.6), "按下调宽带：示意线落在抽屉现在的左缘上");
    ov::move_to(r.0 - 64.0, r.1 + 200.0);
    let line = ov::guide();
    check(
        line.is_some_and(|(x, y, h)| (x - (width - 500.0)).abs() < 0.6 && (y - r.1).abs() < 0.6 && (h - r.3).abs() < 0.6),
        format!("拖到一半：示意线指在 500 宽的地方，上下和抽屉一样齐（{line:?}）"),
    );
    check(
        drawer_rect() == before
            && shell::testing::drawer_width(Drawer::History) == drawer::DEFAULT_W
            && (page_right() - page_before).abs() < 0.6,
        "拖到一半：抽屉和页面都没动",
    );
    check(shell::testing::prefs().drawer_history_w != 500, "拖到一半：设置还没写");
    ov::left_up(r.0 - 64.0, r.1 + 200.0);
    check(shell::testing::drawer_width(Drawer::History) == 500.0, "往左拖 60：松手后抽屉变宽到 500");
    check(ov::guide().is_none(), "松手：示意线收走");
    check(shell::testing::prefs().drawer_history_w == 500, "松开后宽度写进设置");
    check((page_right() - (width - 500.0)).abs() < 0.6, "页面内容区跟着让位");
    let r = drawer_rect();
    check((r.0 - (width - 500.0)).abs() < 0.01 && (r.2 - 500.0).abs() < 0.01, "抽屉矩形跟着变");
    // 往右拖过界：最窄 320
    ov::drag(r.0 - 4.0, r.1 + 200.0, r.0 + 296.0, r.1 + 200.0);
    check(shell::testing::drawer_width(Drawer::History) == 320.0, "往右拖过界：最窄停在 320");
    // 往左拖到没边：给页面留 160。窗口的逻辑宽度在显示缩放不是 100% 时带小数，抽屉的宽度是取整的
    let widest = (width - 160.0).round();
    let r = drawer_rect();
    ov::drag(r.0 - 4.0, r.1 + 200.0, -500.0, r.1 + 200.0);
    check(shell::testing::drawer_width(Drawer::History) == widest, "往左拖过界：给页面留 160");
    // 拖回一个正常的宽度：往右 300。鼠标消息带的是设备像素，显示缩放不是 100% 时逻辑坐标取整后会差
    // 不到 1 个像素，所以挪过的距离按设备像素算
    let r = drawer_rect();
    let s = Scale::for_window(window::window());
    let moved = s.logical(s.px(r.0 + 296.0) - s.px(r.0 - 4.0));
    ov::drag(r.0 - 4.0, r.1 + 200.0, r.0 + 296.0, r.1 + 200.0);
    let got = shell::testing::drawer_width(Drawer::History);
    check(got == (widest - moved).round(), format!("再往右拖 300：{got}（要 {}）", (widest - moved).round()));
    // 拖到一半鼠标捕获被别处抢走（Alt+Tab 之类）：宽度不改，示意线收走
    let (r, kept) = (drawer_rect(), shell::testing::drawer_width(Drawer::History));
    ov::move_to(r.0 - 4.0, r.1 + 200.0);
    ov::left_down(r.0 - 4.0, r.1 + 200.0);
    ov::move_to(r.0 - 54.0, r.1 + 200.0);
    check(ov::guide().is_some_and(|(x, _, _)| (x - (r.0 - 50.0)).abs() < 0.6), "又拖到一半：示意线跟到 50 像素外");
    ov::capture_lost();
    check(
        shell::testing::drawer_width(Drawer::History) == kept && drawer_rect() == r && ov::guide().is_none(),
        "拖到一半丢了鼠标：宽度不改，示意线收走",
    );

    // ---- 后建出来的页面盖不住浮层 ----
    ui::post_action(shell::Action::NewTab, 0);
    support::wait(20_000, "新标签的页面建好", || {
        shell::testing::tab_count() == 2 && shell::testing::current().is_some_and(|c| c.has_webview)
    });
    check(ov::on_top(), "新开一个标签之后，浮层还在页面的子窗口上面");

    // ---- 换抽屉 ----
    click_tool(Tool::Gear);
    check(shell::testing::drawer() == Some(Drawer::Settings), "换开设置抽屉：历史的让位");
    check(ov::visible(), "浮层仍然显示");
    check(shell::testing::drawer_pinned(), "固定状态是各抽屉共用的");
    check(
        shell::testing::drawer_width(Drawer::Settings) >= drawer::min_width(Drawer::Settings),
        "设置抽屉不窄于 440",
    );
    click_tool(Tool::Download);
    check(shell::testing::drawer() == Some(Drawer::Downloads), "换开下载抽屉");
    click_tool(Tool::Download);
    check(shell::testing::drawer().is_none() && !ov::visible(), "再点一次：关掉，浮层藏起来");

    // ---- 状态提示 ----
    shell::set_status("测试提示");
    support::run_for(40);
    check(ov::visible(), "来了状态提示：浮层显示出来");
    let toast = ov::parts().2.expect("提示的矩形");
    check(
        (toast.2 - 270.0).abs() < 0.01 && (toast.1 + toast.3 + 8.0 - height).abs() < 0.6,
        format!(
            "提示贴着右下角（离底边 8）：{} + {}，窗口高 {height}",
            toast.1, toast.3
        ),
    );
    check(
        ov::hit_test(toast.0 + toast.2 / 2.0, toast.1 + toast.3 / 2.0) == HTTRANSPARENT_I,
        "提示对鼠标透明：点它等于点页面",
    );
    support::wait(6_000, "提示 3 秒后自己消失", || shell::status().is_none());
    support::wait(3_000, "没有别的东西了：浮层藏起来", || !ov::visible());

    // ---- Esc 关抽屉 ----
    open_history();
    check(ov::visible(), "再开历史抽屉");
    ov::key(VK_ESCAPE);
    check(shell::testing::drawer().is_none() && !ov::visible(), "Esc：关抽屉");

    // ---- 点页面 ----
    // 按在页面上的鼠标消息不经过主窗口的线程（页面的窗口属于 WebView2 的另一个进程），主窗口只收到系统的
    // 一条「子窗口上按了鼠标键」。自检走同一条路：把指针定在哪个窗口上，再投递这条通知。
    // 2026-12-11 之前这里直接调用背后的函数，而真实点击根本到不了那里（靠的是只看本线程消息的钩子）
    let page = ui::page_window().expect("页面窗口已经建出来了");
    ui::pin_cursor_over(Some(page));
    set_pinned(false);
    ui::child_button_down();
    support::run_for(200);
    check(shell::testing::drawer().is_none(), "点页面：浮着的抽屉收起来");
    set_pinned(true);
    ui::child_button_down();
    support::run_for(200);
    check(shell::testing::drawer() == Some(Drawer::History), "点页面：固定的抽屉不动");
    // 按在抽屉自己身上不算点页面
    set_pinned(false);
    ui::pin_cursor_over(Some(overlay::hwnd()));
    ui::child_button_down();
    support::run_for(200);
    check(shell::testing::drawer() == Some(Drawer::History), "按在抽屉自己身上：不收起");
    set_pinned(true);
    ui::pin_cursor_over(None);

    // ---- 全屏 ----
    let r = open_history();
    ui::post_action(shell::Action::ToggleFullscreen, 0);
    support::run_for(150);
    check(
        !ov::visible() && shell::testing::drawer() == Some(Drawer::History),
        "全屏时浮层不显示，抽屉的开关状态留着",
    );
    check(page_top() == 0.0, "全屏时页面从窗口顶边开始");
    ui::post_action(shell::Action::ToggleFullscreen, 0);
    support::run_for(150);
    check(
        ov::visible() && shell::testing::drawer() == Some(Drawer::History),
        "退出全屏：抽屉原样回来",
    );
    let back = drawer_rect();
    check(
        (back.0 - r.0).abs() < 0.01 && (back.2 - r.2).abs() < 0.01 && (back.1 - r.1).abs() < 0.01,
        "退出全屏：抽屉还在原来的位置、还是那么宽",
    );

    // ---- × 关抽屉 ----
    let close = drawer::close_rect(back.2);
    ov::click(back.0 + close.0 + close.2 / 2.0, back.1 + close.1 + close.3 / 2.0);
    check(shell::testing::drawer().is_none() && !ov::visible(), "点 ×：关抽屉");

    support::finish();
}
