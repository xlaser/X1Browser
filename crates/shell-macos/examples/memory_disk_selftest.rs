//! 内存缓存模式落盘审计（不上屏）：
//!   cargo run -p shell-macos --example memory_disk_selftest
//!
//! 打开一个会写 localStorage/sessionStorage/cookie/IndexedDB、并请求可缓存资源的
//! 本地页面，然后扫描临时 HOME/TMPDIR：页面内容（地址、标题、脚本、存储值）不应
//! 出现在任何磁盘文件里。已知且预期的例外（设置/收藏/历史/规则）会单独列出。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/cookies.rs"]
mod cookies;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/history_panel.rs"]
mod history_panel;
#[path = "../src/hover.rs"]
mod hover;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/site_list_editor.rs"]
mod site_list_editor;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::rc::Retained;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
use objc2_foundation::NSString;
use shell::Shell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

const URL_PATH: &str = "/lite-memory-secret-7f3a";
const SECRET_TITLE: &str = "LITE_DISK_SECRET_TITLE_7f3a";
const SECRET_LOCAL: &str = "LITE_LOCAL_7f3a";
const SECRET_COOKIE: &str = "LITE_COOKIE_7f3a";
const SECRET_ASSET: &str = "LITE_ASSET_7f3a";

fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < timeout {
        sh.poll_current();
        if f() {
            return true;
        }
        pump(0.05);
    }
    f()
}

fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本机端口");
    let port = listener.local_addr().unwrap().port();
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

fn page() -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>{SECRET_TITLE}</title></head>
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

fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim_end().is_empty() {
            break;
        }
    }
    let (body, ctype, cache) = match path.as_str() {
        p if p == URL_PATH => (page(), "text/html", "no-store"),
        "/asset.js" => (
            format!("/* {SECRET_ASSET} */ window.__lite_asset = 1;").to_string(),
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
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, files);
        } else {
            files.push(p);
        }
    }
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let root = std::env::temp_dir().join(format!("lite-memdisk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let tmp = root.join("tmp");
        std::fs::create_dir_all(home.join("Library/Application Support/X1Browser")).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("TMPDIR", &tmp);
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.cache_backend = "memory".into();
            p.persist_cookies = false; // 本次不保存 cookie 文件
            p.history_enabled = false; // 本次不写历史
            p.adblock_enabled = false; // 不写规则缓存
            p.save();
        }

        let port = start_server();
        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        sh.new_tab(&format!("http://127.0.0.1:{port}{URL_PATH}"));
        let loaded = wait_until(&sh, 10.0, || {
            sh.current_tab()
                .map(|t| !t.webview().unwrap().isLoading())
                .unwrap_or(false)
        });
        // 给 localStorage/IndexedDB/缓存一点时间
        pump(3.0);

        // 再导航一次，模拟正常浏览
        sh.new_tab("about:blank");
        pump(1.0);

        let mut files = Vec::new();
        walk(&home, &mut files);
        walk(&tmp, &mut files);
        println!("临时 HOME/TMPDIR 文件数 = {}", files.len());
        for f in &files {
            println!("  {}", f.strip_prefix(&root).unwrap_or(f).display());
        }

        let markers = [
            (URL_PATH, "页面地址"),
            (SECRET_TITLE, "页面标题"),
            (SECRET_LOCAL, "localStorage/sessionStorage/IndexedDB 值"),
            (SECRET_COOKIE, "document.cookie 值"),
            (SECRET_ASSET, "缓存资源内容"),
        ];
        let mut leaks = Vec::new();
        for f in &files {
            let Ok(bytes) = std::fs::read(f) else { continue };
            for (m, what) in markers {
                if bytes.windows(m.len()).any(|w| w == m.as_bytes()) {
                    leaks.push(format!("{} -> {} ({what})", f.display(), m));
                }
            }
        }

        let mut ok = loaded;
        if leaks.is_empty() {
            println!("✓ 页面内容没有出现在任何磁盘文件里");
        } else {
            ok = false;
            println!("❌ 发现页面内容落盘：");
            for l in &leaks {
                println!("  {l}");
            }
        }

        println!();
        if ok {
            println!("✅ 内存模式落盘审计通过（页面数据零落盘）");
            std::process::exit(0);
        } else {
            println!("❌ 内存模式落盘审计失败");
            std::process::exit(1);
        }
    });
}
