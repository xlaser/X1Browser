//! Cookie 持久化自检（窗口不上屏；只连本机回环上、本次运行自己起的服务器）。
//! 内存模式下的登录态要留到下次启动，而一个进程里建不出第二份页面引擎，所以分三次运行，
//! 共用一份数据目录（`LITE_SELFTEST_DIR`），每次都是真正的全新进程：
//!
//!   D=$(mktemp -d); export LITE_SELFTEST_DIR="$(cygpath -w "$D")" LITE_SELFTEST_KEEP=1
//!   cargo run -p shell-windows --example cookie_persist_selftest -- --write
//!   cargo run -p shell-windows --example cookie_persist_selftest -- --relaunch
//!   rm "$D/X1Browser/cookies.enc"
//!   cargo run -p shell-windows --example cookie_persist_selftest -- --no-backup
//!   rm -rf "$D"
//!
//!   --write      写 Cookie：页面脚本写、响应头写；核对备份文件是密文、两个标签共享登录态
//!   --relaunch   重新启动：第一个请求就带着上次的 Cookie（启动时先灌回、再加载第一个页面）；
//!                顺带核对开关和「清 Cookie 保留白名单」
//!   --no-backup  删掉备份再启动：登录态只来自那份备份，页面引擎自己没把它留在盘上
//!
//! 每次运行自己起服务器，端口不同不要紧：Cookie 按主机名存，不分端口。
//! 退出码 0 = 这一次全部通过

mod support;

use shell_windows::cookies::{self, testing as jar};
use shell_windows::shell;
use shell_windows::window::testing as ui;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use support::check;

/// 页面脚本写的、带有效期的
const SID: &str = "LITE_COOKIE_7f3a";
/// 响应头写的、只走 HTTP 的
const SECRET_HTTP: &str = "LITE_HTTPONLY_7f3a";
/// 页面脚本写的会话 Cookie（没有有效期）
const TEMP: &str = "LITE_TEMP_7f3a";
/// 另一个站点（localhost）上的
const OTHER: &str = "LITE_OTHER_7f3a";

/// 每个请求：(路径, Cookie 请求头)
type Seen = Arc<Mutex<Vec<(String, String)>>>;

struct Site {
    port: u16,
    seen: Seen,
}

/// 只监听 127.0.0.1：用 127.0.0.1 和 localhost 两个名字访问它，就是两个站点（Cookie 分开存）
fn serve() -> Site {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
    let port = listener.local_addr().expect("端口").port();
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let _ = answer(stream, &log);
            });
        }
    });
    Site { port, seen }
}

/// 页面把 document.cookie 报进标题：`cookies[主机名]:名=值; 名=值`。
/// 带上主机名：同一标签里前后两个页面的标题就不会认错
fn page(script: &str) -> Vec<u8> {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>…</title></head>\
         <body><script>{script}; document.title = 'cookies[' + location.hostname + ']:' + document.cookie;</script></body></html>"
    )
    .into_bytes()
}

/// 这个地址的页面报 Cookie 时标题的开头
fn title_prefix(url: &str) -> String {
    let host = url.trim_start_matches("http://").split(':').next().unwrap_or("");
    format!("cookies[{host}]:")
}

fn answer(mut stream: TcpStream, log: &Mutex<Vec<(String, String)>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim_end().is_empty() {
            break;
        }
        head.push_str(&line);
    }
    let path = head.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/").to_string();
    let cookie = head
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("cookie:"))
        .map(|line| line.split_once(':').map_or("", |(_, value)| value).trim().to_string())
        .unwrap_or_default();
    log.lock().unwrap().push((path.clone(), cookie));
    let (extra, body) = match path.as_str() {
        // 响应头写一个只走 HTTP 的；页面脚本写一个带有效期的和一个会话的
        "/set" => (
            format!("Set-Cookie: httponly={SECRET_HTTP}; Path=/; Max-Age=3600; HttpOnly\r\n"),
            page(&format!("document.cookie = 'sid={SID}; path=/; max-age=86400'; document.cookie = 'temp={TEMP}; path=/'")),
        ),
        "/setother" => (String::new(), page(&format!("document.cookie = 'other={OTHER}; path=/; max-age=86400'"))),
        _ => (String::new(), page("")),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n\
         {extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    Ok(())
}

/// 等当前标签的页面把 Cookie 报进标题，返回标题。
/// 只认这个页面的标题：导航刚提交时标签上还挂着上一个页面的标题
fn wait_cookies(url: &str, what: &str) -> String {
    let prefix = title_prefix(url);
    support::wait(15_000, what, || {
        shell::testing::current().is_some_and(|c| c.url == url && c.title.starts_with(&prefix))
    });
    shell::testing::current().map(|c| c.title).unwrap_or_default()
}

/// 两个站点的地址：同一台服务器，用 127.0.0.1 和 localhost 两个名字访问
fn addresses(site: &Site) -> (String, String) {
    (format!("http://127.0.0.1:{}", site.port), format!("http://localhost:{}", site.port))
}

/// 服务器收到的第一个请求的 Cookie 请求头
fn first_cookie(site: &Site) -> Option<String> {
    site.seen.lock().unwrap().first().map(|(_, cookie)| cookie.clone())
}

/// (名=值) 在不在这串 `a=1; b=2` 里
fn carries(cookies: &str, name: &str, value: &str) -> bool {
    cookies.split(';').any(|part| part.trim() == format!("{name}={value}"))
}

/// 上一次运行的页面引擎退出了没有（见 [`support::wait_engine_gone`]）。
/// 要等它退出才开始：同一个用户数据目录，前一个页面引擎还在的话新进程会直接连上它，
/// 那就不是「重新启动」，内存里的 Cookie 也还在
fn wait_previous_browser() -> bool {
    support::wait_engine_gone()
}

/// `--write`：写 Cookie
fn phase_write() {
    support::init();
    let site = serve();
    let (a, b) = addresses(&site);
    let prefs = shell::testing::prefs();
    check(prefs.persist_cookies && prefs.cache_backend != "disk", "默认就是内存模式 + 加密保存 Cookie");
    check(ui::hidden_window(Some(format!("{a}/set"))), "建窗口，打开会写 Cookie 的页面");
    let title = wait_cookies(&format!("{a}/set"), "页面写进了 Cookie");
    check(
        title.contains(&format!("sid={SID}")) && title.contains(&format!("temp={TEMP}")),
        format!("页面脚本写的 Cookie 进了内存：{title}"),
    );
    check(!title.contains(SECRET_HTTP), "只走 HTTP 的 Cookie 页面脚本看不到");

    // 页面收到响应之后 1 秒写盘
    support::wait(8_000, "Cookie 备份写上了", || {
        jar::stored().iter().any(|c| c.starts_with(&format!("sid={SID} ")))
    });
    let stored = jar::stored();
    check(
        stored.iter().any(|c| c.starts_with(&format!("sid={SID} ")))
            && stored.iter().any(|c| c.starts_with(&format!("httponly={SECRET_HTTP} ")))
            && stored.iter().any(|c| c.starts_with(&format!("temp={TEMP} "))),
        format!("备份里有脚本写的、响应头写的、会话的三种 Cookie：{stored:?}"),
    );
    let raw = jar::file().unwrap_or_default();
    let plain = [SID, SECRET_HTTP, TEMP, "httponly", "127.0.0.1"]
        .iter()
        .any(|marker| raw.windows(marker.len()).any(|w| w == marker.as_bytes()));
    check(raw.starts_with(b"LITE1") && !plain, "备份文件里只有密文：看不到 Cookie 的名、值和域名");

    // ---- 两个标签共享登录态 ----
    shell::open_url(&format!("{a}/read"), true);
    let title = wait_cookies(&format!("{a}/read"), "第二个标签打开同一站点");
    check(
        title.contains(&format!("sid={SID}")) && title.contains(&format!("temp={TEMP}")),
        "内存模式下两个标签共享同一份 Cookie（登录态）",
    );

    // ---- 另一个站点：同一台服务器，换 localhost 这个名字 ----
    shell::open_url(&format!("{b}/setother"), false);
    let title = wait_cookies(&format!("{b}/setother"), "localhost 上的页面写进了 Cookie");
    check(
        title.contains(&format!("other={OTHER}")) && !title.contains("sid="),
        format!("localhost 的 Cookie 和 127.0.0.1 的分开存：{title}"),
    );
    let now = support::cookies().unwrap_or_default();
    check(
        now.iter().any(|c| c.starts_with(&format!("other={OTHER} "))),
        format!("localhost 的 Cookie 也在内存里（等退出时写进备份）：{now:?}"),
    );
    support::finish();
}

/// `--relaunch`：重新启动。登录态要从备份里回来，第一个请求就带着；
/// 再试开关和「清 Cookie 保留白名单」
fn phase_relaunch() {
    support::init();
    check(wait_previous_browser(), "上一次运行的页面引擎已经退出（这次是真的重新启动）");
    let stored = jar::stored();
    check(
        stored.iter().any(|c| c.starts_with(&format!("other={OTHER} ")))
            && stored.iter().any(|c| c.starts_with(&format!("sid={SID} "))),
        format!("上一次退出时把两个站点的 Cookie 都写进了备份：{stored:?}"),
    );
    let site = serve();
    let (a, b) = addresses(&site);
    check(ui::hidden_window(Some(format!("{a}/read"))), "重新启动，打开读取 Cookie 的页面");
    let title = wait_cookies(&format!("{a}/read"), "页面加载完");
    check(
        title.contains(&format!("sid={SID}")) && title.contains(&format!("temp={TEMP}")) && !title.contains(SECRET_HTTP),
        format!("重启后登录态还在：脚本写的、会话的 Cookie 都灌了回来：{title}"),
    );
    let first = first_cookie(&site);
    check(
        first.as_deref().is_some_and(|cookie| {
            carries(cookie, "sid", SID) && carries(cookie, "temp", TEMP) && carries(cookie, "httponly", SECRET_HTTP)
        }),
        format!("第一个请求就带着上次的 Cookie（先灌回、再加载第一个页面）：{first:?}"),
    );
    let now = support::cookies().unwrap_or_default();
    check(
        now.iter().any(|c| c.starts_with(&format!("httponly={SECRET_HTTP} "))),
        format!("只走 HTTP 的也灌了回来（页面脚本看不到，请求会带）：{now:?}"),
    );

    // ---- 开关 ----
    shell::testing::set_pref(|p| p.persist_cookies = false);
    cookies::set_enabled(false);
    check(jar::file().is_none(), "关掉开关：磁盘上的备份删了");
    support::run_for(1_500);
    check(jar::file().is_none(), "关着的时候不再写备份");
    shell::testing::set_pref(|p| p.persist_cookies = true);
    cookies::set_enabled(true);
    check(jar::stored().iter().any(|c| c.starts_with(&format!("sid={SID} "))), "打开开关：马上把当前的 Cookie 写进备份");

    // ---- 清 Cookie：白名单里的站点保留 ----
    shell::testing::set_pref(|p| p.clear_whitelist = "localhost".into());
    shell::clear_site_data(false);
    support::wait(5_000, "白名单外的 Cookie 删掉了", || {
        jar::snapshot().is_some_and(|now| now.iter().all(|c| !c.ends_with("@127.0.0.1")))
    });
    let now = support::cookies().unwrap_or_default();
    check(
        now.iter().any(|c| c.starts_with(&format!("other={OTHER} "))),
        format!("白名单里的站点（localhost）的 Cookie 留着：{now:?}"),
    );
    let stored = jar::stored();
    check(
        stored.iter().all(|c| !c.ends_with("@127.0.0.1")) && stored.iter().any(|c| c.starts_with(&format!("other={OTHER} "))),
        format!("备份里也只剩白名单的：{stored:?}"),
    );
    shell::open_url(&format!("{b}/read"), false);
    let title = wait_cookies(&format!("{b}/read"), "localhost 的页面再读一次");
    check(title.contains(&format!("other={OTHER}")), "白名单里的站点没有被登出");
    support::finish();
}

/// `--no-backup`：备份删了再启动。登录态只该来自那份备份
fn phase_no_backup() {
    support::init();
    check(wait_previous_browser(), "上一次运行的页面引擎已经退出");
    let site = serve();
    let (a, _) = addresses(&site);
    check(jar::file().is_none(), "开头就没有备份文件");
    check(ui::hidden_window(Some(format!("{a}/read"))), "删掉备份后启动");
    let title = wait_cookies(&format!("{a}/read"), "页面加载完");
    check(
        !title.contains(&format!("sid={SID}")) && !title.contains(&format!("temp={TEMP}")),
        format!("没有备份就没有登录态：页面引擎自己没把 Cookie 留在盘上：{title}"),
    );
    let first = first_cookie(&site);
    check(
        first.as_deref().is_none_or(|cookie| !cookie.contains("sid=")),
        format!("第一个请求什么 Cookie 都没带：{first:?}"),
    );
    support::finish();
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--write") => phase_write(),
        Some("--relaunch") => phase_relaunch(),
        Some("--no-backup") => phase_no_backup(),
        _ => {
            eprintln!("分三次运行，共用 LITE_SELFTEST_DIR（命令见源文件开头）：--write、--relaunch、--no-backup");
            std::process::exit(2);
        }
    }
}
