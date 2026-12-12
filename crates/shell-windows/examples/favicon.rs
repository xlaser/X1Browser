//! 标签页的网站图标自检（窗口不上屏；只连本机回环上本次启动的服务器，图标走正式的下载通道）：
//!
//!   cargo run -p shell-windows --example tab_favicon_selftest
//!
//! 覆盖页面声明的图标、/favicon.ico 回退、没有图标，以及慢响应不得覆盖新导航。
//! 另外验证标签页取到的图标会进站点图标库：新标签打开同一站点时，导航一提交就有图标。

mod support;

use shell_windows::favicon::{self, testing as fav};
use shell_windows::gfx::Image;
use shell_windows::shell;
use shell_windows::window::testing as ui;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;

// 1×1 RGBA PNG。声明图标和回退图标用同一个内容，靠请求地址区分走了哪条路
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xfa, 0xcf, 0xf0, 0x1f,
    0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

#[derive(Default)]
struct ServerState {
    fallback_enabled: AtomicBool,
    slow_started: AtomicBool,
}

/// 只监听 127.0.0.1 的小网站。每个连接由一个线程处理，记下每个请求
struct Server {
    port: u16,
    state: Arc<ServerState>,
    /// 每个请求：(路径, 带 Cookie 没有, 是不是壳自己的用户代理)
    seen: Arc<Mutex<Vec<(String, bool, bool)>>>,
}

impl Server {
    fn start(fallback_enabled: bool) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
        let port = listener.local_addr().expect("端口").port();
        let state = Arc::new(ServerState { fallback_enabled: AtomicBool::new(fallback_enabled), slow_started: AtomicBool::new(false) });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (worker_state, log) = (state.clone(), seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let (state, log) = (worker_state.clone(), log.clone());
                std::thread::spawn(move || {
                    let _ = serve(stream, &state, &log);
                });
            }
        });
        Server { port, state, seen }
    }

    /// 某个路径收到的 GET：(带 Cookie 没有, 是不是壳自己的用户代理)
    fn gets(&self, path: &str) -> Vec<(bool, bool)> {
        self.seen.lock().unwrap().iter().filter(|(p, _, _)| p == path).map(|(_, cookie, lite)| (*cookie, *lite)).collect()
    }
}

fn response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)
}

fn page(title: &str, icon: Option<&str>) -> Vec<u8> {
    let link = icon
        .map(|href| format!("<link rel=\"shortcut icon\" href=\"{href}\">"))
        .unwrap_or_default();
    format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>{link}</head><body>{title}</body></html>")
        .into_bytes()
}

fn serve(mut stream: TcpStream, state: &ServerState, log: &Mutex<Vec<(String, bool, bool)>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim_end().is_empty() {
            break;
        }
        head.push_str(&line);
    }
    let first = head.lines().next().unwrap_or("").to_string();
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
    let lower = head.to_ascii_lowercase();
    log.lock().unwrap().push((
        path.clone(),
        lower.lines().any(|line| line.starts_with("cookie:")),
        lower.contains("x1browser/"),
    ));
    match path.as_str() {
        "/custom" => response(&mut stream, "200 OK", "text/html; charset=utf-8", &with_cookie(page("custom", Some("/custom-icon.png")))),
        "/fallback" => response(&mut stream, "200 OK", "text/html; charset=utf-8", &page("fallback", None)),
        "/missing" => response(&mut stream, "200 OK", "text/html; charset=utf-8", &page("missing", None)),
        "/slow" => response(&mut stream, "200 OK", "text/html; charset=utf-8", &page("slow", Some("/slow-icon.png"))),
        "/fast" => response(&mut stream, "200 OK", "text/html; charset=utf-8", &page("fast", Some("/fast-icon.png"))),
        // 分两段发送：导航提交之后、加载完成之前有一段能观察到的窗口
        "/trickle" => {
            let body = page("trickle", None);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes())?;
            stream.write_all(&body[..20])?;
            stream.flush()?;
            std::thread::sleep(Duration::from_millis(800));
            stream.write_all(&body[20..])
        }
        "/custom-icon.png" | "/fast-icon.png" => response(&mut stream, "200 OK", "image/png", PNG),
        "/slow-icon.png" => {
            state.slow_started.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(700));
            response(&mut stream, "200 OK", "image/png", PNG)
        }
        "/favicon.ico" if state.fallback_enabled.load(Ordering::SeqCst) => {
            response(&mut stream, "200 OK", "image/png", PNG)
        }
        _ => response(&mut stream, "404 Not Found", "text/plain", b"not found"),
    }
}

/// 页面里留一个登录态：取图是壳自己发的请求，不该把它带出去
fn with_cookie(html: Vec<u8>) -> Vec<u8> {
    String::from_utf8(html)
        .expect("页面是 UTF-8")
        .replace("<head>", "<head><script>document.cookie = 'secret=1; path=/'</script>")
        .into_bytes()
}

/// 壳自己（按用户代理认）请求某个路径的次数
fn shell_gets(server: &Server, path: &str) -> Vec<bool> {
    server.gets(path).into_iter().filter(|(_, lite)| *lite).map(|(cookie, _)| cookie).collect()
}

/// 当前标签图标的来源地址
fn icon_url() -> String {
    shell::testing::tab_icon_url()
}

/// 在当前标签打开一个地址，等页面加载完
fn go(url: &str, what: &str) {
    ui::set_address_text(url);
    ui::address_key(VK_RETURN);
    support::wait(15_000, what, || shell::testing::current().is_some_and(|c| c.url == url && !c.loading));
}

fn main() {
    support::init();
    let server = Server::start(true);
    let bare = Server::start(false);
    let base = format!("http://127.0.0.1:{}", server.port);

    check(ui::hidden_window(Some(format!("{base}/custom"))), "建窗口，打开声明了图标的页面");
    // 历史记录关着：站点没收藏时，标签页取到的图标不落盘
    shell::testing::set_history_enabled(false);
    support::wait(20_000, "页面 custom 加载完", || {
        shell::testing::current().is_some_and(|c| c.url == format!("{base}/custom") && c.has_webview && !c.loading)
    });
    support::wait(10_000, "优先使用页面声明的 rel=icon", || icon_url() == format!("{base}/custom-icon.png"));
    check(shell::testing::tab_icon().0, "标签拿到了图标");
    // WebView2 自己也会去取页面声明的图标（带页面的 Cookie）：这里只看壳发出的那一次
    let gets = shell_gets(&server, "/custom-icon.png");
    check(!gets.is_empty() && gets.iter().all(|cookie| !*cookie), "取图请求不带页面的 Cookie，用的是壳自己的用户代理");

    // ---- 回退：页面没有声明，取站点根目录的 /favicon.ico ----
    go(&format!("{base}/fallback"), "页面 fallback 加载完");
    support::wait(10_000, "页面没有声明时回退到 /favicon.ico", || icon_url() == format!("{base}/favicon.ico"));

    // ---- 都没有：另一个端口是另一个站点，页面没声明、根目录也没有。读完页面、试过根目录就停 ----
    go(&format!("http://127.0.0.1:{}/missing", bare.port), "页面 missing 加载完");
    let settled = support::wait(10_000, "取不到图标就停下来", || {
        shell_gets(&bare, "/favicon.ico").len() == 1 && !shell::testing::tab_icon().1 && icon_url().is_empty()
    });
    check(settled && !shell::testing::tab_icon().0, "声明与默认图标都失败时保持默认符号（地球）");
    // 标签这条通道不读页面（页面声明的地址由页面里的脚本报上来）：壳自己只请求过一次根目录图标
    let mine: Vec<String> =
        bare.seen.lock().unwrap().iter().filter(|(_, _, lite)| *lite).map(|(path, _, _)| path.clone()).collect();
    check(mine == ["/favicon.ico".to_string()], "壳自己只试过一次根目录图标，没去读页面");

    // ---- 慢响应不得覆盖新导航 ----
    go(&format!("{base}/slow"), "页面 slow 加载完");
    support::wait(10_000, "慢图标请求已开始", || server.state.slow_started.load(Ordering::SeqCst));
    go(&format!("{base}/fast"), "页面 fast 加载完");
    support::wait(10_000, "新导航取得自己的图标", || icon_url() == format!("{base}/fast-icon.png"));
    // 慢图标要 700 毫秒：等它回来，看它盖不盖得住
    support::run_for(1_500);
    check(
        icon_url() == format!("{base}/fast-icon.png") && shell::testing::tab_icon().0,
        "旧导航的慢响应不会覆盖新图标",
    );

    // ---- 站点图标库联动 ----
    let same_site = format!("{base}/anything");
    check(fav::site_state(&same_site) == Some("ready"), "标签页取到图标后记入站点图标库");
    check(favicon::site_icon(&same_site).is_some(), "历史 / 收藏列表拿到的就是这个站点的图标");
    check(fav::stored_sites().is_empty(), "历史记录关着、站点也没收藏：标签页的图标不落盘");

    // 直接写一条真实加密记录并清掉内存，下一次导航提交就是冷启动首次提交。
    // 历史记录关着时启动读库只保留收藏站点，因此夹具也必须符合这条隐私规则。
    shell::testing::add_bookmark(&format!("{base}/saved"), "cold start");
    let site = lite_core::icons::site_key(&same_site).expect("本机站点标识");
    let store = lite_core::icons::IconStore::open().expect("写入冷启动夹具");
    check(store.put(&site, PNG, 1), "写入冷启动夹具");
    drop(store);
    fav::forget_memory();
    shell::open_url(&format!("{base}/trickle"), true);
    let prefilled = support::wait(10_000, "冷启动首次提交：同步读库，页面还在加载时标签已有图标", || {
        shell::testing::current().is_some_and(|c| c.url.ends_with("/trickle") && c.loading)
            && shell::testing::tab_icon().0
            && icon_url().is_empty()
    });
    check(prefilled, "冷启动首次提交：同步读库，页面还在加载时标签已有图标");
    support::wait(10_000, "慢页面加载完成", || shell::testing::current().is_some_and(|c| !c.loading));

    // ---- 图片归一化：解码、缩放、重新编码都在主线程的真实绘制层里做 ----
    let served = fav::solid_png([255, 0, 0]);
    fav::set_offline_fetch(Some(Rc::new(move |url| (url == "http://normalize.test/icon.png").then(|| served.clone()))));
    check(
        fav::begin_tab_fetch("http://normalize.test/page", "http://normalize.test/icon.png"),
        "小图标归一化请求已发出",
    );
    shell::poll();
    fav::set_offline_fetch(None);
    let png = shell::testing::tab_icon_png();
    check(png.as_deref().is_some_and(|png| png.len() <= lite_core::icons::MAX_PNG_BYTES), "标签里的图标是一张很小的 PNG");
    let size = png.as_deref().and_then(Image::from_png).map(|image| image.size());
    check(size == Some((32, 32)), "16×16 小图标放大成 32×32");
    check(fav::site_state("http://normalize.test/x") == Some("ready"), "归一化后的图标也记进站点图标库");
    check(
        !fav::stored_sites().iter().any(|site| site == "http://normalize.test"),
        "历史记录关着、没收藏：归一化后的图标不落盘",
    );

    // ---- 标签栏画的快照里就是这张图标 ----
    let (icons, current) = (shell::tab_views().1, shell::testing::current_index());
    check(icons.get(current).is_some_and(|icon| icon.is_some()), "标签栏的快照里带着当前标签的图标");

    support::finish();
}
