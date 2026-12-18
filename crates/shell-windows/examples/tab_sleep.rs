//! 后台标签休眠自检（窗口不上屏；只连本机回环上本次运行自己起的服务器）：
//!
//!   cargo run -p shell-windows --example background_sleep_selftest
//!
//! 场景（和 macOS 版的 tab_sleep_selftest 用例一一对应，另加几项 Windows 上能直接看到的）：
//! 两个标签开在不同站点上，把后台那个的「最后一次被看到」拨到 31 分钟前，让轮询跑：
//! 1. 后台标签被休眠：页面引擎关掉、休眠标记置上，标题和地址留着；
//! 2. 当前标签再老也不休眠；
//! 3. 切回休眠的标签自动恢复：页面引擎重建、原地址重新加载，给一句提示；
//! 4. 设成「永不休眠」后，同样老的后台标签不再休眠；改回 30 分钟又生效；
//! 5. 正在出声的标签不休眠；
//! 6. 设置里选 5 分钟：4 分钟没看还不休眠，6 分钟才休眠；
//! 7. 设置里选 24 小时：23 小时不休眠，25 小时才休眠；
//! 8. 设置里选「永不休眠」：48 小时也不休眠，而且能落盘；
//! 9. 多窗口：两个窗口的后台标签都按时休眠（每个窗口各记各的检查时刻）。

mod support;

use shell_windows::drawer::Drawer;
use shell_windows::settings_panel::{self, Ctl};
use shell_windows::shell;
use shell_windows::stats::{self, Kind};
use shell_windows::window::{self, testing as ui};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use support::check;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;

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

/// 某个窗口里每个标签的（是不是当前标签、已休眠、页面引擎在不在）
fn window_tabs(hwnd: HWND) -> Vec<(bool, bool, bool)> {
    shell::all_shells()
        .into_iter()
        .find(|sh| sh.hwnd == hwnd)
        .map(|sh| {
            let current = sh.current.get();
            sh.tabs
                .borrow()
                .iter()
                .enumerate()
                .map(|(i, tab)| (i == current, tab.suspended.get(), tab.webview.borrow().is_some()))
                .collect()
        })
        .unwrap_or_default()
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
    check(
        shell::testing::prefs().tab_sleep_minutes == lite_core::tab_sleep::DEFAULT_MINUTES,
        "默认 30 分钟「后台标签休眠」",
    );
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
    let pages_before = before.iter().filter(|proc| proc.kind == Kind::Renderer).count();
    shell::testing::age_tab(0, 31 * 60);
    let slept = support::wait(8_000, "后台老标签被休眠", || shell::testing::tab_state(0).is_some_and(|s| s.0));
    check(slept && shell::testing::tab_state(0).is_some_and(|s| !s.1 && !s.2), "休眠后页面引擎已释放，标签不再转圈");
    check(
        shell::testing::tab_state(0).is_some_and(|s| s.3 == a && s.4 == "Sleep A"),
        "休眠后标题和地址留着（切回时按原地址重新加载）",
    );
    // 休眠是真的把内存放掉：这个标签的页面进程退出了，页面进程比休眠前少一个
    let freed = support::wait(5_000, "休眠后页面进程退出、页面内存降下来", || {
        let pages: Vec<stats::Proc> = stats::processes().into_iter().filter(|proc| proc.kind == Kind::Renderer).collect();
        pages.len() < pages_before && pages.iter().all(|proc| proc.bytes > 0)
    });
    check(freed, "休眠真的释放了页面进程（不是只打了个标记）");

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

    // ---- 4. 永不休眠 ----
    shell::testing::set_pref(|p| p.tab_sleep_minutes = lite_core::tab_sleep::NEVER);
    shell::testing::switch_tab(1);
    shell::testing::age_tab(0, 31 * 60);
    support::run_for(6_000);
    check(shell::testing::tab_state(0).is_some_and(|s| !s.0), "设成「永不休眠」后，老的后台标签不再休眠");
    shell::testing::set_pref(|p| p.tab_sleep_minutes = lite_core::tab_sleep::DEFAULT_MINUTES);
    support::wait(8_000, "改回 30 分钟后又休眠了", || shell::testing::tab_state(0).is_some_and(|s| s.0));

    // ---- 5. 正在出声的标签不休眠 ----
    // 自检不能真的发出声音：把页面引擎静音。静音不改「正在播放音频」的判断
    shell::testing::mute_all(true);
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

    // ---- 6. 休眠时长可设：设置抽屉里选 5 分钟，4 分钟不休眠、过了 5 分钟就休眠 ----
    // 先让两个标签都回到普通页面（标签 1 原来在出声）
    shell::testing::switch_tab(1);
    shell::open_url(&b, false);
    support::wait(15_000, "标签 1 回到普通页面", || loaded(&b, "Sleep B"));
    shell::testing::switch_tab(0);
    shell::toggle_drawer(Drawer::Settings);
    settings_panel::testing::select(Ctl::TabSleep, 0);
    check(settings_panel::testing::form().tab_sleep_minutes == lite_core::tab_sleep::MIN_MINUTES, "设置抽屉里选「5 分钟」");
    settings_panel::testing::save();
    check(
        shell::testing::prefs().tab_sleep_minutes == lite_core::tab_sleep::MIN_MINUTES
            && lite_core::prefs::Prefs::load().tab_sleep_minutes == lite_core::tab_sleep::MIN_MINUTES,
        "保存后 5 分钟写进了设置并落盘",
    );
    shell::testing::age_tab(1, 4 * 60);
    support::run_for(6_000);
    check(
        shell::testing::tab_state(1).is_some_and(|s| !s.0 && s.1),
        "5 分钟档：4 分钟没看的后台标签还不休眠",
    );
    shell::testing::age_tab(1, 6 * 60);
    let slept = support::wait(8_000, "5 分钟档：6 分钟没看的后台标签被休眠", || shell::testing::tab_state(1).is_some_and(|s| s.0));
    check(slept, "5 分钟档生效：过了设定时间就休眠");

    // ---- 7. 设成 24 小时：23 小时不休眠，25 小时才休眠 ----
    shell::testing::switch_tab(1);
    support::wait(15_000, "标签 1 从休眠中恢复", || loaded(&b, "Sleep B"));
    shell::toggle_drawer(Drawer::Settings);
    settings_panel::testing::select(Ctl::TabSleep, lite_core::tab_sleep::choice_index(lite_core::tab_sleep::MAX_MINUTES));
    settings_panel::testing::save();
    check(shell::testing::prefs().tab_sleep_minutes == 1440, "设置抽屉里选「24 小时」");
    shell::testing::age_tab(0, 23 * 3600);
    support::run_for(6_000);
    check(
        shell::testing::tab_state(0).is_some_and(|s| !s.0 && s.1),
        "24 小时档：23 小时没看的后台标签还不休眠",
    );
    shell::testing::age_tab(0, 25 * 3600);
    let slept = support::wait(8_000, "24 小时档：25 小时没看的后台标签被休眠", || shell::testing::tab_state(0).is_some_and(|s| s.0));
    check(slept, "24 小时档生效：过了设定时间才休眠");

    // ---- 8. 设置抽屉里选「永不休眠」：再老也不休眠，而且能落盘 ----
    shell::testing::switch_tab(0);
    support::wait(15_000, "标签 0 从休眠中恢复", || loaded(&a, "Sleep A"));
    shell::toggle_drawer(Drawer::Settings);
    settings_panel::testing::select(
        Ctl::TabSleep,
        lite_core::tab_sleep::choice_index(lite_core::tab_sleep::NEVER),
    );
    settings_panel::testing::save();
    check(
        shell::testing::prefs().tab_sleep_minutes == lite_core::tab_sleep::NEVER
            && lite_core::prefs::Prefs::load().tab_sleep_minutes == lite_core::tab_sleep::NEVER,
        "设置抽屉里选「永不休眠」：写进设置并落盘",
    );
    shell::testing::age_tab(1, 48 * 3600);
    support::run_for(6_000);
    check(
        shell::testing::tab_state(1).is_some_and(|s| !s.0 && s.1),
        "永不休眠：后台标签 48 小时没看也不休眠",
    );

    // ---- 9. 多窗口：每个窗口的休眠检查各查各的，不会互相挡掉 ----
    // 休眠检查每 5 秒才做一次；这个「上次检查的时刻」要是几个窗口共用一份，后到的窗口永远差一点、
    // 永远轮不到（另一个窗口的定时器总先到）。这里两个窗口各有一个老的后台标签，都得休眠
    shell::testing::set_pref(|p| p.tab_sleep_minutes = lite_core::tab_sleep::DEFAULT_MINUTES);
    let first = ui::main_window();
    window::set_context(first);
    shell::testing::age_tab(1, 31 * 60);
    check(ui::hidden_window(Some(b.clone())), "再开一个窗口，打开 B");
    support::wait(20_000, "第二个窗口建好", || shell::testing::window_count() == 2);
    let second = shell::all_shells().into_iter().find(|sh| sh.hwnd != first).map(|sh| sh.hwnd).expect("第二个窗口");
    support::wait(20_000, "第二个窗口的 B 加载完", || window_tabs(second).first().is_some_and(|t| t.2));
    window::set_context(second);
    shell::open_url(&a, true);
    support::wait(20_000, "第二个窗口的 A 加载完", || {
        let tabs = window_tabs(second);
        tabs.len() == 2 && tabs[1].2
    });
    // 第二个窗口：标签 0（B）在后台；第一个窗口：标签 1 在后台。
    // 刚才等消息循环的时候当前窗口换过（两个窗口的定时器都在跑）：拨旧之前先切回第二个窗口，不然拨的可能不是它的标签
    window::set_context(second);
    shell::testing::age_tab(0, 31 * 60);
    let both = support::wait(12_000, "两个窗口的后台标签各自休眠", || {
        window_tabs(first).get(1).is_some_and(|t| t.1) && window_tabs(second).first().is_some_and(|t| t.1)
    });
    check(
        both,
        format!(
            "多窗口：两个窗口的后台标签都休眠了（第一个窗口 {:?}，第二个窗口 {:?}）",
            window_tabs(first),
            window_tabs(second)
        ),
    );
    // 收尾：关掉第二个窗口
    window::set_context(second);
    check(window::post_message(WM_CLOSE, 0, 0), "关掉第二个窗口");
    support::wait(10_000, "第二个窗口关掉", || shell::testing::window_count() == 1);
    window::set_context(first);
    support::finish();
}
