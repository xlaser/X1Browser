//! 网页全屏自检（不上屏；只连本机回环上本次运行自己起的服务器）：
//!
//!   cargo run -p shell-windows --example page_fullscreen_selftest
//!
//! 和 macOS 版的 fullscreen_selftest 用例一一对应。macOS 那边的起因是 WKWebView 默认关着 Fullscreen API
//! （YouTube 提示「你的浏览器不支持全屏模式」）；WebView2 默认就支持，这里守的是同一条底线，
//! 外加全屏期间的布局：
//! 1. 新标签的页面支持 Fullscreen API（document.fullscreenEnabled 等）；
//! 2. 休眠后唤醒、重建过页面引擎的标签同样支持；
//! 3. 页面全屏期间：页面占满整个窗口（标签栏、工具栏、收藏栏都不占位），窗口变大变小它都跟着变，
//!    抽屉和提示都不显示；
//! 4. 退出全屏：页面回到内容区，照常布局；抽屉和还没过期的提示回来。
//!
//! 进全屏要「用户点过」：隐藏窗口收不到真的鼠标，点击走页面引擎的调试协议发（页面认这是用户点的）。
//! 引擎还有一条规则：发起全屏的页面视图得有键盘焦点（SuppressFullscreenFromUnfocusedView）。隐藏的窗口永远
//! 成不了活动窗口、拿不到焦点，所以自检里关掉这一条（浏览器参数要在建窗口之前给），其余照真实链路走：
//! 页面点按钮 → 引擎批准 → 通知壳 → 壳收起界面。真实使用时按钮就是用户点的，焦点本来就在页面上。
//! 按 Esc 退出全屏要页面真的收到按键，隐藏窗口收不到，这里不验（退出走页面的 exitFullscreen）。

mod support;

use shell_windows::drawer::Drawer;
use shell_windows::overlay::testing as ov;
use shell_windows::shell;
use shell_windows::window::{self, testing as ui};
use support::check;
use windows::Win32::Foundation::RECT;

/// YouTube 播放器判定「支持全屏」用的那组属性，外加元素上有没有 requestFullscreen
const API_JS: &str =
    "document.title = 'api:' + JSON.stringify([document.fullscreenEnabled, document.webkitFullscreenEnabled, \
     typeof document.documentElement.requestFullscreen])";
const API_ON: &str = r#"api:[true,true,"function"]"#;

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>fullscreen</title>
<style>html, body { margin: 0; height: 100%; } body { background: #1c62b1; }
#go { position: absolute; left: 40px; top: 40px; width: 200px; height: 80px; font-size: 20px; }
html:-webkit-full-screen body { background: #b1173a; }</style></head>
<body><button id="go">全屏</button>
<script>
const go = document.getElementById('go');
const say = () => { document.title = 'fs:' + (document.fullscreenElement ? 'on' : 'off'); };
go.onclick = () => document.documentElement.requestFullscreen().then(say, () => { document.title = 'fs:rejected'; });
document.addEventListener('fullscreenchange', say);
</script></body></html>"#;

/// 当前标签的地址对、标题对、加载完
fn loaded(url: &str, title: &str) -> bool {
    shell::testing::current().is_some_and(|c| c.url == url && c.title == title && !c.loading)
}

/// 等当前标签的标题以 `prefix` 开头，返回标题
fn wait_title(prefix: &str, what: &str) -> String {
    support::wait(8_000, what, || shell::testing::current().is_some_and(|c| c.title.starts_with(prefix)));
    shell::testing::current().map(|c| c.title).unwrap_or_default()
}

/// 问页面支不支持全屏，返回它的回答
fn ask_api() -> String {
    shell::testing::execute(API_JS);
    wait_title("api:", "页面回答支不支持全屏")
}

/// 页面此刻是不是正好铺满客户区
fn fills_client() -> bool {
    let (w, h) = ui::client_px();
    shell::testing::webview_bounds() == Some(RECT { left: 0, top: 0, right: w, bottom: h })
}

fn main() {
    support::init();
    let site = support::site(&[
        ("/fs", PAGE),
        ("/other", "<!doctype html><html><head><title>other</title></head><body>other</body></html>"),
    ]);
    let (url, other) = (format!("{site}/fs"), format!("{site}/other"));
    // 页面引擎在 hidden_window 里就建起来了：浏览器参数要先给
    shell_windows::webview::testing::browser_args("--disable-features=SuppressFullscreenFromUnfocusedView");
    check(ui::hidden_window(Some(url.clone())), "建窗口，打开带全屏按钮的页面");
    support::wait(15_000, "页面加载完", || loaded(&url, "fullscreen"));

    // ---- 1. 页面支持 Fullscreen API ----
    let answer = ask_api();
    check(answer == API_ON, format!("新标签的页面支持 Fullscreen API（{answer}）"));

    // ---- 2. 休眠唤醒（页面引擎重建过）的标签同样支持 ----
    shell::open_url(&other, true);
    support::wait(15_000, "另一个标签成为当前标签", || loaded(&other, "other"));
    shell::testing::age_tab(0, 31 * 60);
    support::wait(8_000, "后台的那个标签休眠了", || shell::testing::tab_state(0).is_some_and(|s| s.0));
    shell::testing::switch_tab(0);
    support::wait(15_000, "切回来：页面引擎重建、页面重新加载", || loaded(&url, "fullscreen"));
    let answer = ask_api();
    check(answer == API_ON, format!("休眠唤醒后重建的页面同样支持（{answer}）"));
    let before = shell::testing::webview_bounds();
    check(
        before.is_some_and(|r| r.left == 0 && r.top == window::content_top() && r.top > 0),
        "（前提）没全屏时页面在内容区里，界面的高度在它上面",
    );

    // ---- 3. 页面全屏期间 ----
    // 按钮在 (40, 40) 起、200 × 80：点它的中间
    shell::testing::execute("document.title = 'pending'");
    support::run_for(100);
    shell::testing::click_page(140.0, 80.0);
    let title = wait_title("fs:", "页面点了全屏按钮");
    check(title == "fs:on", format!("用户点了按钮，页面进了全屏（{title}）"));
    let entered = support::wait(8_000, "壳跟着收起界面", || window::fullscreen());
    check(entered && fills_client(), "全屏期间页面占满整个客户区（标签栏、工具栏、收藏栏都不占位）");
    check(window::content_top() == 0, "全屏期间界面的顶边在 0：什么都不画");
    // 窗口变大变小：页面始终铺满
    ui::resize(1100.0, 900.0);
    support::run_for(200);
    check(fills_client(), "窗口变大：页面跟着变大，还是铺满");
    ui::resize(900.0, 700.0);
    support::run_for(200);
    check(fills_client(), "窗口缩小：页面跟着缩小，还是铺满");
    // 全屏期间界面上只有页面：抽屉和提示都不显示，抽屉的开关状态留着
    shell::toggle_drawer(Drawer::History);
    shell::set_status("全屏期间的提示");
    support::run_for(150);
    check(
        !ov::visible() && shell::visible_drawer() == Some(Drawer::History),
        "全屏期间抽屉、提示都不显示（抽屉的开关状态留着）",
    );

    // ---- 4. 退出全屏 ----
    shell::testing::execute("document.exitFullscreen()");
    support::wait(8_000, "页面退出全屏", || shell::testing::current().is_some_and(|c| c.title == "fs:off"));
    let left = support::wait(8_000, "壳把界面放回来", || !window::fullscreen());
    let (w, h) = ui::client_px();
    let bounds = shell::testing::webview_bounds();
    check(
        left && bounds == Some(RECT { left: 0, top: window::content_top(), right: w, bottom: h }) && window::content_top() > 0,
        "退出全屏：页面回到内容区（界面在它上面），照常布局",
    );
    check(
        ov::visible() && shell::visible_drawer() == Some(Drawer::History),
        "退出全屏：抽屉回来，还没过期的提示接着显示",
    );
    shell::hide_drawer();
    support::finish();
}
