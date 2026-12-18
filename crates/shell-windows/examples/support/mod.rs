//! Windows 壳自检程序的公共部分：隔离的配置目录、一个只在本机回环上的小网站、断言与汇总。
//! 自检的做法：建一个不上屏的窗口，把消息原样发给它的窗口过程，跑消息循环，看状态对不对。
//! 这个模块每个自检程序各编一份，谁只用得上其中几个函数：没用的不报

#![allow(dead_code)]

use shell_windows::window;
use std::cell::Cell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;

thread_local! {
    static FAILED: Cell<u32> = const { Cell::new(0) };
    static CHECKS: Cell<u32> = const { Cell::new(0) };
}

/// 自检的数据目录：平时一个进程一份。分几趟跑的自检（见 examples/cookies.rs）由调度的一方
/// 用 `LITE_SELFTEST_DIR` 指定一个共用的目录，退出时也不删（`LITE_SELFTEST_KEEP`），由它收尾
pub fn data_dir() -> std::path::PathBuf {
    std::env::var_os("LITE_SELFTEST_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("lite-selftest-{}", std::process::id())))
}

/// 进程级准备。设置、历史、页面引擎的数据都指到临时目录：自检不碰用户真实的那一份。
/// 收藏栏的自动展开会去看真的鼠标位置：自检里把它定在窗口外面，谁也别受影响。
/// 自检窗口不上屏，也不能抢用户的前台（见 keep_foreground_where_it_was）
pub fn init() {
    keep_foreground_where_it_was();
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("LOCALAPPDATA", &dir);
    // 设置在内存里是进程共用的一份：换了数据目录，先前读进来的那份作废
    lite_core::prefs::SharedPrefs::forget();
    // 配置是空的：别让「第一次启动拿随包带的规则起头」把四份订阅拷进来（要试这条路的自检自己打开）
    shell_windows::adblock::testing::bundled(false);
    shell_windows::init().expect("初始化失败");
    window::testing::isolate_instance();
    shell_windows::bookmark_bar::testing::mouse(-1000.0, -1000.0);
}

/// 自检不上屏，却不该抢用户的前台。从终端跑自检时系统允许这个进程激活自己：页面引擎建好、取焦点的
/// 时候，那个看不见的窗口真会变成前台窗口，用户手里正用的程序就丢了键盘（2026-12-15 看到）。
/// 看门狗线程盯着前台窗口：一旦落到本进程头上，就还给自检启动前的那个
fn keep_foreground_where_it_was() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow};
    // 句柄按整数带进线程（HWND 本身不能跨线程）
    let before = unsafe { GetForegroundWindow() }.0 as isize;
    let mine = std::process::id();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(30));
        let now = unsafe { GetForegroundWindow() };
        if now.is_invalid() || now.0 as isize == before {
            continue;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(now, Some(&mut pid));
            // 这一刻本进程就是前台进程，系统允许它把前台让出去
            if pid == mine {
                let _ = SetForegroundWindow(HWND(before as *mut std::ffi::c_void));
            }
        }
    });
}

/// 断言：失败只记一笔，接着往下跑，最后一起报
pub fn check(ok: bool, what: impl AsRef<str>) -> bool {
    CHECKS.with(|c| c.set(c.get() + 1));
    if ok {
        eprintln!("  ok    {}", what.as_ref());
    } else {
        FAILED.with(|f| f.set(f.get() + 1));
        eprintln!("  FAIL  {}", what.as_ref());
    }
    ok
}

/// 跑消息循环，等到 `done` 成立（最多 `ms` 毫秒）。等待本身也算一条断言
pub fn wait(ms: u64, what: impl AsRef<str>, done: impl FnMut() -> bool) -> bool {
    let ok = window::testing::pump_until(done, ms);
    check(ok, format!("等到：{}", what.as_ref()))
}

/// 让消息循环空转 `ms` 毫秒（等定时器轮询之类的周期性动作跑过）
pub fn run_for(ms: u64) {
    let _ = window::testing::pump_until(|| false, ms);
}

/// 读出此刻内存里的 Cookie（每条「名=值 @域」）。引擎正忙着取上一次的列表时读不到，等它能读为止（最多 5 秒）。
/// 还是读不到是 None——别把它当成「没有 Cookie」，那样会报出假的「Cookie 被删了」
pub fn cookies() -> Option<Vec<String>> {
    let mut read = None;
    wait(5_000, "读到 Cookie 列表", || {
        read = shell_windows::cookies::testing::snapshot();
        read.is_some()
    });
    read
}

/// 报结果并退出。退出码 0 = 全部通过
fn report() -> ! {
    let (failed, checks) = (FAILED.with(Cell::get), CHECKS.with(Cell::get));
    if failed == 0 {
        eprintln!("通过：{checks} 项");
    } else {
        eprintln!("未通过：{failed} / {checks} 项");
    }
    // 图标库的句柄还开着会占着文件：先放掉
    shell_windows::favicon::testing::forget_memory();
    if std::env::var_os("LITE_SELFTEST_KEEP").is_none() {
        remove_later(data_dir());
    }
    std::process::exit(if failed == 0 { 0 } else { 1 })
}

/// 删掉自检的临时目录。页面引擎的子进程退出要一小会儿，它们占着的文件等一下才删得掉
fn remove_later(dir: std::path::PathBuf) {
    for _ in 0..50 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    eprintln!("注意：自检的临时目录没删干净：{}", dir.display());
}

/// 收尾：关窗口（窗口应该还开着），报结果
pub fn finish() -> ! {
    check(window::testing::close_window(), "关窗口后正常退出");
    report()
}

/// 收尾，但窗口已经关掉了（比如自检要先关窗、再检查留在盘上的东西）：报结果、删临时目录
pub fn done() -> ! {
    report()
}

/// 页面引擎退出了没有：它的用户数据目录还有人占着的话改不了名。最多等 20 秒。
/// 要检查页面引擎留在盘上的东西，或者分几次运行、共用同一份数据目录时，先等它退出
pub fn wait_engine_gone() -> bool {
    let data = data_dir().join("X1Browser").join("webview2");
    let probe = data.with_file_name("webview2-probe");
    if !data.exists() {
        return true;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if std::fs::rename(&data, &probe).is_ok() {
            let _ = std::fs::rename(&probe, &data);
            return true;
        }
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// 收尾，但窗口应该已经自己关了（比如关掉了最后一个标签）。
/// 在此之前先把手上的消息处理完
pub fn finish_after_quit() -> ! {
    check(window::testing::pump_until_quit(3_000), "窗口自己关掉、程序退出");
    report()
}

/// 一个只在 127.0.0.1 上的小网站：`pages` 是 路径 → HTML。返回它的地址（http://127.0.0.1:端口）。
/// 每个连接只答一次就关——够自检用，不用处理长连接
pub fn site(pages: &[(&str, &str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
    let port = listener.local_addr().expect("端口").port();
    let pages: HashMap<String, String> =
        pages.iter().map(|(path, html)| ((*path).to_string(), (*html).to_string())).collect();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let path = request.split_whitespace().nth(1).unwrap_or("/");
            let (status, mime, body) = match pages.get(path) {
                Some(html) => ("200 OK", "text/html; charset=utf-8", html.clone()),
                None => ("404 Not Found", "text/plain", String::new()),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        }
    });
    format!("http://127.0.0.1:{port}")
}
