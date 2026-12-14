//! 下载自检——不开窗口上屏、不联网（只连 127.0.0.1 上本次启动的服务器）：
//!
//!   cargo run -p shell-macos --example download_selftest
//!
//! 覆盖：单文件完成、并发、取消后继续、中断后继续、没有续传数据时不能继续、
//! `<a download>` 链接、下载目录不可写、下载列表按可视宽度排版（常驻滚动条不盖住卡片）。
//!
//! 每个场景都用真文件逐字节比对；进度轮询由自检自己驱动（`Shell::build` 没装
//! app delegate，`litePoll:` 定时器不会起，这里直接调 `poll_current`）。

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

use lite_core::download::State;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplicationActivationPolicy, NSApplicationDelegate, NSScrollView};
use objc2_foundation::NSString;
use shell::Shell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

const OK_SIZE: usize = 256 * 1024;
const SLOW_SIZE: usize = 4 * 1024 * 1024;
const CUT_AT: usize = 1024 * 1024;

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
    cut: Option<usize>,
    chunk: usize,
    delay_ms: u64,
    /// 不发 Content-Length，用 chunked 编码（模拟没有总大小的响应）
    chunked: bool,
}

fn slow_spec() -> Spec {
    Spec {
        ctype: "application/octet-stream",
        data: payload(SLOW_SIZE),
        ranges: true,
        etag: true,
        cut: None,
        chunk: 64 * 1024,
        delay_ms: 20,
        chunked: false,
    }
}

fn spec_for(path: &str) -> Option<Spec> {
    let octet = "application/octet-stream";
    match path {
        "/ok.bin" => Some(Spec {
            ctype: octet,
            data: payload(OK_SIZE),
            ranges: true,
            etag: true,
            cut: None,
            chunk: 64 * 1024,
            delay_ms: 0,
            chunked: false,
        }),
        "/slow.bin" => Some(slow_spec()),
        "/chunked.bin" => Some(Spec {
            ctype: octet,
            data: payload(SLOW_SIZE),
            ranges: true,
            etag: true,
            cut: None,
            chunk: 64 * 1024,
            delay_ms: 20,
            chunked: true,
        }),
        "/cut.bin" => Some(Spec {
            cut: Some(CUT_AT),
            delay_ms: 10,
            chunked: false,
            ..slow_spec()
        }),
        "/noranging.bin" => Some(Spec {
            ctype: octet,
            data: payload(SLOW_SIZE),
            ranges: false,
            etag: false,
            cut: Some(CUT_AT),
            chunk: 64 * 1024,
            delay_ms: 10,
            chunked: false,
        }),
        "/plain.txt" => Some(Spec {
            ctype: "text/plain",
            data: payload(SLOW_SIZE),
            ranges: true,
            etag: true,
            cut: None,
            chunk: 64 * 1024,
            delay_ms: 20,
            chunked: false,
        }),
        "/page.html" => Some(Spec {
            ctype: "text/html",
            data: PAGE.as_bytes().to_vec(),
            ranges: false,
            etag: false,
            cut: None,
            chunk: 64 * 1024,
            delay_ms: 0,
            chunked: false,
        }),
        _ => None,
    }
}

/// 起本机服务器，返回端口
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

fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string();
    let mut range_header = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(v) = trimmed.strip_prefix("Range:") {
            range_header = Some(v.trim().to_string());
        }
    }
    let Some(spec) = spec_for(&path) else {
        stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    };
    let total = spec.data.len();
    let (status, start, end) = match range_header.as_deref() {
        Some(r) if spec.ranges => {
            let v = r.strip_prefix("bytes=").unwrap_or("");
            let mut parts = v.splitn(2, '-');
            let s: usize = parts.next().unwrap_or("0").parse().unwrap_or(0);
            let e: usize = parts
                .next()
                .and_then(|x| x.parse().ok())
                .unwrap_or(total.saturating_sub(1));
            (206, s.min(total), e.min(total.saturating_sub(1)))
        }
        _ => (200, 0, total.saturating_sub(1)),
    };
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
    let cut = if range_header.is_none() { spec.cut } else { None };
    let mut sent = 0usize;
    for piece in body.chunks(spec.chunk) {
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
        if let Some(cut) = cut {
            if sent >= cut {
                // 中途断开：body 不足 Content-Length，客户端会报网络中断
                return Ok(());
            }
        }
    }
    if spec.chunked {
        stream.write_all(b"0\r\n\r\n")?;
        stream.flush()?;
    }
    Ok(())
}

// ============ runloop ============

fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<objc2::runtime::AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

fn poll(sh: &Rc<Shell>) {
    sh.poll_current();
}

fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < timeout {
        poll(sh);
        if f() {
            return true;
        }
        pump(0.05);
    }
    f()
}

fn find(name: &str) -> Option<downloads::Row> {
    downloads::snapshot().into_iter().find(|r| r.filename == name)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

/// (滚动视图宽, 可视区宽, 文档视图宽)
unsafe fn widths(scroll: &NSScrollView) -> (f64, f64, f64) {
    let doc = scroll
        .documentView()
        .map(|d| d.bounds().size.width)
        .unwrap_or(0.0);
    (
        scroll.bounds().size.width,
        drawer::visible_size(scroll).width,
        doc,
    )
}

define_class! {
    #[unsafe(super(objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    struct StubDelegate;

    impl StubDelegate {
        /// 与真实应用一致：定时器每 0.3 秒驱动一次状态轮询
        #[unsafe(method(litePoll:))]
        unsafe fn poll(&self, _sender: Option<&AnyObject>) {
            shell::with_shell(|sh| sh.poll_current());
        }

        #[unsafe(method(liteClearStatus:))]
        unsafe fn clear_status(&self, _sender: Option<&AnyObject>) {}
    }

    unsafe impl NSObjectProtocol for StubDelegate {}
    unsafe impl NSApplicationDelegate for StubDelegate {}
}

fn wait_until_no_manual_poll(timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed().as_secs_f64() < timeout {
        if f() {
            return true;
        }
        pump(0.05);
    }
    f()
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 隔离 HOME：设置写到临时目录，下载目录也在里面
        let root = std::env::temp_dir().join(format!("lite-dl-selftest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("dl")).unwrap();
        std::fs::create_dir_all(root.join("ref")).unwrap();
        std::env::set_var("HOME", &root);
        let dl = root.join("dl");
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.ask_download_path = false;
            p.download_dir = dl.to_string_lossy().to_string();
            p.save();
        }
        // 参考文件（服务器用同一函数生成）
        std::fs::write(root.join("ref/ok.bin"), payload(OK_SIZE)).unwrap();
        std::fs::write(root.join("ref/slow.bin"), payload(SLOW_SIZE)).unwrap();
        std::fs::write(root.join("ref/cut.bin"), payload(SLOW_SIZE)).unwrap();
        std::fs::write(root.join("ref/plain.txt"), payload(SLOW_SIZE)).unwrap();
        std::fs::write(root.join("ref/chunked.bin"), payload(SLOW_SIZE)).unwrap();

        let port = start_server();
        let base = format!("http://127.0.0.1:{port}");
        println!("自检服务器: {base}   下载目录: {}", dl.display());

        // 装一个最小的 app delegate：让 Shell::build 里的 litePoll: 定时器真正创建并运行
        let stub: Retained<StubDelegate> =
            msg_send![super(StubDelegate::alloc(mtm).set_ivars(())), init];
        let proto = ProtocolObject::from_retained(stub.clone());
        objc2_app_kit::NSApp(mtm).setDelegate(Some(&proto));

        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }

        let mut all_ok = true;

        // ---- 1. 单文件完成 ----
        sh.new_tab(&format!("{base}/ok.bin"));
        let done = wait_until(&sh, 10.0, || {
            find("ok.bin").is_some_and(|r| r.state == State::Done)
        });
        all_ok &= expect(done, "单文件下载完成");
        all_ok &= expect(
            same_file(&dl.join("ok.bin"), &root.join("ref/ok.bin")),
            "单文件内容与服务器一致",
        );

        // ---- 2. 并发两个 ----
        sh.new_tab(&format!("{base}/ok.bin?b"));
        sh.new_tab(&format!("{base}/ok.bin?c"));
        let both = wait_until(&sh, 10.0, || {
            let rows = downloads::snapshot();
            rows.iter().filter(|r| r.state == State::Done).count() >= 3
        });
        all_ok &= expect(both, "并发下载两个都完成");
        if !both {
            println!("  当前记录：");
            for r in downloads::snapshot() {
                println!("    {} | {:?} | {}", r.filename, r.state, r.line2);
            }
        }
        all_ok &= expect(
            dl.join("ok(1).bin").exists() && dl.join("ok(2).bin").exists(),
            "同名的第二个自动编号为 ok(1)/ok(2)",
        );

        // ---- 3. 取消后继续 ----
        sh.new_tab(&format!("{base}/slow.bin"));
        let started = wait_until(&sh, 10.0, || {
            find("slow.bin").is_some_and(|r| r.state == State::Active && r.fraction.unwrap_or(0.0) > 0.1)
        });
        all_ok &= expect(started, "慢速下载已开始并有进度");
        if let Some(row) = find("slow.bin") {
            downloads::cancel_item(row.id);
            let halted = wait_until(&sh, 5.0, || {
                find("slow.bin").is_some_and(|r| {
                    matches!(r.state, State::Halted { resumable: true, .. })
                })
            });
            all_ok &= expect(halted, "取消后状态为「已中断/已取消」且可继续");
            if let Some(row) = find("slow.bin") {
                let actions = row.actions;
                all_ok &= expect(
                    actions.contains(&lite_core::download::Action::Resume),
                    "可续传项出现「继续」按钮",
                );
                downloads::resume_item(row.id);
            }
            let resumed = wait_until(&sh, 15.0, || {
                find("slow.bin").is_some_and(|r| r.state == State::Done)
            });
            all_ok &= expect(resumed, "继续后下载完成");
            all_ok &= expect(
                same_file(&dl.join("slow.bin"), &root.join("ref/slow.bin")),
                "续传后的文件与服务器一致",
            );
        }

        // ---- 4. 中断后继续 ----
        sh.new_tab(&format!("{base}/cut.bin"));
        let cut_halted = wait_until(&sh, 15.0, || {
            find("cut.bin").is_some_and(|r| {
                matches!(r.state, State::Halted { resumable: true, .. })
            })
        });
        all_ok &= expect(cut_halted, "服务器中途断开 → 可继续");
        if let Some(row) = find("cut.bin") {
            downloads::resume_item(row.id);
            let ok = wait_until(&sh, 15.0, || {
                find("cut.bin").is_some_and(|r| r.state == State::Done)
            });
            all_ok &= expect(ok, "服务器断开后续传完成");
            all_ok &= expect(
                same_file(&dl.join("cut.bin"), &root.join("ref/cut.bin")),
                "续传后的文件与服务器一致",
            );
        }

        // ---- 5. 没有续传数据 ----
        sh.new_tab(&format!("{base}/noranging.bin"));
        let dead = wait_until(&sh, 15.0, || {
            find("noranging.bin").is_some_and(|r| {
                matches!(r.state, State::Halted { resumable: false, .. })
            })
        });
        all_ok &= expect(dead, "服务器不给续传数据 → 状态为不可继续");
        if let Some(row) = find("noranging.bin") {
            all_ok &= expect(
                !row.actions.contains(&lite_core::download::Action::Resume),
                "不可继续的项没有「继续」按钮",
            );
            downloads::cancel_item(row.id);
            let removed = wait_until(&sh, 3.0, || find("noranging.bin").is_none());
            all_ok &= expect(removed, "点取消后记录被移除");
            all_ok &= expect(
                !dl.join("noranging.bin").exists(),
                "点取消后半截文件被删除",
            );
        }

        // ---- 6. <a download> 链接 ----
        sh.new_tab(&format!("{base}/page.html"));
        let loaded = wait_until(&sh, 5.0, || {
            sh.current_tab().is_some_and(|t| !t.webview().unwrap().isLoading())
        });
        all_ok &= expect(loaded, "含 <a download> 的页面加载完成");
        if let Some(tab) = sh.current_tab() {
            tab.webview().unwrap().evaluateJavaScript_completionHandler(
                &NSString::from_str("document.getElementById('a').click()"),
                None,
            );
        }
        let linked = wait_until(&sh, 15.0, || {
            find("linked.bin").is_some_and(|r| r.state == State::Done)
        });
        all_ok &= expect(linked, "<a download> 链接完成下载（文件名用 download 属性）");
        all_ok &= expect(
            same_file(&dl.join("linked.bin"), &root.join("ref/plain.txt")),
            "<a download> 下载的内容与服务器一致",
        );

        // ---- 7b. 保存面板模式（延迟交出目标路径）后仍能正确标记完成 ----
        with_shell_prefs(&sh, |p| p.ask_download_path = true);
        downloads::set_test_panel_mode(true);
        let done_before = downloads::snapshot()
            .iter()
            .filter(|r| r.state == State::Done)
            .count();
        sh.new_tab(&format!("{base}/ok.bin?panel"));
        let rows_before = downloads::snapshot().len();
        let started_now = wait_until(&sh, 5.0, || {
            let rows = downloads::snapshot();
            rows.len() > rows_before && rows.iter().any(|r| r.filename.starts_with("ok"))
        });
        all_ok &= expect(started_now, "询问位置模式下下载立即开始（不等面板）");
        pump(3.0);   // 模拟用户在保存面板前停留 3 秒
        let chosen = downloads::test_choose_pending();
        all_ok &= expect(chosen.is_some(), "模拟在保存面板里选定路径");
        let finished = wait_until_no_manual_poll(10.0, || {
            downloads::snapshot()
                .iter()
                .filter(|r| r.state == State::Done)
                .count()
                > done_before
        });
        all_ok &= expect(finished, "选择位置后下载完成（只靠定时器）");
        if let Some(path) = &chosen {
            all_ok &= expect(
                same_file(path, &root.join("ref/ok.bin")),
                "文件落到了所选位置且内容正确",
            );
        }
        downloads::set_test_panel_mode(false);
        with_shell_prefs(&sh, |p| p.ask_download_path = false);

        // ---- 7c. 无总大小（chunked）响应 + 保存面板停留 5 秒 ----
        with_shell_prefs(&sh, |p| p.ask_download_path = true);
        downloads::set_test_panel_mode(true);
        let done_before = downloads::snapshot()
            .iter()
            .filter(|r| r.state == State::Done)
            .count();
        sh.new_tab(&format!("{base}/chunked.bin?panel3"));
        let started_now = wait_until(&sh, 5.0, || {
            downloads::snapshot()
                .iter()
                .any(|r| r.state == State::Active && r.filename.starts_with("chunked"))
        });
        all_ok &= expect(started_now, "chunked 响应也立即开始下载");
        pump(3.0);
        let chosen = downloads::test_choose_pending();
        all_ok &= expect(chosen.is_some(), "chunked：模拟选定路径");
        let finished = wait_until_no_manual_poll(20.0, || {
            downloads::snapshot()
                .iter()
                .filter(|r| r.state == State::Done)
                .count()
                > done_before
        });
        all_ok &= expect(finished, "chunked 下载完成");
        if let Some(path) = &chosen {
            all_ok &= expect(
                same_file(path, &root.join("ref/chunked.bin")),
                "chunked 文件落到了所选位置且内容正确",
            );
        }
        downloads::set_test_panel_mode(false);
        with_shell_prefs(&sh, |p| p.ask_download_path = false);

        // ---- 8. 真实定时器路径：不手动 poll，进度与完成也要更新 ----
        sh.new_tab(&format!("{base}/slow.bin?timer"));
        let saw_progress = wait_until_no_manual_poll(10.0, || {
            find("slow(1).bin").is_some_and(|r| r.fraction.unwrap_or(0.0) > 0.01)
        });
        all_ok &= expect(saw_progress, "只靠 0.3 秒定时器也能看到进度");
        let finished = wait_until_no_manual_poll(15.0, || {
            find("slow(1).bin").is_some_and(|r| r.state == State::Done)
        });
        all_ok &= expect(finished, "只靠定时器也能标记完成");

        // ---- 7. 下载目录不可写 ----
        with_shell_prefs(&sh, |p| p.download_dir = "/dev/null/nope".into());
        sh.new_tab(&format!("{base}/ok.bin?x"));
        let failed = wait_until(&sh, 5.0, || {
            downloads::snapshot().iter().any(|r| {
                matches!(r.state, State::Halted { resumable: false, .. })
                    && r.filename.contains("ok")
            }) && downloads::snapshot().iter().any(|r| r.line2.contains("无法写入下载目录"))
        });
        all_ok &= expect(failed, "下载目录不可写 → 记录显示原因");
        if !failed {
            println!("  当前记录：");
            for r in downloads::snapshot() {
                println!("    {} | {:?} | {}", r.filename, r.state, r.line2);
            }
            println!("  当前下载目录（prefs）：{}", sh.prefs.borrow().download_dir);
        }
        with_shell_prefs(&sh, |p| p.download_dir = dl.to_string_lossy().to_string());

        // ---- 9. 下载抽屉挂在公共容器上：列表按可视宽度排版 ----
        // 常驻滚动条会从右侧占掉一条，列表不能按滚动视图的外框排，否则卡片右缘被盖住
        sh.show_drawer(drawer::Drawer::Downloads);
        match drawer::debug_find_scroll(&sh.download_drawer) {
            Some(scroll) => {
                let doc_h = scroll
                    .documentView()
                    .map(|d| d.bounds().size.height)
                    .unwrap_or(0.0);
                let clip_h = drawer::visible_size(&scroll).height;
                all_ok &= expect(doc_h > clip_h, "下载记录够多，列表比可视区高（滚动条会显示）");
                for legacy in [false, true] {
                    drawer::debug_set_scroller_style(&scroll, legacy);
                    sh.set_drawer_width_live(drawer::Drawer::Downloads, 520.0);
                    let (sw, cw, dw) = widths(&scroll);
                    let style = if legacy { "常驻" } else { "overlay" };
                    if legacy {
                        all_ok &= expect(sw - cw >= 10.0, "常驻滚动条确实占掉右侧空间");
                    }
                    all_ok &= expect(
                        (dw - cw).abs() < 0.5,
                        &format!("{style}滚动条下列表宽度 = 可视宽度（滚动视图 {sw} / 可视 {cw} / 列表 {dw}）"),
                    );
                }
                drawer::debug_set_scroller_style(&scroll, false);
                sh.set_drawer_width_live(drawer::Drawer::Downloads, 440.0);
            }
            None => all_ok &= expect(false, "下载抽屉里应有滚动视图"),
        }

        println!();
        if all_ok {
            println!("✅ 下载自检全部通过");
            std::process::exit(0);
        } else {
            println!("❌ 下载自检有失败项（日志见上）");
            std::process::exit(1);
        }
    });
}

fn with_shell_prefs(sh: &Rc<Shell>, f: impl FnOnce(&mut lite_core::prefs::Prefs)) {
    f(&mut sh.prefs.borrow_mut());
}
