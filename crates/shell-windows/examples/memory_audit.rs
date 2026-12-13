//! 内存模式落盘审计（不上屏；只连本机回环上本次运行自己起的服务器）：
//!
//!   cargo run -p shell-windows --example memory_audit_selftest
//!
//! 打开一个会写 localStorage / sessionStorage / cookie / IndexedDB、并请求可缓存资源的本地页面，
//! 关窗之后再扫描自检的数据目录（设置、历史、Cookie 备份、页面引擎的用户数据目录都在里面）：
//! 页面内容（地址、标题、脚本、存储值）不应以明文出现在任何文件里，UTF-8 和 UTF-16 两种编码都查。
//! 设置全是默认值（内存模式、记录历史、加密保存 Cookie）：会落盘的只有历史库和 Cookie 备份，
//! 它们都是密文。和 macOS 版的 memory_disk_selftest 用例一一对应（那边扫的是临时 HOME/TMPDIR）。

mod support;

use shell_windows::shell;
use shell_windows::window::testing as ui;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use support::check;

const URL_PATH: &str = "/lite-memory-secret-7f3a";
const SECRET_TITLE: &str = "LITE_DISK_SECRET_TITLE_7f3a";
const SECRET_LOCAL: &str = "LITE_LOCAL_7f3a";
const SECRET_COOKIE: &str = "LITE_COOKIE_7f3a";
const SECRET_ASSET: &str = "LITE_ASSET_7f3a";

/// 被审计的页面：四种存储各写一个值，再请求一个可以长期缓存的脚本（标签里一次、fetch 一次）
fn page() -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>{SECRET_TITLE}</title>
<script src="/asset.js"></script></head>
<body>memory audit
<script>
try {{ localStorage.setItem('lite_secret', '{SECRET_LOCAL}'); }} catch (e) {{}}
try {{ sessionStorage.setItem('lite_secret', '{SECRET_LOCAL}'); }} catch (e) {{}}
document.cookie = 'lite_cookie={SECRET_COOKIE}; path=/';
try {{ indexedDB.open('lite_audit', 1).onupgradeneeded = function(e) {{ e.target.result.createObjectStore('t').put('{SECRET_LOCAL}', 'k'); }}; }} catch (e) {{}}
fetch('/asset.js').then(r => r.text()).then(t => document.title = '{SECRET_TITLE}:' + t.length);
</script></body></html>"#
    )
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本机端口");
    let port = listener.local_addr().expect("端口").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if let Ok(stream) = stream {
                std::thread::spawn(move || {
                    let _ = serve(stream);
                });
            }
        }
    });
    port
}

fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim_end().is_empty() {
            break;
        }
    }
    let (body, ctype, cache) = match path.as_str() {
        p if p == URL_PATH => (page(), "text/html; charset=utf-8", "no-store"),
        "/second" => (
            "<!doctype html><html><head><title>second</title></head><body>second</body></html>".to_string(),
            "text/html; charset=utf-8",
            "no-store",
        ),
        "/asset.js" => (
            format!("/* {SECRET_ASSET} */ window.__lite_asset = 1;"),
            "application/javascript",
            "public, max-age=31536000, immutable",
        ),
        _ => {
            stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            return Ok(());
        }
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nCache-Control: {cache}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    Ok(())
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, files);
        } else {
            files.push(path);
        }
    }
}

/// 这个标记以 UTF-8 或者 UTF-16 出现在这些字节里没有
fn contains(bytes: &[u8], marker: &str) -> bool {
    let utf16: Vec<u8> = marker.encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes.windows(marker.len()).any(|w| w == marker.as_bytes())
        || bytes.windows(utf16.len()).any(|w| w == utf16)
}

/// 扫描数据目录里的每个文件。返回有没有发现页面内容
fn audit(root: &Path) -> bool {
    let mut files = Vec::new();
    walk(root, &mut files);
    eprintln!("数据目录里的文件数：{}", files.len());
    let markers = [
        (URL_PATH, "页面地址"),
        (SECRET_TITLE, "页面标题"),
        (SECRET_LOCAL, "localStorage / sessionStorage / IndexedDB 值"),
        (SECRET_COOKIE, "document.cookie 值"),
        (SECRET_ASSET, "缓存资源内容"),
    ];
    let (mut leaks, mut unreadable) = (Vec::new(), Vec::new());
    for file in &files {
        let Ok(bytes) = std::fs::read(file) else {
            unreadable.push(file.clone());
            continue;
        };
        let shown = file.strip_prefix(root).unwrap_or(file).display().to_string();
        for (marker, what) in markers {
            if contains(&bytes, marker) {
                leaks.push(format!("{shown} -> {marker}（{what}）"));
            }
        }
    }
    check(unreadable.is_empty(), format!("所有文件都读得了（读不了 {} 个）", unreadable.len()));
    check(leaks.is_empty(), format!("页面内容没有以明文出现在任何磁盘文件里（发现 {} 处）", leaks.len()));
    for leak in &leaks {
        eprintln!("  落盘：{leak}");
    }
    let home = root.join("X1Browser");
    check(
        home.join("history.db").is_file() && home.join("cookies.enc").is_file(),
        "历史库和 Cookie 备份都在（上面查过：里面没有明文）",
    );
    // 页面引擎留在盘上的东西有多大：列出最大的几个，核对用
    let mut sized: Vec<(u64, String)> = files
        .iter()
        .filter_map(|file| {
            let len = std::fs::metadata(file).ok().map(|meta| meta.len())?;
            Some((len, file.strip_prefix(root).unwrap_or(file).display().to_string()))
        })
        .collect();
    sized.sort_by(|a, b| b.0.cmp(&a.0));
    let total: u64 = sized.iter().map(|(len, _)| len).sum();
    eprintln!("  合计 {} KB，最大的几个：", total / 1024);
    for (len, name) in sized.iter().take(8) {
        eprintln!("  {len:>9} 字节  {name}");
    }
    leaks.is_empty()
}

fn main() {
    support::init();
    let port = start_server();
    let url = format!("http://127.0.0.1:{port}{URL_PATH}");
    check(ui::hidden_window(Some(url.clone())), "建窗口（不上屏），打开会写各种存储的页面");
    // 页面取到资源后把长度接在标题后面：标题不再等于原标题，就是脚本跑完了
    let loaded = support::wait(15_000, "页面加载完，脚本也取到了资源", || {
        shell::testing::current()
            .is_some_and(|c| c.url == url && c.title.starts_with(SECRET_TITLE) && c.title != SECRET_TITLE)
    });
    // 给 localStorage / IndexedDB / 缓存一点时间
    support::run_for(3_000);
    // 再开一个页面，模拟正常浏览
    let second = format!("http://127.0.0.1:{port}/second");
    shell::open_url(&second, true);
    support::wait(15_000, "第二个页面加载完", || {
        shell::testing::current().is_some_and(|c| c.url == second && !c.loading)
    });
    support::run_for(1_500);
    // 关窗口、等页面引擎退出：占着的文件放开、缓冲落盘，扫的才是留在盘上的东西
    check(ui::close_window(), "关窗口后正常退出");
    check(support::wait_engine_gone(), "页面引擎退出，用户数据目录没人占了");
    let root = lite_core::paths::config_dir().parent().expect("数据目录").to_path_buf();
    let clean = audit(&root);
    check(loaded && clean, "内存模式：页面数据零落盘");
    support::done();
}
