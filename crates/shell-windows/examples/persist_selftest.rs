//! localStorage 持久化自检（窗口不上屏；只连 127.0.0.1 上本次运行自己起的服务器）。
//! 一个进程里建不出第二份页面引擎，「重新启动」要分两次运行，共用一份数据目录，每次都是全新的进程：
//!
//!   D=$(mktemp -d); export LITE_SELFTEST_DIR="$(cygpath -w "$D")" LITE_SELFTEST_KEEP=1
//!   cargo run -p shell-windows --example localstorage_persist_selftest -- --write
//!   cargo run -p shell-windows --example localstorage_persist_selftest -- --relaunch
//!   rm -rf "$D"
//!
//!   --write     写入并落盘（加密文件）；三档策略：常规域跟开关、白名单一律存、黑名单一律不落盘（白名单也压不过）；
//!               清理保留白名单的快照和活数据；网页弹出的标签第一次导航赶不上注册：提交后补上，快照没被空的冲掉
//!   --relaunch  重新启动：第一个页面文档里的第一段脚本就读到了上次的 localStorage（恢复赶在页面脚本之前）；
//!               快照文件不在就不恢复
//!
//! 用例和 macOS 版的 persist_selftest 一一对应，另加两项 Windows 版自己的（恢复赶在页面脚本之前、弹出标签的补针）。
//! localStorage 按 origin 存、端口也算在内：两次运行得用同一个端口，第一次把它记在数据目录里。
//! 退出码 0 = 这一次全部通过

mod support;

use shell_windows::localstore::{self as ls, CLEAR_EXPR};
use shell_windows::shell;
use shell_windows::shell::Action;
use shell_windows::window::testing as ui;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use support::check;

/// 上一次运行用的端口记在这个文件里（数据目录下）
const PORT_FILE: &str = "persist-selftest-port";

/// 一个只在 127.0.0.1 上的小网站。`port` 为 0 时随便挑一个，返回实际端口。
/// 用 127.0.0.1 和 localhost 两个名字访问它，就是两个站点（localStorage 分开存）
fn serve(port: u16) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("绑定回环端口");
    let port = listener.local_addr().expect("端口").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if let Ok(stream) = stream {
                std::thread::spawn(move || {
                    let _ = answer(stream);
                });
            }
        }
    });
    port
}

fn answer(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim_end().is_empty() || head.len() > 16 * 1024 {
            break;
        }
        head.push_str(&line);
    }
    let path = head.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/").to_string();
    let body = page(&path);
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())
}

/// 各个页面。页面把自己的结果写进标题（壳每 0.3 秒读一次标题）；文档里不放 <title>，免得盖掉脚本写的那一个
fn page(path: &str) -> String {
    let read = "(localStorage.getItem('token')||'NONE')+'|'+(localStorage.getItem('code')||'NONE')";
    let body = match path {
        // 一开头就读：这是文档里的第一段脚本
        "/early" => format!("<script>document.title='early:'+{read};</script>"),
        "/set" => format!(
            "<script>localStorage.setItem('token','T1');localStorage.setItem('code','C1');</script>\
             <script>document.title='set:'+{read};</script>"
        ),
        "/setb" => format!("<script>localStorage.setItem('token','B1');</script><script>document.title='setb:'+{read};</script>"),
        _ => "<script>document.title='blank';</script>".to_string(),
    };
    format!("<!doctype html><html><head><meta charset=\"utf-8\">{body}</head><body>ok</body></html>")
}

/// 等当前标签的标题以 `prefix` 开头，返回标题（没等到就是当时的标题）
fn wait_title(prefix: &str, what: &str) -> String {
    support::wait(15_000, what, || shell::testing::current().is_some_and(|c| c.title.starts_with(prefix)));
    shell::testing::current().map(|c| c.title).unwrap_or_default()
}

/// 打开 `url`（`new_tab` = 开新标签，否则在当前标签），等它的标题以 `prefix` 开头
fn open(url: &str, new_tab: bool, prefix: &str, what: &str) -> String {
    shell::open_url(url, new_tab);
    wait_title(prefix, what)
}

/// 让当前页面把它此刻的 localStorage 报进标题：「now:token|code」
fn live_now() -> String {
    shell::testing::execute(
        "document.title='now:'+(localStorage.getItem('token')||'NONE')+'|'+(localStorage.getItem('code')||'NONE');",
    );
    wait_title("now:", "页面报出此刻的 localStorage")
}

/// 模拟重新启动某个站点：它的活数据在内存里清掉、开着它的标签关掉、快照也忘掉，之后只可能从盘上的快照恢复。
/// 清的那一下用黑名单挡住 dump：空数据不会被写回盘上。当前标签得正开着这个站点
fn forget_site(host: &str, origin: &str) {
    check(
        shell::testing::current().is_some_and(|c| c.url.starts_with(origin)),
        format!("模拟重启之前，当前标签开着 {origin}"),
    );
    let before = shell::testing::prefs().blacklist;
    shell::testing::set_pref(|p| p.blacklist = format!("{} {host}", before.trim()).trim().to_string());
    shell::testing::execute(CLEAR_EXPR);
    support::run_for(200);
    let tabs = shell::testing::tab_count();
    ui::post_action(Action::CloseCurrent, 0);
    support::wait(5_000, "关掉这个站点所在的标签", || shell::testing::tab_count() < tabs);
    ls::testing::forget_memory();
    shell::testing::set_pref(|p| p.blacklist = before);
}

/// 快照里有没有某个值
fn has(origin: &str, value: &str) -> bool {
    ls::testing::snapshot(origin).is_some_and(|s| s.contains(value))
}

/// 等到快照里有这个值（壳每 3 秒 dump 一轮）
fn wait_stored(origin: &str, value: &str, what: &str) -> bool {
    support::wait(12_000, what, || has(origin, value))
}

/// `--write`：写入、落盘、三档策略、清理、弹出标签
fn phase_write() {
    support::init();
    let port = serve(0);
    std::fs::write(support::data_dir().join(PORT_FILE), port.to_string()).expect("记下端口");
    let (a, b) = (format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"));
    let prefs = shell::testing::prefs();
    check(prefs.persist_localstorage && prefs.cache_backend != "disk", "默认就是内存模式 + 加密保存 localStorage");
    check(ui::hidden_window(Some("about:start".into())), "建窗口，留一个起始页标签垫底");
    support::wait(10_000, "起始页出来", || shell::testing::current().is_some_and(|c| c.has_webview));

    // ---- A. 默认（开关开）：快照落盘，文件里只有密文；恢复赶在页面脚本之前 ----
    let title = open(&format!("{a}/early"), true, "early:", "打开一开头就读 localStorage 的页面");
    check(title == "early:NONE|NONE", format!("没有快照：读不到（{title}）"));
    let title = open(&format!("{a}/set"), false, "set:", "页面写了 localStorage");
    check(title == "set:T1|C1", format!("页面写进了 localStorage（{title}）"));
    check(wait_stored(&a, "T1", "快照落盘"), "常规域的 localStorage 快照落盘了");
    check(has(&a, "T1") && has(&a, "C1"), "快照里有页面写的两个键");
    let raw = ls::testing::file().unwrap_or_default();
    let plain = ["T1", "C1", "token", "127.0.0.1"]
        .iter()
        .any(|marker| raw.windows(marker.len()).any(|w| w == marker.as_bytes()));
    check(raw.starts_with(b"LITE1") && !plain, "快照文件里只有密文：看不到键、值和域名");
    forget_site("127.0.0.1", &a);
    let title = open(&format!("{a}/early"), true, "early:", "模拟重启之后重新打开");
    check(title == "early:T1|C1", format!("重新打开：文档里的第一段脚本就读到了上次的 localStorage（{title}）"));

    // ---- B. 开关关：不存不恢复（常规域） ----
    shell::testing::set_pref(|p| p.persist_localstorage = false);
    ls::clear_except(&[]); // 模拟设置保存：关开关时删常规域的快照
    check(ls::testing::snapshot(&a).is_none(), "开关关：常规域的快照删了");
    open(&format!("{a}/set"), false, "set:", "页面写了 localStorage");
    support::run_for(3_500);
    check(ls::testing::snapshot(&a).is_none(), "开关关：常规域不存快照");
    forget_site("127.0.0.1", &a);
    let title = open(&format!("{a}/early"), true, "early:", "模拟重启之后重新打开");
    check(title == "early:NONE|NONE", format!("开关关：重新打开不恢复（{title}）"));

    // ---- C. 白名单：开关关也一律持久化 ----
    shell::testing::set_pref(|p| p.clear_whitelist = "127.0.0.1".into());
    open(&format!("{a}/set"), false, "set:", "页面写了 localStorage");
    check(wait_stored(&a, "T1", "白名单站点的快照落盘"), "白名单：开关关仍存快照");
    forget_site("127.0.0.1", &a);
    let title = open(&format!("{a}/early"), true, "early:", "模拟重启之后重新打开");
    check(title == "early:T1|C1", format!("白名单：重新打开恢复（{title}）"));

    // ---- D. 黑名单压过白名单：一律不落盘 ----
    shell::testing::set_pref(|p| p.blacklist = "127.0.0.1".into());
    ls::remove_matching(&lite_core::whitelist::parse("127.0.0.1"));
    check(ls::testing::snapshot(&a).is_none(), "黑名单：加上去就把已有的快照删了");
    open(&format!("{a}/set"), false, "set:", "页面写了 localStorage");
    support::run_for(3_500);
    check(ls::testing::snapshot(&a).is_none(), "黑名单：即使也在白名单也不存快照");
    forget_site("127.0.0.1", &a);
    let title = open(&format!("{a}/early"), true, "early:", "模拟重启之后重新打开");
    check(title == "early:NONE|NONE", format!("黑名单：重新打开不恢复（{title}）"));

    // ---- E. 清理：白名单的快照保留，其余删除；已开标签的活 localStorage 即时清（白名单跳过） ----
    shell::testing::set_pref(|p| {
        p.blacklist = String::new();
        p.persist_localstorage = true;
    });
    open(&format!("{a}/set"), false, "set:", "白名单站点写了 localStorage");
    check(wait_stored(&a, "T1", "白名单站点的快照落盘"), "清理之前：白名单站点的快照在");
    let title = open(&format!("{b}/setb"), true, "setb:", "另一个站点写了 localStorage");
    check(title == "setb:B1|NONE", format!("另一个站点写进了自己的 localStorage（{title}）"));
    check(wait_stored(&b, "B1", "另一个站点的快照落盘"), "清理之前：另一个站点的快照在");
    shell::clear_site_data(false);
    check(has(&a, "T1"), "清理：白名单快照保留");
    check(ls::testing::snapshot(&b).is_none(), "清理：非白名单快照删除");
    support::run_for(400);
    let title = live_now();
    check(title == "now:NONE|NONE", format!("清理：非白名单域的活 localStorage 清了（{title}）"));
    shell::testing::switch_tab(1);
    let title = live_now();
    check(title == "now:T1|C1", format!("清理：白名单域的活 localStorage 不被清（{title}）"));

    // ---- F. 网页弹出的标签：它的页面引擎是交给浏览器去导航的，第一次导航赶不上注册 ----
    forget_site("127.0.0.1", &a);
    check(has(&a, "T1"), "弹窗之前：快照还在盘上，这个站点的活数据已经没了");
    shell::testing::execute(&format!("window.open('{a}/early', '_blank')"));
    let title = wait_title("early:", "网页弹出的标签打开了");
    check(title.starts_with("early:"), format!("弹出标签的页面加载完（{title}）"));
    let title = live_now();
    check(title == "now:T1|C1", format!("弹出标签：注册没赶上第一次提交，提交后补上了（{title}）"));
    support::run_for(3_500);
    check(has(&a, "T1"), "补上之前不从空页面 dump：盘上的快照没被冲掉");
    support::finish();
}

/// `--relaunch`：真的重新启动一遍。登录态要从盘上的快照回来，第一个页面文档的第一段脚本就读得到
fn phase_relaunch() {
    support::init();
    check(support::wait_engine_gone(), "上一次运行的页面引擎已经退出（这次是真的重新启动）");
    let port: u16 = std::fs::read_to_string(support::data_dir().join(PORT_FILE))
        .expect("上一次运行记下的端口")
        .trim()
        .parse()
        .expect("端口是数字");
    serve(port);
    let a = format!("http://127.0.0.1:{port}");
    check(has(&a, "T1"), "上一次退出时把快照留在了盘上");
    check(ui::hidden_window(Some(format!("{a}/early"))), "重新启动，第一个页面一开头就读 localStorage");
    let title = wait_title("early:", "第一个页面加载完");
    check(
        title == "early:T1|C1",
        format!("重启后第一个页面文档的第一段脚本就读到了上次的 localStorage（{title}）"),
    );

    // 快照文件不在：就不恢复。再垫一个起始页标签——模拟重启要关掉这个站点所在的标签，不能把最后一个标签关了
    std::fs::remove_file(ls::testing::path()).expect("删掉快照文件");
    shell::open_url("about:start", true);
    shell::testing::switch_tab(0);
    forget_site("127.0.0.1", &a);
    let title = open(&format!("{a}/early"), true, "early:", "快照文件删掉之后重新打开");
    check(title == "early:NONE|NONE", format!("没有快照文件就不恢复，页面引擎自己也没把它留在盘上（{title}）"));
    support::finish();
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--write") => phase_write(),
        Some("--relaunch") => phase_relaunch(),
        _ => {
            eprintln!("分两次运行，共用 LITE_SELFTEST_DIR（命令见源文件开头）：--write、--relaunch");
            std::process::exit(2);
        }
    }
}
