//! 后台标签休眠自检（窗口不上屏；只连本机回环上本次运行自己起的服务器）：
//!
//!   cargo run -p shell-windows --example background_sleep_selftest
//!
//! 场景（和 macOS 版的 tab_sleep_selftest 用例一一对应，另加几项 Windows 上能直接看到的）：
//! 两个标签开在不同站点上，把后台那个的「最后一次被看到」拨到 31 分钟前，让轮询跑：
//! 1. 后台标签被休眠：页面引擎关掉、休眠标记置上，标题和地址留着；
//! 2. 当前标签再老也不休眠；
//! 3. 切回休眠的标签自动恢复：页面引擎重建、原地址重新加载，给一句提示；
//! 4. 关掉「后台标签休眠」后，同样老的后台标签不再休眠；重新打开又生效；
//! 5. 正在出声的标签不休眠。

mod support;

use shell_windows::shell;
use shell_windows::stats::{self, Kind};
use shell_windows::window::testing as ui;
use std::io::{Read, Write};use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use support::check;

struct Site {
    port: u16,
    /// 每个请求的路径
    seen: Arc<Mutex<Vec<String>>>,
}

impl Site {
    fn count(&self, path: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|p| p.as_str() == path).count()
    }
}

/// 只监听 127.0.0.1：localhost 和 127.0.0.1 两个名字访问它，对页面引擎是两个站点
fn serve() -> Site {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
    let port = listener.local_addr().expect("端口").port();
    let seen = Arc::new(Mutex::new(Vec::new()));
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

/// 半秒钟 440 赫兹的正弦波：给「正在出声的标签不休眠」用
fn beep() -> Vec<u8> {
    let rate = 22050u32;
    let samples = rate / 2;
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // 单声道
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // 块对齐
    out.extend_from_slice(&16u16.to_le_bytes()); // 每个采样 16 位
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(samples * 2).to_le_bytes());
    for i in 0..samples {
        let angle = std::f32::consts::TAU * 440.0 * (i as f32 / rate as f32);
        out.extend_from_slice(&((angle.sin() * 8000.0) as i16).to_le_bytes());
    }
    out
}

fn answer(mut stream: TcpStream, log: &Mutex<Vec<String>>) -> std::io::Result<()> {
    let (mut head, mut chunk) = (Vec::new(), [0u8; 2048]);
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                head.extend_from_slice(&chunk[..n]);
                if head.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let request = String::from_utf8_lossy(&head);
    let path = request.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/").to_string();
    log.lock().unwrap().push(path.clone());
    let (ctype, body) = match path.as_str() {
        "/a" => ("text/html; charset=utf-8", "<!doctype html><html><head><title>Sleep A</title></head><body>a</body></html>".as_bytes().to_vec()),
        "/b" => ("text/html; charset=utf-8", "<!doctype html><html><head><title>Sleep B</title></head><body>b</body></html>".as_bytes().to_vec()),
        // 自己出声：WebAudio 的振荡器（不受自动播放策略限制的那个先试），再加一个循环播放的音频
        "/sound" => (
            "text/html; charset=utf-8",
            "<!doctype html><html><head><title>Sound</title></head><body><audio autoplay loop src=\"/beep.wav\"></audio>\
             <script>const ctx = new AudioContext(); const o = ctx.createOscillator(); o.connect(ctx.destination); o.start();</script></body></html>".as_bytes().to_vec(),
        ),
        "/beep.wav" => ("audio/wav", beep()),
        _ => ("text/plain", Vec::new()),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

/// 当前标签：地址对、标题对、加载完
fn loaded(url: &str, title: &str) -> bool {
    shell::testing::current().is_some_and(|c| c.url == url && c.title == title && !c.loading)
}

/// 页面引擎的进程概览：各类几个、页面进程一共占多少
fn describe(procs: &[stats::Proc]) -> String {
    let pages: Vec<&stats::Proc> = procs.iter().filter(|proc| proc.kind == Kind::Renderer).collect();
    let total: u64 = pages.iter().map(|proc| proc.bytes).sum();
    format!(
        "{} 个进程（主进程 {}、页面 {}、GPU {}、辅助 {}）；页面进程合计 {:.1} MB",
        procs.len(),
        procs.iter().filter(|proc| proc.kind == Kind::Browser).count(),
        pages.len(),
        procs.iter().filter(|proc| proc.kind == Kind::Gpu).count(),
        procs.iter().filter(|proc| matches!(proc.kind, Kind::Utility | Kind::SandboxHelper)).count(),
        total as f64 / 1048576.0
    )
}

fn main() {
    support::init();
    // 最后一条用例要页面自己出声：隐藏窗口里没法点播放，放开自动播放的限制
    shell_windows::webview::testing::autoplay(true);
    let site = serve();
    let (a, b) = (format!("http://localhost:{}/a", site.port), format!("http://127.0.0.1:{}/b", site.port));
    check(shell::testing::prefs().tab_sleep_enabled, "默认开着「后台标签休眠」");
    check(ui::hidden_window(Some(a.clone())), "建窗口，第一个标签开在 localhost 上");
    support::wait(15_000, "页面 A 加载完", || loaded(&a, "Sleep A"));
    shell::open_url(&b, true);
    support::wait(15_000, "第二个标签开在 127.0.0.1 上、加载完", || loaded(&b, "Sleep B"));
    check(shell::testing::tab_count() == 2 && shell::testing::current_index() == 1, "标签 1 是当前标签，标签 0 在后台");
    let before = stats::processes();
    eprintln!("  休眠之前：{}", describe(&before));
    check(
        before.iter().any(|proc| proc.kind == Kind::Browser)
            && before.iter().any(|proc| proc.kind == Kind::Renderer)
            && before.iter().filter(|proc| proc.kind == Kind::Renderer).all(|proc| proc.bytes > 0),
        "问得到页面引擎的进程和它们各自的内存占用",
    );
    check(stats::memory_pressure_level() == 1, "这台机器此刻内存压力正常（下面的用例按 30 分钟那一档走）");

    // ---- 1. 后台老标签被休眠 ----
    shell::testing::age_tab(0, 31 * 60);
    let slept = support::wait(8_000, "后台老标签被休眠", || shell::testing::tab_state(0).is_some_and(|s| s.0));
    check(slept && shell::testing::tab_state(0).is_some_and(|s| !s.1 && !s.2), "休眠后页面引擎已释放，标签不再转圈");
    check(
        shell::testing::tab_state(0).is_some_and(|s| s.3 == a && s.4 == "Sleep A"),
        "休眠后标题和地址留着（切回时按原地址重新加载）",
    );

    // ---- 2. 当前标签再老也不休眠 ----
    shell::testing::age_tab(1, 31 * 60);
    support::run_for(6_000);
    check(
        shell::testing::tab_state(1) == Some((false, true, false, b.clone(), "Sleep B".into())),
        "当前标签再老也不休眠",
    );
    shell::testing::age_tab(1, 0);

    // ---- 3. 切回休眠的标签：自动恢复、重新加载 ----
    let loads_before = site.count("/a");
    shell::testing::switch_tab(0);
    let restored = support::wait(15_000, "切回后页面引擎重建、页面重新加载", || loaded(&a, "Sleep A"));
    check(
        restored && shell::testing::tab_state(0) == Some((false, true, false, a.clone(), "Sleep A".into())),
        "切回后：休眠标记去了，页面引擎回来了",
    );
    check(site.count("/a") > loads_before, "切回后按原地址重新加载了");
    check(shell::status().is_some_and(|s| s.contains("休眠中恢复")), "给了一句「标签已从休眠中恢复」的提示");
    eprintln!("  恢复之后：{}", describe(&stats::processes()));

    // ---- 4. 开关 ----
    shell::testing::set_pref(|p| p.tab_sleep_enabled = false);
    shell::testing::switch_tab(1);
    shell::testing::age_tab(0, 31 * 60);
    support::run_for(6_000);
    check(shell::testing::tab_state(0).is_some_and(|s| !s.0), "关掉开关后，老的后台标签不再休眠");
    shell::testing::set_pref(|p| p.tab_sleep_enabled = true);
    support::wait(8_000, "重新打开开关后又休眠了", || shell::testing::tab_state(0).is_some_and(|s| s.0));

    // ---- 5. 正在出声的标签不休眠 ----
    shell::testing::switch_tab(0);
    support::wait(15_000, "标签 0 醒过来", || loaded(&a, "Sleep A"));
    let sound = format!("http://127.0.0.1:{}/sound", site.port);
    shell::testing::switch_tab(1);
    shell::open_url(&sound, false);
    support::wait(15_000, "出声的页面加载完", || loaded(&sound, "Sound"));
    let audible = support::wait(5_000, "页面在出声（页面引擎报得出来）", || shell::testing::playing_audio(1));
    shell::testing::switch_tab(0);
    shell::testing::age_tab(1, 31 * 60);
    support::run_for(6_000);
    check(
        shell::testing::tab_state(1).is_some_and(|s| !s.0 && s.1),
        &format!("正在出声的后台标签不休眠，页面引擎还在（页面引擎{}报出声）", if audible { "能" } else { "不能" }),
    );
    eprintln!("  最后：{}", describe(&stats::processes()));
    support::finish();
}
