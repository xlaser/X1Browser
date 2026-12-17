//! 磁盘缓存上限的自检（窗口不上屏；只连 127.0.0.1 上本次运行自己起的服务器）。
//!
//!   cargo run -p shell-windows --example disk_cache_selftest
//!
//! 设置成磁盘模式、磁盘缓存大小 64 MB，数据目录换成设置里指定的一个（带空格和中文，不在默认位置），
//! 让页面下载 400 个各 1 MiB、可缓存的文件（共 400 MiB），再量那个目录里 HTTP 缓存的大小：
//!   · 上限生效：缓存停在设定值附近，不跟着下载量涨。WebView2 的这个上限是软的——开发这个自检时
//!     量过，停在设定值的 1.3 到 2 倍之间，所以按「不超过上限的 2.5 倍」判，不按严格不超过判；
//!   · 再下载一遍同样的文件，缓存还停在那里，不会越用越大。
//! 页面引擎一个进程只起一次，上限和目录在它的启动参数里：设置要在建窗口之前写进盘。
//! 退出码 0 = 全部通过

mod support;

use shell_windows::shell;
use shell_windows::window::testing as ui;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use support::check;

/// 设定的磁盘缓存上限（MB）
const QUOTA_MB: u32 = 64;
/// 每个文件 1 MiB，共下这么多
const FILE_BYTES: usize = 1024 * 1024;
const FILES: usize = 400;
const MIB: u64 = 1024 * 1024;
/// 缓存目录允许长到这么大：上限的 2.5 倍。实测 64 MB 的上限停在 100 MiB 上下（见文件头）
const CEILING_MB: u64 = 160;
/// 下载 400 MiB 之后缓存里至少得有这么多：说明文件确实进了缓存
const FLOOR_MB: u64 = 32;

/// 一个只在 127.0.0.1 上的小网站：`/` 是下载页，`/big/<序号>` 是一个可缓存的 1 MiB 文件
fn serve() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("绑定回环端口");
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
    let (mime, body): (&str, Vec<u8>) = if path.starts_with("/big/") {
        // 伪随机内容（不可压缩）。页面等每个响应读完才要下一个，所以一次只生成这一份
        let blob = (0..FILE_BYTES).map(|i| (i.wrapping_mul(6364136223846793005) >> 33) as u8).collect();
        ("application/octet-stream", blob)
    } else {
        let page = format!(
            r#"<script>
(async function () {{
  let n = 0;
  for (let i = 0; i < {FILES}; i++) {{
    const r = await fetch('/big/' + i);
    const b = await r.arrayBuffer();
    n += b.byteLength;
  }}
  document.title = 'done:' + n;
}})();
</script>"#
        );
        ("text/html; charset=utf-8", page.into_bytes())
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: public, max-age=86400\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)
}

fn dir_size(p: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| {
            let Ok(md) = e.metadata() else { return 0 };
            if md.is_dir() {
                dir_size(&e.path())
            } else {
                md.len()
            }
        })
        .sum()
}

/// 让当前页面把文件下载一遍，等它报下完了（标题 `done:<字节数>`）
fn download(base: &str, what: &str) -> String {
    shell::open_url(&format!("{base}/?t={what}"), false);
    support::wait(180_000, what, || shell::testing::current().is_some_and(|c| c.title.starts_with("done:")));
    shell::testing::current().map(|c| c.title).unwrap_or_default()
}

/// 设置里指定的数据目录：带空格和中文，放在自检的数据目录下面（收尾时一起删）
fn data_dir() -> std::path::PathBuf {
    support::data_dir().join("D 盘").join("页面数据")
}

/// 等一等让缓存写完、整理完，再量 HTTP 缓存目录有多大（MiB）
fn cache_mib() -> u64 {
    // 缓存是边收边写的，整理也在后台：给它几秒
    support::run_for(5_000);
    dir_size(&data_dir().join("EBWebView").join("Default").join("Cache").join("Cache_Data")) / MIB
}

fn main() {
    support::init();
    // 页面引擎的启动参数（缓存上限、数据目录）在建窗口的时候就定了：先把设置写进盘
    let mut prefs = lite_core::prefs::Prefs::default();
    prefs.cache_backend = "disk".into();
    prefs.cache_quota_mb = QUOTA_MB;
    prefs.engine_data_dir = data_dir().to_string_lossy().to_string();
    prefs.save();

    let port = serve();
    let base = format!("http://127.0.0.1:{port}");
    check(ui::hidden_window(Some(format!("{base}/?t=1"))), "建窗口");
    let prefs = shell::testing::prefs();
    check(prefs.cache_backend == "disk" && prefs.cache_quota_mb == QUOTA_MB, "磁盘模式，磁盘缓存大小 64 MB");
    check(shell::testing::engine_data_dir() == data_dir() && shell::data_dir_fallback().is_none(), "页面引擎拿的是设置里的数据目录，没有退回默认目录");

    let total = FILES as u64 * FILE_BYTES as u64 / MIB;
    let title = download(&base, "第一遍：下载 400 MiB");
    check(title == format!("done:{}", FILES * FILE_BYTES), format!("页面把 {total} MiB 都下完了（{title}）"));
    let first = cache_mib();
    check(first >= FLOOR_MB, format!("文件进了缓存：缓存目录 {first} MiB"));
    check(first <= CEILING_MB, format!("缓存停在设定值附近：{first} MiB（上限 64 MB，没超过 {CEILING_MB} MiB）"));

    download(&base, "第二遍：同样的文件再下一遍");
    let second = cache_mib();
    check(second >= FLOOR_MB && second <= CEILING_MB, format!("再下一遍，缓存没有越用越大：{second} MiB"));
    check(!lite_core::paths::cache_dir().join("EBWebView").exists(), "默认的数据目录下没留东西");
    support::finish();
}
