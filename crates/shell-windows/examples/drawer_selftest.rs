//! 浮层与抽屉自检——窗口不上屏，不联网（只打自检自带的回环小网站）：
//!
//!   cargo run -p shell-windows --example drawer_selftest
//!
//! 通过标准：
//! - 没有抽屉、没有提示时浮层藏着；开抽屉后浮层显示，窗口区域正好是抽屉（调宽带在抽屉里侧），
//!   区域之外鼠标穿到页面；浮层压在页面的子窗口上面，后建出来的页面也盖不住它；
//! - 调宽带的指示线画在抽屉最左边一列，抽屉外面浮层一笔都不画；
//! - 图钉：固定后页面内容区让出抽屉的宽度；
//! - 拖调宽带：拖的时候抽屉、列表和页面不动，只摆半透明蒙版——拉宽蓝、变窄红，回到原宽度收起；
//!   松手才按目标宽度重排一次并写进设置。拖动中设置和内存里的宽度都不改；
//!   最窄、最宽都有界；拖到一半丢了鼠标，蒙版收走，宽度停在最后指的地方、照样写进设置；设置抽屉不窄于 440；
//! - 换抽屉互斥，再点一次关掉；
//! - 状态提示：出现时浮层上有它的一块，对鼠标透明（HTTRANSPARENT），3 秒后自己消失；
//! - Esc 关抽屉；点页面收起没固定的抽屉，固定的不动，按在抽屉自己身上不算
//!   （走系统通知父窗口的那条路：真实点击只到得了这里）；
//! - 全屏时浮层不显示，退出全屏后抽屉原样回来。

mod support;

use shell_windows::drawer::{self, Drawer, HeaderHit};
use lite_core::drawer_resize::{Mask, Strip};
use shell_windows::overlay::{self, testing as ov};
use shell_windows::resize_mask;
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

/// 此刻该盖着的蒙版（自检窗口不上屏，只记位置不弹窗）
fn shown_mask() -> Option<(Strip, Mask)> {
    resize_mask::shown(window::window())
}

/// 从 `from` 拖到 `to` 时历史抽屉的目标宽度。鼠标消息按设备像素取整，目标宽度也按同一条规则算
fn drag_target(start_w: f32, from: f32, to: f32) -> f32 {
    let s = Scale::for_window(window::window());
    let dx = s.logical(s.px(to) - s.px(from));
    shell::clamped_drawer_width(Drawer::History, start_w - dx, ui::window_width()) as f32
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
    // 头一次加载要是失败了，右下角会出一句提示、浮层跟着显示 3 秒。下面验的是「没有抽屉时浮层藏着」，
    // 和它没关系：有提示就先单独记一笔，等它没了再往下
    let toast = shell::status();
    check(toast.is_none(), format!("页面加载完没有出错提示（{:?}）", toast));
    if toast.is_some() {
        support::wait(4_000, "出错提示消失", || shell::status().is_none());
    }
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
    check(ov::in_region(r.0 + 4.0, r.1 + 200.0), "抽屉左缘里侧的调宽带也在");
    check(!ov::in_region(r.0 - 3.0, r.1 + 200.0), "抽屉外面的页面上没有浮层：调宽带不占那块地方");
    check(!ov::in_region(100.0, r.1 + 200.0), "页面那一块不在：鼠标穿到页面");
    check(ov::hit_test(r.0 + 200.0, r.1 + 200.0) == HTCLIENT_I, "抽屉上是客户区");
    check((page_right() - width).abs() < 0.6, "抽屉没固定：页面内容区不让位");

    // ---- 调宽带在抽屉里侧：指示线画在抽屉最左边一列，抽屉外面（页面上）浮层一笔都不画 ----
    // 早先调宽带贴在抽屉外面：那一块在浮层的窗口区域里却只有一条线有人画，其余露着上一帧的旧像素，
    // 看着像页面和抽屉之间隔了一条脏带子（2026-12-17）。离屏画的底色是 TEST_BG，看到它就是没画
    let s = Scale::for_window(window::window());
    let (line_x, line_y) = (s.px(r.0), s.px(r.1 + 200.0));
    check(ov::pixel(line_x, line_y) == Some(drawer::EDGE_LINE), "没悬停：抽屉最左边一列是浅灰的指示线");
    check(ov::pixel(line_x - 1, line_y) == Some(ov::TEST_BG), "抽屉左缘往左一列（页面上）：浮层没画");

    // ---- 悬停：图钉、调宽带；按住后移开再松开不算点击 ----
    let pin = pin_at(r);
    ov::move_to(pin.0, pin.1);
    check(ov::hover().0 == Some(HeaderHit::Pin), "移到图钉上：悬停在图钉");
    ov::move_to(r.0 + 4.0, r.1 + 200.0);
    check(ov::hover().1, "移到调宽带上");
    check(
        ov::pixel(line_x, line_y) == Some(drawer::ACCENT) && ov::pixel(line_x + 1, line_y) == Some(drawer::ACCENT),
        "悬停：指示线变蓝、粗一倍，还是从抽屉最左边一列起",
    );
    check(ov::pixel(line_x - 1, line_y) == Some(ov::TEST_BG), "悬停时抽屉外面照样没画");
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

    // ---- 拖调宽带：拖的时候只摆蒙版，松手才重排一次 ----
    // 按下点取抽屉左缘往里 4 像素（调宽带在抽屉里侧）。往左拉宽盖蓝，往右变窄盖红；
    // 抽屉、列表和页面在拖动中都保持不动，目标宽度只记在 Drag 里
    let (before, page_before) = (drawer_rect(), page_right());
    ov::move_to(r.0 + 4.0, r.1 + 200.0);
    check(!ov::dragging(), "还没按下去：没有在拖");
    ov::forget_uncovered();
    ov::left_down(r.0 + 4.0, r.1 + 200.0);
    check(
        ov::dragging() && drawer_rect() == before && (page_right() - page_before).abs() < 0.6 && shown_mask().is_none(),
        "按下调宽带：开始拖，鼠标还没动时抽屉和页面都不动，也没有蒙版",
    );
    ov::move_to(r.0 - 56.0, r.1 + 200.0);
    let target = drag_target(before.2, r.0 + 4.0, r.0 - 56.0);
    check(
        drawer_rect() == before
            && (page_right() - page_before).abs() < 0.6
            && shell::testing::drawer_width(Drawer::History) == before.2,
        "往左拖到一半：抽屉、列表和页面都没重排，内存里的宽度也没改",
    );
    let (strip, kind) = shown_mask().expect("拉宽时有蒙版");
    check(
        kind == Mask::Widen
            && (strip.x - (width - target)).abs() < 0.6
            && (strip.x + strip.w - before.0).abs() < 0.6
            && (strip.y - before.1).abs() < 0.01
            && (strip.h - before.3).abs() < 0.01,
        format!("拉宽：半透明蓝蒙版盖住抽屉左边多出来的那条（{strip:?}）"),
    );
    check(resize_mask::paints() == 0, "自检窗口不上屏：蒙版只记下位置，不弹到桌面上");
    check(lite_core::prefs::Prefs::load().drawer_history_w != target as i32, "拖到一半：设置还没写");
    ov::left_up(r.0 - 56.0, r.1 + 200.0);
    check(!ov::dragging() && shown_mask().is_none(), "松手：不拖了，蒙版收走");
    check(shell::testing::drawer_width(Drawer::History) == target, "松手后才按目标宽度重排抽屉");
    check(lite_core::prefs::Prefs::load().drawer_history_w == target as i32, "松开后宽度写进设置");
    check((page_right() - (width - target)).abs() < 0.6, "页面内容区这时才让位");
    let r = drawer_rect();
    check((r.0 - (width - target)).abs() < 0.01 && (r.2 - target).abs() < 0.01, "抽屉矩形松手后才变");
    check(ov::uncovered() == 0, "往左拉宽：浮层只是多盖住页面，没让出地方，不用补");

    // 往右拖：抽屉和页面仍不动，红蒙版盖住抽屉最左边要去掉的那条。松手才变窄并补干净让出的地方
    let (wide, page_wide) = (drawer_rect(), page_right());
    ov::forget_uncovered();
    ov::left_down(wide.0 + 4.0, wide.1 + 200.0);
    ov::move_to(wide.0 + 104.0, wide.1 + 200.0);
    let target = drag_target(wide.2, wide.0 + 4.0, wide.0 + 104.0);
    let (strip, kind) = shown_mask().expect("变窄时有蒙版");
    check(
        drawer_rect() == wide
            && (page_right() - page_wide).abs() < 0.6
            && shell::testing::drawer_width(Drawer::History) == wide.2,
        "往右拖到一半：抽屉和页面照样没动",
    );
    check(
        kind == Mask::Narrow
            && (strip.x - wide.0).abs() < 0.6
            && (strip.x + strip.w - (width - target)).abs() < 0.6
            && (strip.y - wide.1).abs() < 0.01
            && (strip.h - wide.3).abs() < 0.01,
        format!("变窄：半透明红蒙版盖住抽屉最左边要去掉的那条（{strip:?}）"),
    );
    ov::left_up(wide.0 + 104.0, wide.1 + 200.0);
    check(
        shown_mask().is_none()
            && shell::testing::drawer_width(Drawer::History) == target
            && (page_right() - (width - target)).abs() < 0.6,
        "变窄也在松手时才重排，红蒙版收走",
    );
    let narrow = drawer_rect();
    let s = Scale::for_window(window::window());
    let vacated_px = (s.px(narrow.0) - s.px(wide.0)) * (s.px(wide.1 + wide.3) - s.px(wide.1));
    check(
        ov::uncovered() as i32 == vacated_px,
        format!("松手变窄时让出的地方补干净：{vacated_px} 个像素（补了 {}）", ov::uncovered()),
    );

    // 同一次拖动里左右来回：蒙版跟着换蓝 / 换红 / 收起；抽屉始终不动。回到原宽度松手就不重排、不写盘
    let unchanged = drawer_rect();
    let before_prefs = lite_core::prefs::Prefs::load().drawer_history_w;
    ov::left_down(unchanged.0 + 4.0, unchanged.1 + 200.0);
    ov::move_to(unchanged.0 - 36.0, unchanged.1 + 200.0);
    check(shown_mask().is_some_and(|(_, kind)| kind == Mask::Widen), "来回拖：往左是蓝蒙版");
    ov::move_to(unchanged.0 + 104.0, unchanged.1 + 200.0);
    check(shown_mask().is_some_and(|(_, kind)| kind == Mask::Narrow), "同一次拖动改往右：换成红蒙版");
    ov::move_to(unchanged.0 + 4.0, unchanged.1 + 200.0);
    check(
        shown_mask().is_none() && drawer_rect() == unchanged && shell::testing::drawer_width(Drawer::History) == unchanged.2,
        "拖回原宽度：蒙版收起，抽屉始终没动",
    );
    ov::left_up(unchanged.0 + 4.0, unchanged.1 + 200.0);
    check(
        drawer_rect() == unchanged && lite_core::prefs::Prefs::load().drawer_history_w == before_prefs,
        "在原宽度松手：不重排、不写盘",
    );
    // 往右拖过界：最窄 320。松手变窄时，浮层让出来的地方要补干净
    let (wide, s) = (drawer_rect(), Scale::for_window(window::window()));
    ov::forget_uncovered();
    ov::drag(wide.0 + 4.0, wide.1 + 200.0, wide.0 + 304.0, wide.1 + 200.0);
    check(shell::testing::drawer_width(Drawer::History) == 320.0, "往右拖过界：最窄停在 320");
    let narrow = drawer_rect();
    let vacated_px = (s.px(narrow.0) - s.px(wide.0)) * (s.px(wide.1 + wide.3) - s.px(wide.1));
    check(
        ov::uncovered() as i32 == vacated_px,
        format!("松手变窄让出来的地方补了：{vacated_px} 个像素（补了 {}）", ov::uncovered()),
    );
    // 往左拖到没边：给页面留 160。窗口的逻辑宽度在显示缩放不是 100% 时带小数，抽屉的宽度是取整的
    let widest = (width - 160.0).round();
    let r = drawer_rect();
    ov::drag(r.0 + 4.0, r.1 + 200.0, -500.0, r.1 + 200.0);
    check(shell::testing::drawer_width(Drawer::History) == widest, "往左拖过界：给页面留 160");
    // 拖回一个正常的宽度：往右 300。鼠标消息带的是设备像素，显示缩放不是 100% 时逻辑坐标取整后会差
    // 不到 1 个像素，所以挪过的距离按设备像素算
    let r = drawer_rect();
    let s = Scale::for_window(window::window());
    let moved = s.logical(s.px(r.0 + 304.0) - s.px(r.0 + 4.0));
    ov::drag(r.0 + 4.0, r.1 + 200.0, r.0 + 304.0, r.1 + 200.0);
    let got = shell::testing::drawer_width(Drawer::History);
    check(got == (widest - moved).round(), format!("再往右拖 300：{got}（要 {}）", (widest - moved).round()));
    // 拖到一半鼠标捕获被别处抢走（Alt+Tab 之类）：蒙版收走，宽度停在鼠标最后指的地方，重排一次并写进设置
    let (r, kept) = (drawer_rect(), shell::testing::drawer_width(Drawer::History));
    check(lite_core::prefs::Prefs::load().drawer_history_w as f32 == kept, "上面拖完的宽度已经在设置里");
    ov::move_to(r.0 + 4.0, r.1 + 200.0);
    ov::left_down(r.0 + 4.0, r.1 + 200.0);
    ov::move_to(r.0 - 46.0, r.1 + 200.0);
    let target = drag_target(kept, r.0 + 4.0, r.0 - 46.0);
    check(
        ov::dragging()
            && drawer_rect() == r
            && shell::testing::drawer_width(Drawer::History) == kept
            && shown_mask().is_some_and(|(_, kind)| kind == Mask::Widen),
        "又拖到一半：只有蓝蒙版，抽屉还没动",
    );
    check(
        lite_core::prefs::Prefs::load().drawer_history_w as f32 == kept,
        "拖到一半：设置里还是原来的宽度",
    );
    ov::capture_lost();
    check(
        !ov::dragging()
            && shown_mask().is_none()
            && shell::testing::drawer_width(Drawer::History) == target
            && drawer_rect().2 == target,
        "拖到一半丢了鼠标：蒙版收走，按最后目标宽度重排一次",
    );
    check(
        lite_core::prefs::Prefs::load().drawer_history_w == target as i32,
        "拖到一半丢了鼠标：这个宽度照样写进设置",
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
