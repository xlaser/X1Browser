//! 广告过滤自检——不开窗口上屏、不联网（只连 127.0.0.1）：
//!
//!   cargo run -p shell-macos --example adblock_selftest
//!
//! 做法：在临时 HOME 里预置一份内容拦截器规则（阻断 /ad.js、隐藏 .ad-banner），
//! 直接让测试页成为启动后的首个标签，覆盖规则异步编译期间页面已经开始加载的真实路径：
//! 通过标准是服务器**收不到** /ad.js 请求、广告位样式为 display:none。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/cookies.rs"]
mod cookies;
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
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8">
<script src="/ad.js"></script></head><body>
<div id="ad" class="ad-banner" style="width:100px;height:20px">AD</div>
<div id="ok">ok</div></body></html>"#;

/// 预置的规则：阻断 ad.js；只在 127.0.0.1 上隐藏 .ad-banner
const RULES_JSON: &str = concat!(
    r#"[{"trigger":{"url-filter":"ad\\.js"},"action":{"type":"block"}},"#,
    r#"{"trigger":{"url-filter":".*","if-domain":["127.0.0.1"]},"#,
    r#""action":{"type":"css-display-none","selector":".ad-banner"}}]"#
);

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

fn eval_js(sh: &Rc<Shell>, js: &str) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let tx = Arc::new(std::sync::Mutex::new(Some(tx)));
    let tab = sh.current_tab()?;
    let block = block2::RcBlock::new(move |value: *mut objc2::runtime::AnyObject, _err: *mut objc2_foundation::NSError| {
        if !value.is_null() {
            let text: &NSString = unsafe { &*(value as *const NSString) };
            if let Some(tx) = tx.lock().unwrap().take() {
                let _ = tx.send(text.to_string());
            }
        }
    });
    unsafe {
        tab.webview()?.evaluateJavaScript_completionHandler(
            &NSString::from_str(js),
            Some(&block),
        );
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        sh.poll_current();
        if let Ok(value) = rx.try_recv() {
            return Some(value);
        }
        pump(0.05);
    }
    None
}

fn ad_display(sh: &Rc<Shell>) -> Option<String> {
    eval_js(sh, "getComputedStyle(document.getElementById('ad')).display")
}

fn reload_and_wait(sh: &Rc<Shell>, page_hits: &Arc<AtomicUsize>) -> bool {
    let before = page_hits.load(Ordering::SeqCst);
    sh.current_reload();
    wait_until(sh, 8.0, || {
        page_hits.load(Ordering::SeqCst) > before
            && sh.current_tab().is_some_and(|t| !unsafe { t.webview().unwrap().isLoading() })
    })
}

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

fn serve(
    mut stream: TcpStream,
    ad_hits: Arc<AtomicUsize>,
    page_hits: Arc<AtomicUsize>,
) -> std::io::Result<()> {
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
    let (body, ctype): (&[u8], &str) = match path.as_str() {
        "/page.html" => {
            page_hits.fetch_add(1, Ordering::SeqCst);
            (PAGE.as_bytes(), "text/html")
        }
        "/ad.js" => {
            ad_hits.fetch_add(1, Ordering::SeqCst);
            (b"window.adLoaded=true;", "application/javascript")
        }
        _ => {
            stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            return Ok(());
        }
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ctype,
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    Ok(())
}

fn main() {
    let cold_enable = std::env::var_os("LITE_ADBLOCK_COLD_ENABLE").is_some();
    let cold_navigate = std::env::var_os("LITE_ADBLOCK_COLD_NAVIGATE").is_some();
    let blank_first = std::env::var_os("LITE_ADBLOCK_BLANK_FIRST").is_some();
    let cold_start = cold_enable || cold_navigate;
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 临时 HOME：预置编译好的规则缓存，启动时直接走「编译 → 挂载」
        let root = std::env::temp_dir().join(format!("lite-adblock-selftest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser/adblock")).unwrap();
        std::env::set_var("HOME", &root);
        let cfg = root.join("Library/Application Support/X1Browser");
        std::fs::write(cfg.join("adblock/rules-0.json"), RULES_JSON).unwrap();
        // 缓存头：版本 / 类型开关与白名单指纹（默认全开、白名单空）/ 条数 / 更新时间 / 块数
        std::fs::write(
            cfg.join("adblock/meta.txt"),
            "v3\nimage,script,media,other,hide|\n2\n0\n1\n",
        )
        .unwrap();
        // 可选：用本机已有缓存做诊断，复制规则 JSON/meta 到临时 HOME，不触碰真实配置
        if let Some(source) = std::env::var_os("LITE_ADBLOCK_REAL_CACHE") {
            let source = std::path::PathBuf::from(source).join("adblock");
            let dest = cfg.join("adblock");
            std::fs::remove_dir_all(&dest).unwrap();
            std::fs::create_dir_all(&dest).unwrap();
            for entry in std::fs::read_dir(source).unwrap().flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name == "meta.txt" || (name.starts_with("rules-") && name.ends_with(".json")) {
                    std::fs::copy(entry.path(), dest.join(name)).unwrap();
                }
            }
            // 真实订阅未必匹配本自检的本地页面：只给临时副本追加确定命中的两条规则
            let first = dest.join("rules-0.json");
            let mut json = std::fs::read_to_string(&first).unwrap();
            json = json.trim_end().to_string();
            json.pop();
            json.push(',');
            json.push_str(RULES_JSON.trim().trim_start_matches('[').trim_end_matches(']'));
            json.push(']');
            std::fs::write(first, json).unwrap();
        }
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.adblock_enabled = !cold_start;
            p.save();
        }

        // 本地服务器
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本机端口");
        let port = listener.local_addr().unwrap().port();
        let ad_hits = Arc::new(AtomicUsize::new(0));
        let page_hits = Arc::new(AtomicUsize::new(0));
        let ad_hits_srv = ad_hits.clone();
        let page_hits_srv = page_hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if let Ok(stream) = stream {
                    let hits = ad_hits_srv.clone();
                    let pages = page_hits_srv.clone();
                    std::thread::spawn(move || {
                        let _ = serve(stream, hits, pages);
                    });
                }
            }
        });

        let page_url = format!("http://127.0.0.1:{port}/page.html");
        let initial_url = if blank_first { "about:blank".to_string() } else { page_url.clone() };
        let sh = Shell::build(&initial_url);
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }

        if blank_first {
            let mut blank_ok = wait_until(&sh, 15.0, || adblock::status().0 > 0);
            blank_ok &= expect(blank_ok, "空白启动页没有阻止后台规则加载");
            sh.prefs.borrow_mut().new_tab_links = false;
            sh.navigate(&page_url);
            let loaded = wait_until(&sh, 8.0, || {
                page_hits.load(Ordering::SeqCst) == 1
                    && sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading())
            });
            pump(0.3);
            let display = ad_display(&sh);
            blank_ok &= expect(
                loaded
                    && ad_hits.load(Ordering::SeqCst) == 0
                    && display.as_deref() == Some("none"),
                "空白启动页之后，同一标签的首次网站导航已带规则",
            );
            if blank_ok {
                println!("✅ 空白启动页后的首次导航自检通过");
                std::process::exit(0);
            }
            println!("❌ 空白启动页后的首次导航自检失败");
            std::process::exit(1);
        }

        if cold_start {
            let mut cold_ok = wait_until(&sh, 8.0, || {
                sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading())
            });
            cold_ok &= expect(
                cold_ok && ad_hits.load(Ordering::SeqCst) == 1,
                "冷启动关闭过滤：首个页面未拦截广告脚本",
            );
            let pages_before = page_hits.load(Ordering::SeqCst);
            sh.prefs.borrow_mut().adblock_enabled = true;
            if cold_navigate {
                sh.prefs.borrow_mut().new_tab_links = false;
                sh.navigate(&page_url);
            } else {
                sh.current_reload();
            }
            let enabled = wait_until(&sh, 15.0, || {
                adblock::status().0 > 0
                    && page_hits.load(Ordering::SeqCst) > pages_before
                    && sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading())
            });
            cold_ok &= expect(enabled, "开启过滤后刷新：已下载规则自动加载并完成导航");
            cold_ok &= expect(
                ad_hits.load(Ordering::SeqCst) == 1,
                "开启过滤后的刷新没有再次请求广告脚本",
            );
            if cold_ok {
                println!("✅ 冷启动后开启过滤自检通过");
                std::process::exit(0);
            }
            println!("❌ 冷启动后开启过滤自检失败");
            std::process::exit(1);
        }

        let mut all_ok = true;

        // 等规则编译完成（WKContentRuleList 编译是异步的）
        let ready = wait_until(&sh, 15.0, || adblock::status().0 > 0);
        all_ok &= expect(ready, "规则加载完成并挂载");

        // 首个标签就是测试页：不能再新建一个带规则配置的标签来绕过启动竞态
        let loaded = wait_until(&sh, 8.0, || {
            sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading())
        });
        all_ok &= expect(loaded, "测试页加载完成");

        // 广告脚本必须被拦截：服务器一次都不该收到 /ad.js
        pump(0.5);
        let hits = ad_hits.load(Ordering::SeqCst);
        all_ok &= expect(hits == 0, &format!("广告脚本请求被拦截（服务器收到 {hits} 次）"));

        // 广告位必须被隐藏（用 JS 读计算样式）
        let display = ad_display(&sh);
        println!("  广告位 display = {display:?}");
        all_ok &= expect(display.as_deref() == Some("none"), "广告位被隐藏（display:none）");

        // 同一标签关闭过滤后直接刷新：旧规则必须被移除，不需要关掉页面重建
        let hits_before_disable = ad_hits.load(Ordering::SeqCst);
        sh.prefs.borrow_mut().adblock_enabled = false;
        all_ok &= expect(reload_and_wait(&sh, &page_hits), "关闭过滤后的刷新完成");
        let display = ad_display(&sh);
        all_ok &= expect(
            ad_hits.load(Ordering::SeqCst) > hits_before_disable
                && display.as_deref() != Some("none"),
            "刷新立即反映关闭过滤（脚本放行、广告位显示）",
        );

        // 再打开并刷新：已有编译规则应重新挂回当前 WebView
        let hits_before_enable = ad_hits.load(Ordering::SeqCst);
        sh.prefs.borrow_mut().adblock_enabled = true;
        all_ok &= expect(reload_and_wait(&sh, &page_hits), "重新开启过滤后的刷新完成");
        let display = ad_display(&sh);
        all_ok &= expect(
            ad_hits.load(Ordering::SeqCst) == hits_before_enable
                && display.as_deref() == Some("none"),
            "刷新立即反映重新开启过滤",
        );

        // 更新为一条与本站无关的规则：不关闭标签，刷新后旧拦截必须失效
        // （编译结果里还有一条内置补充隐藏规则，所以是 2 条）
        adblock::update("", "||example.com^\n");
        let update_ready = wait_until(&sh, 15.0, || {
            let (count, updated, _error, _running) = adblock::status();
            count == 2 && updated != Some(0)
        });
        all_ok &= expect(update_ready, "更新后的规则编译完成");
        let hits_before_update = ad_hits.load(Ordering::SeqCst);
        all_ok &= expect(reload_and_wait(&sh, &page_hits), "规则更新后的刷新完成");
        let display = ad_display(&sh);
        all_ok &= expect(
            ad_hits.load(Ordering::SeqCst) > hits_before_update
                && display.as_deref() != Some("none"),
            "刷新立即使用更新后的规则，而不是旧列表",
        );

        if all_ok {
            for (mode, label) in [
                ("LITE_ADBLOCK_COLD_ENABLE", "冷启动关闭 → 开启 → 刷新的子进程场景"),
                ("LITE_ADBLOCK_COLD_NAVIGATE", "冷启动关闭 → 开启 → 地址栏导航的子进程场景"),
                ("LITE_ADBLOCK_BLANK_FIRST", "空白启动页 → 规则就绪 → 当前标签首次导航"),
            ] {
                let child_ok = std::process::Command::new(std::env::current_exe().unwrap())
                    .env(mode, "1")
                    .status()
                    .map(|status| status.success())
                    .unwrap_or(false);
                all_ok &= expect(child_ok, label);
            }
        }

        println!();
        if all_ok {
            println!("✅ 广告过滤自检全部通过");
            std::process::exit(0);
        } else {
            println!("❌ 广告过滤自检有失败项");
            std::process::exit(1);
        }
    });
}
