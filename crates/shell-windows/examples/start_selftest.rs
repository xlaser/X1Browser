//! 启动、边框与地址栏自检——窗口不上屏，不联网（导航只打自检自带的回环小网站）：
//!
//!   cargo run -p shell-windows --example start_selftest
//!
//! 起因：第一版在真机上启动后，地址栏里只剩「art」两个字母——程序写完地址，光标停在末尾，
//! 输入控件把内容滚到了底，拉宽之后也不滚回来。
//!
//! 通过标准：
//! - 起始页加载完，地址栏从第一个字符开始显示 about:start，窗口标题是页面标题；
//! - 窗口类的大 / 小图标都使用应用图标，不落到系统默认图标；
//! - 自绘边框的几何对：客户区从窗口顶边开始，左右下只少看不见的调整边；
//! - 命中测试对：标签、「+」、最小化 / 关闭是普通客户区，最大化报 HTMAXBUTTON，
//!   标签栏空白处是标题栏，最上面一条是调整大小；
//! - 地址栏的输入控件只占一行文字的高度、在药丸里上下居中（真机上贴顶画偏高，还盖住了聚焦时的上下边线）；
//! - 地址栏回车打开一个网页：地址、标题跟着变；后退 / 前进的状态对，动作也灵；
//! - 地址栏里 Ctrl+A 是全选，全选后接着输入是替换；Ctrl+退格 / Ctrl+Delete 删掉光标旁边的一个词；
//! - 第一次点进地址栏：整段选中（以前只有点到输入框外面的边沿才全选，点到文字上光标就落在点击处）；
//!   已经在地址栏里时再点是定位光标，像 Chrome；
//! - 晚到的页面标题会补进历史；打开过的页面都记进了历史；
//! - 收到「鼠标离开」的通知之后不再登记监视（登记了就是塞满界面线程的消息风暴，真实鼠标会点不了）。

mod support;

use shell_windows::{shell, tabbar, toolbar};
use shell_windows::window::testing as ui;
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_END, VK_HOME, VK_RETURN};

// 命中测试的结果
const HTCLIENT: i32 = 1;
const HTCAPTION: i32 = 2;
const HTMAXBUTTON: i32 = 9;
const HTTOP: i32 = 12;
const HTTOPLEFT: i32 = 13;
const HTTOPRIGHT: i32 = 14;

fn main() {
    support::init();
    let home = support::site(&[
        ("/one", "<!doctype html><html><head><title>Selftest One</title></head><body><h1>one</h1></body></html>"),
        // 第二个页面的标题晚 300 毫秒才改：导航完成后才到的标题
        (
            "/two",
            "<!doctype html><html><head><title>Selftest Two</title></head><body><h1>two</h1>\
             <script>setTimeout(() => { document.title = 'Selftest Two (late)' }, 300)</script></body></html>",
        ),
    ]);
    let (one, two) = (format!("{home}/one"), format!("{home}/two"));

    check(ui::hidden_window(None), "建窗口");
    check(ui::has_app_icon(), "窗口类的大 / 小图标都使用 X1Browser 应用图标");

    // ---- 起始页 ----
    support::wait(20_000, "起始页加载完", || {
        shell::testing::current().is_some_and(|c| c.has_webview && !c.loading)
    });
    check(
        shell::testing::current().is_some_and(|c| c.url == "about:start"),
        "起始页的地址显示成 about:start",
    );
    check(ui::address_text() == "about:start", "地址栏里是 about:start");
    check(ui::address_first_char_x() >= 0, "地址栏内容没有被滚走");
    support::wait(5_000, "起始页的标题到达", || {
        shell::testing::current().is_some_and(|c| c.title == "新标签页")
    });

    // ---- 自绘边框 ----
    let (left, top, right, bottom) = ui::frame_insets();
    check(top == 0, "客户区从窗口顶边开始（标签栏就是标题栏）");
    check(left > 0 && left == right && bottom > 0, "左右下只留出看不见的调整边");

    let width = ui::window_width();
    // 控件只占一行文字的高度、在药丸里上下居中：贴顶画文字会偏高，占满高度还会盖住聚焦时的上下两条边线
    let k = width / ui::client_px().0 as f32;
    let (ex0, ey0, ex1, ey1) = ui::address_rect();
    let ((ex0, ey0), (ex1, ey1)) = ((ex0 as f32 * k, ey0 as f32 * k), (ex1 as f32 * k, ey1 as f32 * k));
    let (ax, ay, aw, ah) = toolbar::address_edit_rect(width);
    let top = tabbar::TABBAR_H + ay;
    let (above, below) = (ey0 - top, top + ah - ey1);
    check(
        (ex0 - ax).abs() < 0.6
            && (ex1 - (ax + aw)).abs() < 0.6
            && ey1 - ey0 < ah - 2.0
            && (above - below).abs() <= 1.0
            && above >= 2.5,
        format!("地址栏的输入控件只占一行文字的高度、在药丸里上下居中（上留白 {above:.0}、下留白 {below:.0}、高 {:.0}）", ey1 - ey0),
    );
    let caption = tabbar::caption_start(width);
    check(ui::hit_test(tabbar::TAB_START + 60.0, 20.0) == HTCLIENT, "标签体是客户区");
    check(ui::hit_test(tabbar::plus_x(1, width) + 18.0, 18.0) == HTCLIENT, "「+」是客户区");
    check(ui::hit_test(caption + 23.0, 18.0) == HTCLIENT, "最小化按钮是客户区");
    check(
        ui::hit_test(caption + tabbar::CAPTION_W * 1.5, 18.0) == HTMAXBUTTON,
        "最大化按钮报 HTMAXBUTTON（Win11 悬停弹贴靠布局）",
    );
    check(ui::hit_test(caption + tabbar::CAPTION_W * 2.5, 18.0) == HTCLIENT, "关闭按钮是客户区");
    check(ui::hit_test(600.0, 20.0) == HTCAPTION, "标签栏空白处是标题栏（系统管拖动、贴靠）");
    check(ui::hit_test(600.0, 2.0) == HTTOP, "最上面一条留给上下调整大小");
    let (corner_left, corner_right) = (ui::hit_test(2.0, 2.0), ui::hit_test(width - 2.0, 2.0));
    check(
        corner_left == HTTOPLEFT && corner_right == HTTOPRIGHT,
        format!("顶边两端是斜角（左 {corner_left}，右 {corner_right}；要 {HTTOPLEFT} / {HTTOPRIGHT}）"),
    );
    check(
        ui::hit_test(300.0, 60.0) == HTCLIENT && ui::hit_test(300.0, 300.0) == HTCLIENT,
        "工具栏和内容区是客户区",
    );

    // ---- 地址栏回车打开网页 ----
    ui::set_address_text(&one);
    ui::address_key(VK_RETURN);
    support::wait(15_000, "第一个页面加载完", || {
        shell::testing::current().is_some_and(|c| c.title == "Selftest One" && !c.loading)
    });
    check(ui::address_text() == one, "地址栏显示打开的地址");
    check(ui::address_first_char_x() >= 0, "地址栏从第一个字符开始显示");
    check(
        shell::testing::current().is_some_and(|c| c.can_back && !c.can_forward),
        "从起始页过来：能后退，不能前进",
    );

    // 页面里的脚本跳到第二个页面
    shell::testing::execute(&format!("location.href = '{two}'"));
    support::wait(15_000, "第二个页面加载完", || {
        shell::testing::current().is_some_and(|c| c.url == two && !c.loading)
    });
    support::wait(5_000, "晚到的标题也更新了", || {
        shell::testing::current().is_some_and(|c| c.title == "Selftest Two (late)")
    });
    check(ui::address_text() == two, "跳转后地址栏跟着变");

    // ---- 后退 / 前进 ----
    ui::post_action(shell::Action::Back, 0);
    support::wait(10_000, "后退回到第一个页面", || {
        shell::testing::current().is_some_and(|c| c.title == "Selftest One" && !c.loading)
    });
    check(ui::address_text() == one, "后退后地址栏跟着变");
    check(
        shell::testing::current().is_some_and(|c| c.can_forward),
        "后退之后可以前进",
    );
    ui::post_action(shell::Action::Forward, 0);
    support::wait(10_000, "前进到第二个页面", || {
        shell::testing::current().is_some_and(|c| c.url == two && !c.loading)
    });

    // ---- 地址栏编辑保护：用户改过文字时，后台导航不覆盖；明确的新导航仍照常写回 ----
    let draft = format!("{home}/draft");
    ui::set_address_text(&draft);
    ui::address_user_update();
    shell::testing::execute(&format!("location.href = '{one}'"));
    support::wait(15_000, "编辑地址时页面跳到第一个页面", || {
        shell::testing::current().is_some_and(|c| c.url == one && !c.loading)
    });
    check(ui::address_text() == draft, "用户正在编辑的地址不被后台导航覆盖");
    shell::open_url(&two, false);
    support::wait(15_000, "明确打开第二个页面", || {
        shell::testing::current().is_some_and(|c| c.url == two && !c.loading)
    });
    check(ui::address_text() == two, "明确的新导航结束编辑并写回真实地址");

    // ---- 历史 ----
    // 标题晚到的那条由 0.3 秒一次的轮询补写：让轮询跑过。
    // 库用完就关：句柄留到退出会占着文件，自检的临时目录删不掉
    support::run_for(900);
    let recent: Vec<(String, String)> = {
        let history = lite_core::history::History::open().expect("打开历史库");
        history.recent(10).into_iter().map(|e| (e.url, e.title)).collect()
    };
    check(
        recent.contains(&(one.clone(), "Selftest One".to_string())),
        "第一个页面记进了历史，标题对",
    );
    check(
        recent.contains(&(two.clone(), "Selftest Two (late)".to_string())),
        "第二个页面记进了历史，晚到的标题补上了",
    );
    check(
        !recent.iter().any(|(url, _)| url.starts_with("about:") || url.starts_with("data:")),
        "内部页不记历史",
    );

    // ---- 点一下地址栏 ----
    // 自检窗口不上屏，真的焦点去不了输入框：「有焦点 / 没焦点」靠直接给控件送消息来模拟
    let (left, top, right, bottom) = ui::address_rect();
    // 点在文字中间靠左的地方（输入框客户区的设备像素）
    let (x, y) = (40, (bottom - top) / 2);
    let len = two.len();
    check(ui::address_text() == two && !ui::address_focused(), "起点：地址栏里是当前地址，没有焦点");
    ui::address_click(x, y);
    let (from, to) = ui::address_selection();
    check(
        from == 0 && to == len,
        format!("第一次点进地址栏：整段地址选中，接着输入就是替换（选区 {from}..{to}，共 {len} 个字符）"),
    );
    // 已经在地址栏里（比如刚按过 Ctrl+L、或者刚点过一下）：再点是定位光标，不全选——像 Chrome，
    // 不然鼠标没法把光标放到中间
    ui::address_focus(true);
    check(ui::address_focused() && ui::address_selection() == (0, len), "模拟拿到焦点：聚焦时整段选中");
    ui::address_click(x, y);
    let (from, to) = ui::address_selection();
    check(
        from == to && from > 0 && from < len,
        format!("已经在地址栏里时再点：光标落在点击处，不再全选（光标在 {from}）"),
    );
    // 点到别处再回来：又算是第一次，重新整段选中
    ui::address_focus(false);
    check(!ui::address_focused(), "模拟失去焦点：焦点去了别处");
    ui::address_click(x, y);
    let (from, to) = ui::address_selection();
    check(from == 0 && to == len, format!("离开之后再点进来：又整段选中（选区 {from}..{to}）"));
    check(ui::address_text() == two, "点来点去地址没变");
    let _ = (left, right);

    // ---- 地址栏里的编辑快捷键 ----
    // 敲键时 TranslateMessage 给输入控件送的是字符：Ctrl+A 是 0x01、Ctrl+退格是 0x7F。
    // 系统的单行输入控件两个都不认，由输入框自己接住
    ui::address_char(0x01);
    let (from, to) = ui::address_selection();
    check(
        from == 0 && to == two.len(),
        format!("Ctrl+A：整段地址选中（选区 {from}..{to}，共 {} 个字符）", two.len()),
    );
    // 全选之后接着敲：敲进去的第一个字就替换掉原来的内容
    for c in one.chars() {
        ui::address_char(c as u32);
    }
    check(ui::address_text() == one, "全选后接着输入：原来的内容被替换");
    // Ctrl+退格：删掉光标左边的一个词
    let prefix = &one[..one.rfind('/').map_or(0, |i| i + 1)];
    let head = &one[..4];
    ui::address_char(0x7F);
    let after = ui::address_text();
    check(after == prefix, format!("Ctrl+退格：删掉左边的一个词（剩「{after}」，要「{prefix}」）"));
    check(ui::address_selection() == (prefix.len(), prefix.len()), "Ctrl+退格之后光标还在末尾");
    // Ctrl+Delete：删掉光标右边的一个词（光标先挪到开头）
    ui::address_key(VK_HOME);
    ui::address_delete_word(true);
    let after = ui::address_text();
    check(after == &prefix[head.len()..], format!("Ctrl+Delete：删掉右边的一个词（剩「{after}」，要「{}」）", &prefix[head.len()..]));
    check(ui::address_selection() == (0, 0), "Ctrl+Delete 之后光标还在开头");
    // 把删掉的再敲回去：光标还在开头，先补上 http；再到末尾补上 one
    for c in head.chars() {
        ui::address_char(c as u32);
    }
    check(ui::address_text() == prefix, "开头补上之后又是完整的地址前缀");
    ui::address_key(VK_END);
    for c in one[prefix.len()..].chars() {
        ui::address_char(c as u32);
    }
    check(ui::address_text() == one, "把删掉的再敲回去");
    ui::address_key(VK_RETURN);
    support::wait(15_000, "输入的地址打开", || {
        shell::testing::current().is_some_and(|c| c.url == one && !c.loading)
    });

    // ---- 「离开」的通知不该再登记监视 ----
    // 2026-12-11 真机上鼠标一点就没了反应：两块区域的监视并成一份、收到「离开」又重登记，真实鼠标一进
    // 客户区就成了死循环，界面线程被自己发的消息塞满。自检投递的消息排在前面，所以那时这里的断言全过。
    // 隐藏的窗口上一登记系统就补发「离开」；把「鼠标在窗口上」定住，再数 0.4 秒里一共来了几条
    ui::pin_cursor_over(Some(ui::main_window()));
    let before = ui::leave_notes();
    ui::arm_leave(true);
    support::run_for(400);
    let notes = ui::leave_notes() - before;
    check(notes <= 2, format!("「离开」的通知来了之后没有再登记监视（0.4 秒里 {notes} 条）"));
    ui::pin_cursor_over(None);

    support::finish();
}
