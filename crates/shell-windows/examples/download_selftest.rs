//! 下载自检——窗口不上屏、不联网（只连 127.0.0.1 上本次启动的服务器）：
//!
//!   cargo run -p shell-windows --example download_manager_selftest
//!
//! 覆盖（和 macOS 版的 download_selftest 相同的用例）：单文件完成、并发（同名自动编号）、
//! 中断后继续、没有续传数据时不能继续、`<a download>` 链接、询问保存位置时下载照常进行
//! （先下完、后选位置）、没有总大小（chunked）的响应、下载目录不可写；
//! 这边的进度轮询本来就挂在 0.3 秒的定时器上，所以每个场景走的都是真实定时器那条路。
//! 另外点是 Windows 版自己的：取消、下载抽屉里的卡片和按钮、全部清除、滚动、工具栏进度环。
//! 服务器支持 Range / ETag / chunked / 中途掐断连接。每个场景都用真文件逐字节比对。
//!
//! 断言按 WebView2 的实际行为写，有几处和 macOS 不一样：
//!   · 取消是终局：系统把半截文件删了，记录上没有「继续」。macOS 那条「没有续传数据时不能继续」
//!     在这边就是取消。
//!   · 连接断了系统会自己重试（服务器认 Range 就接着下，不认就从头重下），几次尝试都并进原来那条
//!     记录；试完了才报「已中断」，这时记录上还有「继续」。
//!   · 「已完成」事件不一定来，完成与否是看文件定的；所以每个场景都等记录变成已完成再比文件。
//!   · 新标签的第一次导航就是下载时，WebView2 会发「网页要求关窗口」；照办的话这个标签就没了，
//!     接着在它里面触发的下载没人管、文件会落到系统的「下载」文件夹。所以第 1 个场景多查两下。
//!
//! 保存对话框在自检里不弹（`set_test_panel_mode`），由测试代码选路径；
//! 「复制链接」不动真的剪贴板（`set_test_clipboard`）。

mod support;

use lite_core::download::{Action, State};
use lite_core::url::START_URL;
use shell_windows::download_panel::testing as dlp;
use shell_windows::download_panel::Hit;
use shell_windows::downloads::{self, Row};
use shell_windows::drawer::{self, Drawer};
use shell_windows::overlay::testing as ov;
use shell_windows::shell;
use shell_windows::tabbar::TABBAR_H;
use shell_windows::toolbar::{self, Tool};
use shell_windows::window::testing as ui;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

const OK_SIZE: usize = 256 * 1024;
const SLOW_SIZE: usize = 2 * 1024 * 1024;
const CUT_AT: usize = 512 * 1024;
/// 慢速下载每块多大、隔多久发一块。400 KB/s：2 MiB 要下 5 秒左右，0.3 秒一轮的轮询看得见进度
const CHUNK: usize = 8 * 1024;
const CHUNK_DELAY_MS: u64 = 20;

/// 测试代码拨的两个开关：服务器还掐不掐 /noranging.bin，服务器在不在
static CUT_NORANGING: AtomicBool = AtomicBool::new(true);
static OFFLINE: AtomicBool = AtomicBool::new(false);

fn payload(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"></head><body>
<a id="a" download="linked.bin" href="/plain.txt">下载</a>
</body></html>"#;

struct Spec {
    ctype: &'static str,
    data: Vec<u8>,
    ranges: bool,
    etag: bool,
    /// 第一次（不带 Range 的）请求发到这么多字节就掐断连接
    cut: Option<usize>,
    chunked: bool,
    /// 这条响应块与块之间停多久
    delay_ms: u64,
}

fn slow_spec() -> Spec {
    Spec {
        ctype: "application/octet-stream",
        data: payload(SLOW_SIZE),
        ranges: true,
        etag: true,
        cut: None,
        chunked: false,
        delay_ms: CHUNK_DELAY_MS,
    }
}

fn spec_for(path: &str) -> Option<Spec> {
    let octet = "application/octet-stream";
    match path {
        "/ok.bin" => Some(Spec { ctype: octet, data: payload(OK_SIZE), ranges: true, etag: true, cut: None, chunked: false, delay_ms: 0 }),
        "/slow.bin" => Some(slow_spec()),
        "/chunked.bin" => Some(Spec { chunked: true, ..slow_spec() }),
        "/cut.bin" => Some(Spec { cut: Some(CUT_AT), ..slow_spec() }),
        // 不认 Range、不给 ETag：客户端只能从头重下
        "/noranging.bin" => {
            let cut = CUT_NORANGING.load(Ordering::SeqCst).then_some(CUT_AT);
            Some(Spec { ctype: octet, data: payload(SLOW_SIZE), ranges: false, etag: false, cut, chunked: false, delay_ms: CHUNK_DELAY_MS })
        }
        "/plain.txt" => Some(Spec { ctype: "text/plain", ..slow_spec() }),
        "/page.html" => {
            Some(Spec { ctype: "text/html", data: PAGE.as_bytes().to_vec(), ranges: false, etag: false, cut: None, chunked: false, delay_ms: 0 })
        }
        _ => None,
    }
}

/// 起本机服务器（每个连接一个线程），返回它的地址
fn start_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本机端口");
    let port = listener.local_addr().expect("端口").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if let Ok(stream) = stream {
                if OFFLINE.load(Ordering::SeqCst) {
                    // 服务器不在：连上就断，什么都不回
                    drop(stream);
                    continue;
                }
                std::thread::spawn(move || {
                    let _ = serve(stream);
                });
            }
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let path = request_line.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
    let mut range_header = None;
    let mut headers: Vec<String> = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("range:") || lower.starts_with("if-range:") || lower.starts_with("if-none-match:") || lower.starts_with("if-modified-since:")
        {
            headers.push(trimmed.to_string());
        }
        if let Some(v) = trimmed.strip_prefix("Range:") {
            range_header = Some(v.trim().to_string());
        }
    }
    let Some(spec) = spec_for(&path) else {
        return stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    };
    let total = spec.data.len();
    let (status, start, end) = match range_header.as_deref() {
        Some(r) if spec.ranges => {
            let v = r.strip_prefix("bytes=").unwrap_or("");
            let mut parts = v.splitn(2, '-');
            let s: usize = parts.next().unwrap_or("0").parse().unwrap_or(0);
            let e: usize = parts.next().and_then(|x| x.parse().ok()).unwrap_or(total.saturating_sub(1));
            (206, s.min(total), e.min(total.saturating_sub(1)))
        }
        _ => (200, 0, total.saturating_sub(1)),
    };
    // 设了 LITE_DL_DEBUG 就把每个请求打出来（看续传时 WebView2 到底发了什么）
    if std::env::var_os("LITE_DL_DEBUG").is_some() {
        eprintln!("  [srv] {path} {headers:?} → {status} {start}..{end}");
    }
    let body = &spec.data[start..=end];
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {}\r\nConnection: close\r\n",
        if status == 206 { "Partial Content" } else { "OK" },
        spec.ctype,
    );
    if spec.chunked {
        head.push_str("Transfer-Encoding: chunked\r\n");
    } else {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if spec.ranges {
        head.push_str("Accept-Ranges: bytes\r\n");
    }
    if spec.etag {
        head.push_str("ETag: \"lite-selftest-v1\"\r\nLast-Modified: Wed, 03 Dec 2025 00:00:00 GMT\r\n");
    }
    if status == 206 {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    // 续传的请求不再掐
    let cut = if range_header.is_none() { spec.cut } else { None };
    let mut sent = 0usize;
    for piece in body.chunks(CHUNK) {
        if spec.chunked {
            stream.write_all(format!("{:X}\r\n", piece.len()).as_bytes())?;
            stream.write_all(piece)?;
            stream.write_all(b"\r\n")?;
        } else {
            stream.write_all(piece)?;
        }
        stream.flush()?;
        sent += piece.len();
        if spec.delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(spec.delay_ms));
        }
        if cut.is_some_and(|c| sent >= c) {
            // 中途断开：body 比 Content-Length 短，客户端报网络中断
            return Ok(());
        }
    }
    if spec.chunked {
        stream.write_all(b"0\r\n\r\n")?;
    }
    Ok(())
}

// ============ 工具 ============

type Spot = (f32, f32);

/// 此刻所有记录的编号
fn ids() -> Vec<u64> {
    downloads::snapshot().iter().map(|r| r.id).collect()
}

fn row_of(id: u64) -> Option<Row> {
    downloads::snapshot().into_iter().find(|r| r.id == id)
}

/// `before` 里没有的、地址是 `url` 的那条记录
fn new_row(url: &str, before: &[u64]) -> Option<Row> {
    downloads::snapshot().into_iter().find(|r| r.url == url && !before.contains(&r.id))
}

/// 新开一个标签打开 `url`，等它的下载记录出现
fn begin(url: &str, what: &str) -> Option<Row> {
    let before = ids();
    shell::open_url(url, true);
    support::wait(20_000, what, || new_row(url, &before).is_some());
    new_row(url, &before)
}

/// 等第 id 条下载满足 `cond`
fn wait_row(id: u64, ms: u64, what: &str, mut cond: impl FnMut(&Row) -> bool) -> bool {
    support::wait(ms, what, || row_of(id).is_some_and(|r| cond(&r)))
}

fn is_state(id: u64, want: State) -> bool {
    row_of(id).is_some_and(|r| r.state == want)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// 路径最后一段的名字
fn file_name_of(path: Option<&Path>) -> Option<String> {
    path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string())
}

/// 去掉「(N)」这样的编号：ok(2).bin / ok (2).bin → ok.bin。重名时编号有两种写法——壳自己起的没有
/// 空格，系统给的建议名带空格（它看的是系统默认的「下载」文件夹里有没有同名文件），所以不能拿整串去比
fn plain_name(name: &str) -> String {
    let (mut stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    while let Some((base, digits)) = stem.strip_suffix(')').and_then(|t| t.rsplit_once('(')) {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        stem = base.trim_end_matches(' ');
    }
    if ext.is_empty() {
        stem.to_string()
    } else {
        format!("{stem}.{ext}")
    }
}

/// 目录里各个条目的名字
fn names_in(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default()
}

/// 目录里内容和 `reference` 一样的文件有几个
fn files_like(dir: &Path, reference: &Path) -> usize {
    std::fs::read_dir(dir).map(|rd| rd.flatten().filter(|e| same_file(&e.path(), reference)).count()).unwrap_or(0)
}

/// 出错时把此刻的记录打出来
fn dump() {
    for r in downloads::snapshot() {
        eprintln!("      {} | {:?} | {}", r.filename, r.state, r.line2);
    }
}

/// 地址是 `url` 的记录有几条
fn rows_for(url: &str) -> usize {
    downloads::snapshot().iter().filter(|r| r.url == url).count()
}

/// 目录里都有什么：设了 LITE_DL_DEBUG 才打（看下载进行中、中断之后系统往里放了什么）
fn ls(dir: &Path, what: &str) {
    if std::env::var_os("LITE_DL_DEBUG").is_some() {
        let names: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| format!("{} ({})", e.file_name().to_string_lossy(), e.metadata().map(|m| m.len()).unwrap_or(0)))
                    .collect()
            })
            .unwrap_or_default();
        eprintln!("  [dir] {what}: {names:?}");
    }
}

/// 点工具栏上的一个按钮，等它的动作处理完（动作是投递给窗口过程的）
fn click_tool(tool: Tool) {
    let (x, y) = tool.origin(ui::window_width());
    ui::click(x + toolbar::BTN_W / 2.0, TABBAR_H + y + toolbar::BTN_H / 2.0);
    support::run_for(40);
}

/// 矩形中心的 (x, y)（浮层坐标）
fn center(r: (f32, f32, f32, f32)) -> Spot {
    (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0)
}

fn status() -> Option<String> {
    shell::status()
}

fn main() {
    support::init();
    let root = std::env::temp_dir().join(format!("lite-dl-selftest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("ref")).expect("建临时目录");
    let dl = root.join("dl");
    let dl_text = dl.to_string_lossy().to_string();
    let reference = |name: &str| root.join("ref").join(name);
    for (name, size) in
        [("ok.bin", OK_SIZE), ("slow.bin", SLOW_SIZE), ("cut.bin", SLOW_SIZE), ("plain.txt", SLOW_SIZE), ("chunked.bin", SLOW_SIZE)]
    {
        std::fs::write(reference(name), payload(size)).expect("写参考文件");
    }
    let base = start_server();
    eprintln!("自检服务器：{base}   下载目录：{dl_text}");

    check(ui::hidden_window(None), "建窗口（起始页）");
    // 默认是「询问保存位置」、下到系统的「下载」文件夹：自检里都指到临时目录
    shell::testing::set_pref(|p| {
        p.ask_download_path = false;
        p.download_dir = dl_text.clone();
    });
    downloads::set_test_clipboard(true);
    let history_before = shell::testing::history_count();

    // ---- 1. 单文件完成 ----
    let tabs_before = shell::testing::tab_count();
    if let Some(row) = begin(&format!("{base}/ok.bin"), "单文件下载开始") {
        support::wait(20_000, "单文件下载完成", || is_state(row.id, State::Done));
        check(same_file(&dl.join(&row.filename), &reference("ok.bin")), "单文件内容与服务器一致");
        check(plain_name(&row.filename) == "ok.bin", format!("记录用的是服务器给的文件名：{}", row.filename));
    } else {
        dump();
    }
    check(shell::testing::current().is_some_and(|c| !c.loading), "导航变成下载：那个标签不再转圈");
    check(status().map_or(true, |s| !s.contains("加载失败")), "变成下载的导航不算加载失败：没有失败提示");
    // 新标签的第一次导航就是下载：标签留着，显示起始页
    check(shell::testing::tab_count() == tabs_before + 1, "第一次导航就是下载的新标签没有被关掉");
    check(shell::testing::current().is_some_and(|c| c.url == START_URL), "这个标签显示的是起始页");
    // 紧接着在同一个标签里再下一个：照样有人管，文件落在下载目录里
    let again = format!("{base}/ok.bin?again");
    let before = ids();
    shell::open_url(&again, false);
    support::wait(20_000, "同一个标签里接着再下一个：记录出现", || new_row(&again, &before).is_some());
    if let Some(row) = new_row(&again, &before) {
        wait_row(row.id, 20_000, "同一个标签里的第二个下载完成", |r| r.state == State::Done);
        check(same_file(&dl.join(&row.filename), &reference("ok.bin")), "第二个下载的文件落在下载目录里，内容正确");
    } else {
        dump();
    }

    // ---- 2. 并发两个同名文件 ----
    let (b, c) = (begin(&format!("{base}/ok.bin?b"), "并发：第一个开始"), begin(&format!("{base}/ok.bin?c"), "并发：第二个开始"));
    if let (Some(b), Some(c)) = (b, c) {
        support::wait(20_000, "并发下载两个都完成", || is_state(b.id, State::Done) && is_state(c.id, State::Done));
        let oks: Vec<String> = downloads::snapshot().iter().filter(|r| plain_name(&r.filename) == "ok.bin").map(|r| r.filename.clone()).collect();
        check(oks.len() == 4 && oks.iter().collect::<HashSet<_>>().len() == 4, format!("同名下载各有各的文件名：{oks:?}"));
        check(files_like(&dl, &reference("ok.bin")) == 4, "同名的自动编号，四个文件内容都对");
    } else {
        dump();
    }

    // ---- 3. 用户取消也能续传（按 WebView2 的 CanResume）----
    if let Some(row) = begin(&format!("{base}/slow.bin"), "慢速下载开始") {
        wait_row(row.id, 20_000, "慢速下载有进度", |r| r.state == State::Active && r.fraction.unwrap_or(0.0) > 0.1);
        check(
            downloads::total_fraction().is_some_and(|f| f > 0.0 && f < 1.0),
            "有下载在进行：工具栏下载按钮的进度在 0 和 1 之间",
        );
        ls(&dl, "下载进行中");
        downloads::cancel_item(row.id);
        wait_row(row.id, 5_000, "取消后停下来，记成「已取消」", |r| {
            r.state == State::Halted { cancelled: true, resumable: true }
        });
        check(row_of(row.id).is_some_and(|r| r.actions.contains(&Action::Resume)), "取消的记录仍有「继续」按钮");
        downloads::resume_item(row.id);
        wait_row(row.id, 20_000, "取消后点「继续」：接着下完", |r| r.state == State::Done);
        check(same_file(&dl.join(&row.filename), &reference("slow.bin")), "取消后续传的文件与服务器一致");
    } else {
        dump();
    }

    // ---- 4. 服务器中途掐断：系统自己带着 Range 续传，还是同一条记录 ----
    let cut_url = format!("{base}/cut.bin");
    if let Some(row) = begin(&cut_url, "会被掐断的下载开始") {
        wait_row(row.id, 40_000, "掐断后系统自己续传，下完", |r| r.state == State::Done);
        check(rows_for(&cut_url) == 1, "续传的那次开始并回了同一条记录，没有多出来");
        check(same_file(&dl.join(&row.filename), &reference("cut.bin")), "续传后的文件与服务器一致");
    } else {
        dump();
    }

    // ---- 5. 服务器不支持续传：自动重试是从头重下；试完了报中断，还能点「继续」----
    let noranging_url = format!("{base}/noranging.bin");
    if let Some(row) = begin(&noranging_url, "服务器不支持续传的下载开始") {
        let halted = wait_row(row.id, 40_000, "掐断、从头重下几次都没成：停下来，报「已中断」", |r| {
            r.state == State::Halted { cancelled: false, resumable: true }
        });
        check(halted && row_of(row.id).is_some_and(|r| r.actions.contains(&Action::Resume)), "中断的记录有「继续」按钮");
        check(rows_for(&noranging_url) == 1, "重试了几次也还是同一条记录");
        ls(&dl, "中断之后");
        // 服务器连不上时点「继续」：不成，回到「已中断」，不会一直挂着
        OFFLINE.store(true, Ordering::SeqCst);
        downloads::resume_item(row.id);
        let back = wait_row(row.id, 40_000, "连不上服务器：继续不成，回到「已中断」", |r| matches!(r.state, State::Halted { .. }));
        if !back {
            dump();
        }
        OFFLINE.store(false, Ordering::SeqCst);
        // 服务器好了：点「继续」是从头重下，下完
        CUT_NORANGING.store(false, Ordering::SeqCst);
        downloads::resume_item(row.id);
        wait_row(row.id, 40_000, "点「继续」：从头重下，下完", |r| r.state == State::Done);
        check(same_file(&dl.join(&row.filename), &reference("slow.bin")), "重新下完的文件与服务器一致");
        check(rows_for(&noranging_url) == 1, "还是同一条记录");
    } else {
        dump();
    }

    // ---- 6. <a download> 链接 ----
    let page = format!("{base}/page.html");
    shell::open_url(&page, true);
    support::wait(20_000, "含 <a download> 的页面加载完成", || {
        shell::testing::current().is_some_and(|c| c.url == page && !c.loading)
    });
    let plain = format!("{base}/plain.txt");
    let before = ids();
    shell::testing::execute("document.getElementById('a').click()");
    support::wait(20_000, "<a download> 链接触发下载", || new_row(&plain, &before).is_some());
    if let Some(row) = new_row(&plain, &before) {
        check(plain_name(&row.filename) == "linked.bin", format!("文件名用 download 属性：{}", row.filename));
        wait_row(row.id, 30_000, "<a download> 下载完成", |r| r.state == State::Done);
        check(same_file(&dl.join(&row.filename), &reference("plain.txt")), "<a download> 的内容与服务器一致");
    } else {
        dump();
    }

    // ---- 7. 询问保存位置：下载不等对话框 ----
    shell::testing::set_pref(|p| p.ask_download_path = true);
    downloads::set_test_panel_mode(true);
    if let Some(row) = begin(&format!("{base}/ok.bin?panel"), "询问位置模式：下载立刻开始（不等对话框）") {
        // 用户在对话框前停留 3 秒；256 KB 的小文件这会儿早就下完了
        support::run_for(3_000);
        check(is_state(row.id, State::Done), "选位置之前下载就已经下完");
        let chosen = downloads::test_choose_pending();
        support::run_for(100);
        check(chosen.as_ref().is_some_and(|p| same_file(p, &reference("ok.bin"))), "选好位置：文件挪到所选的位置，内容正确");
        check(
            chosen.as_ref().and_then(|p| p.parent().map(|d| d == dl)).unwrap_or(false),
            "所选位置在下载目录里",
        );
        let named = row_of(row.id).map(|r| r.filename);
        check(named.is_some() && named == file_name_of(chosen.as_deref()), "记录改成所选的文件名，状态是已完成");
        check(!names_in(&dl).iter().any(|n| n.contains(".lite-download-")), "挪走之后临时文件不在了");
    } else {
        dump();
    }
    // 没有总大小（chunked）：下载中途选位置，下完再挪
    if let Some(row) = begin(&format!("{base}/chunked.bin?panel"), "chunked 响应也立刻开始下载") {
        check(
            row_of(row.id).is_some_and(|r| r.state == State::Active && r.fraction.is_none()),
            "没有总大小：不显示百分比",
        );
        support::run_for(3_000);
        let chosen = downloads::test_choose_pending();
        wait_row(row.id, 30_000, "chunked 下载完成", |r| r.state == State::Done);
        check(chosen.as_ref().is_some_and(|p| same_file(p, &reference("chunked.bin"))), "chunked 文件挪到所选的位置，内容正确");
    } else {
        dump();
    }
    downloads::set_test_panel_mode(false);
    shell::testing::set_pref(|p| p.ask_download_path = false);

    // ---- 8. 只靠定时器：进度与完成照样更新（这里的轮询本来就挂在 0.3 秒的定时器上）----
    if let Some(row) = begin(&format!("{base}/slow.bin?timer"), "只靠定时器的下载开始") {
        wait_row(row.id, 20_000, "只靠定时器也能看到进度", |r| r.state == State::Active && r.fraction.unwrap_or(0.0) > 0.01);
        wait_row(row.id, 30_000, "只靠定时器也能标记完成", |r| r.state == State::Done);
        check(same_file(&dl.join(&row.filename), &reference("slow.bin")), "下完的文件与服务器一致（取消过的文件名可以重新下）");
    } else {
        dump();
    }
    check(downloads::total_fraction().is_none(), "没有进行中的下载：没有进度环");

    // ---- 9. 下载目录不可写（路径中间被一个文件挡着，目录建不出来）----
    let blocker = root.join("blocker");
    std::fs::write(&blocker, b"").expect("放一个挡路的文件");
    shell::testing::set_pref(|p| p.download_dir = blocker.join("nope").to_string_lossy().to_string());
    if let Some(row) = begin(&format!("{base}/ok.bin?nowrite"), "目录不可写：记录照样登记") {
        wait_row(row.id, 5_000, "目录不可写：记成中断，原因写在状态里", |r| {
            matches!(r.state, State::Halted { resumable: false, .. }) && r.line2.contains("无法写入下载目录")
        });
        check(status().is_some_and(|s| s.contains("无法写入下载目录")), "状态提示说了原因");
    } else {
        dump();
    }
    shell::testing::set_pref(|p| p.download_dir = dl_text.clone());

    // ---- 下载地址不进历史 ----
    let recorded = shell::history_entries("").unwrap_or_default();
    check(!recorded.iter().any(|e| e.url.contains("/ok.bin") || e.url.contains("/slow.bin")), "下载地址没有写进历史");
    check(
        recorded.iter().any(|e| e.url == page),
        format!("普通页面照常记：历史 {} → {} 条", history_before, recorded.len()),
    );

    // ---- 下载抽屉 ----
    let active = begin(&format!("{base}/slow.bin?keep"), "抽屉里留着的一条进行中的下载");
    let before = downloads::snapshot();
    click_tool(Tool::Download);
    check(shell::testing::drawer() == Some(Drawer::Downloads), "点工具栏的下载按钮：下载抽屉打开");
    let drawer_rect = ov::parts().0.expect("抽屉的矩形").1;
    let body = drawer::body_rect(drawer_rect);
    check(dlp::rows().len() == before.len() && before.len() >= 8, format!("抽屉里列出全部 {} 条记录", before.len()));
    check(dlp::scroll_offset() == 0.0, "打开时列表在顶部");
    check(dlp::content_height() > body.3, "记录比可视区高：能滚动");

    if let Some(active) = &active {
        let card = dlp::card(active.id).expect("进行中的记录有卡片");
        check(card.1 >= body.1 && card.1 + card.3 <= body.1 + body.3, "最新的排在最上面，看得见");
        let cancel = dlp::button(active.id, Hit::Cancel(active.id)).expect("下载中的卡片有「取消」");
        ov::move_to(center(cancel).0, center(cancel).1);
        check(dlp::hover() == (Some(active.id), Some(Hit::Cancel(active.id))), "移到「取消」上：卡片和按钮都悬停");
        ov::move_to(card.0 + card.2 / 2.0, card.1 + 10.0);
        check(dlp::hover() == (Some(active.id), None), "移到卡片别处：卡片悬停，按钮不悬停");
        check(is_state(active.id, State::Active), "只是移来移去：还在下载");
    }

    if let Some(done) = before.iter().find(|r| r.state == State::Done) {
        let link = dlp::button(done.id, Hit::Link(done.id)).expect("已完成的卡片有「复制链接」");
        ov::move_to(center(link).0, center(link).1);
        check(dlp::hover() == (Some(done.id), Some(Hit::Link(done.id))), "已完成的卡片：移到「复制链接」上");
        ov::click(center(link).0, center(link).1);
        support::run_for(40);
        check(status().as_deref() == Some("✓ 已复制下载链接"), "点「复制链接」：提示已复制");
        check(is_state(done.id, State::Done), "记录不受影响");
        let name = dlp::button(done.id, Hit::Open(done.id)).expect("文件名");
        check(dlp::hit(center(name).0, center(name).1) == Some(Hit::Open(done.id)), "文件名那一块点得开（自检里不真点：会调起默认程序）");
        check(dlp::button(done.id, Hit::Folder(done.id)).is_some(), "有「在资源管理器中显示」（自检里也不点：会弹出资源管理器）");
    }

    // ---- 滚动 ----
    let list_spot = (body.0 + body.2 / 2.0, body.1 + body.3 / 2.0);
    let oldest = before.iter().rev().find(|r| r.state == State::Done).expect("最旧的已完成记录");
    check(dlp::card(oldest.id).is_none_or(|c| c.1 + c.3 > body.1 + body.3), "最旧的一条在可视区下面");
    ov::wheel(list_spot.0, list_spot.1, -120);
    let one = dlp::scroll_offset();
    check(one > 0.0, "滚轮向下：列表往上卷");
    for _ in 0..40 {
        ov::wheel(list_spot.0, list_spot.1, -120);
    }
    let bottom = dlp::scroll_offset();
    check(bottom > one, "一直往下滚：越卷越多");
    let last = dlp::card(oldest.id).expect("卡片的矩形");
    check(last.1 + last.3 <= body.1 + body.3 + 0.01, "滚到底：最旧的一条露出来");

    // ---- 移除：记录没了，下好的文件保留 ----
    let file = dl.join(&oldest.filename);
    check(file.exists(), "移除之前：文件在");
    let remove = dlp::button(oldest.id, Hit::Remove(oldest.id)).expect("已完成的卡片有「移除」");
    ov::click(center(remove).0, center(remove).1);
    check(row_of(oldest.id).is_none(), "点「移除」：记录没了");
    check(file.exists(), "已完成的文件保留");

    // ---- 全部清除：已结束的都去掉，进行中的留着 ----
    for _ in 0..40 {
        ov::wheel(list_spot.0, list_spot.1, 120);
    }
    check(dlp::scroll_offset() == 0.0, "往上滚：回到顶部");
    let clear = drawer::clear_rect(drawer_rect.2);
    ov::click(drawer_rect.0 + clear.0 + clear.2 / 2.0, drawer_rect.1 + clear.1 + clear.3 / 2.0);
    let left = downloads::snapshot();
    check(
        left.len() == 1 && left[0].state == State::Active && active.as_ref().is_some_and(|a| a.id == left[0].id),
        format!("点「全部清除」：只留进行中的那一条（剩 {} 条）", left.len()),
    );
    check(file.exists(), "清除记录不删文件");
    check(dlp::rows().len() == 1, "抽屉里只剩那一条");

    if let Some(active) = active {
        let cancel = dlp::button(active.id, Hit::Cancel(active.id)).expect("「取消」");
        ov::click(center(cancel).0, center(cancel).1);
        wait_row(active.id, 5_000, "在抽屉里点「取消」：停下来", |r| matches!(r.state, State::Halted { cancelled: true, .. }));
        let remove = dlp::button(active.id, Hit::Remove(active.id)).expect("已取消的卡片有「移除」");
        ov::click(center(remove).0, center(remove).1);
        check(row_of(active.id).is_none(), "点「移除」：记录没了");
    }
    check(dlp::rows().is_empty() && dlp::content_height() < 100.0, "抽屉空了：只有「暂无下载记录」那么高");
    ov::key(VK_ESCAPE);
    check(shell::testing::drawer().is_none(), "Esc：关抽屉");
    support::wait(6_000, "开始下载的提示过期", || status().is_none());
    support::wait(3_000, "没有别的东西了：浮层藏起来", || !ov::visible());

    // ---- 收尾：下载目录里只有下好的文件 ----
    ls(&dl, "收尾");
    let everything = names_in(&dl);
    let leftovers: Vec<&String> =
        everything.iter().filter(|n| n.starts_with('.') || n.ends_with(".part") || n.ends_with(".crdownload") || n.ends_with(".download")).collect();
    check(leftovers.is_empty(), format!("下载目录里没有留下临时文件 {leftovers:?}"));
    let wrong: Vec<String> =
        everything.iter().filter(|n| !same_file(&dl.join(n), &reference(reference_name(n)))).map(|n| wrong_file(&dl, n)).collect();
    let contents_ok = check(wrong.is_empty(), format!("目录里的 {} 个文件内容都对{}：{everything:?}", everything.len(), if wrong.is_empty() { "" } else { "；不对的是" },));
    if !contents_ok {
        eprintln!("      {wrong:?}（目录留着：{}）", root.display());
    }
    downloads::set_test_clipboard(false);
    if contents_ok {
        let _ = std::fs::remove_dir_all(&root);
    }
    support::finish();
}

/// 一个内容不对的文件：名字、大小、按名字该对照哪个参考文件、参考文件的大小
fn wrong_file(dir: &Path, name: &str) -> String {
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).map_or_else(|e| format!("读不到（{}）", e.kind()), |n| n.to_string());
    let want = reference_name(name);
    format!("{name}（{} 字节；应同 {want}，参考 {} 字节）", size(&dir.join(name)), size(&dir.join("..").join("ref").join(want)))
}

/// 下载下来的文件名对应的参考文件（ok(1).bin / linked.bin 这些各自是同一份内容）
fn reference_name(name: &str) -> &'static str {
    // 只看去掉编号和扩展名之后的主文件名
    match plain_name(name).split('.').next().unwrap_or("") {
        "linked" => "plain.txt",
        "slow" | "noranging" => "slow.bin",
        "chunked" => "chunked.bin",
        "cut" => "cut.bin",
        _ => "ok.bin",
    }
}
