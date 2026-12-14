//! 站点图标库自检（不上屏、不联网）：
//!   cargo run -p shell-macos --example site_icons_selftest
//!
//! 下载改由一个按 URL 应答的函数接管，确定地覆盖：
//! 1. 取图顺序（/favicon.ico → 读页面里声明的图标）、失败后本次会话不再试；
//! 2. 同一站点的多个条目只取一次；
//! 3. 落盘加密、重开库后直接读到且不再取图；
//! 4. 清空历史 / 关闭历史记录后的清理规则。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/cookies.rs"]
mod cookies;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/history_panel.rs"]
mod history_panel;
#[path = "../src/hover.rs"]
mod hover;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/site_list_editor.rs"]
mod site_list_editor;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::MainThreadMarker;
use objc2_app_kit::NSApplicationActivationPolicy;
use shell::Shell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// 1×1 RGBA PNG
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xfa, 0xcf, 0xf0, 0x1f,
    0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

/// 站点 B 的 /favicon.ico 取不到，页面上声明了图标
const B_PAGE: &[u8] =
    b"<!doctype html><html><head><link rel=\"icon\" href=\"/icon.png\"></head><body>b</body></html>";

fn pump(seconds: f64) {
    unsafe {
        let rl: objc2::rc::Retained<objc2::runtime::AnyObject> =
            objc2::msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = objc2_foundation::NSString::from_str("kCFRunLoopDefaultMode");
        let until: objc2::rc::Retained<objc2::runtime::AnyObject> =
            objc2::msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = objc2::msg_send![&*rl, runMode: &*mode, beforeDate: &*until];
    }
}

fn wait_until(sh: &Rc<Shell>, timeout: f64, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed().as_secs_f64() < timeout {
        sh.poll_current();
        if f() {
            return true;
        }
        pump(0.02);
    }
    f()
}

/// 离线应答：None 表示这次请求失败
fn serve(url: &str) -> Option<Vec<u8>> {
    match url {
        "http://a.test/favicon.ico"
        | "http://w.test/favicon.ico"
        | "http://d.test/favicon.ico"
        | "http://e.test/favicon.ico"
        | "http://k.test/favicon.ico"
        | "http://race-a.test/tab.png"
        | "http://race-b.test/favicon.ico"
        | "http://race-c.test/tab.png"
        | "http://race-d.test/favicon.ico"
        | "http://private.test/icon.png" => Some(PNG.to_vec()),
        "http://b.test/favicon.ico" => None,
        "http://b.test/p" => Some(B_PAGE.to_vec()),
        "http://b.test/icon.png" => Some(PNG.to_vec()),
        _ => None,
    }
}

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let root = std::env::temp_dir().join(format!("lite-site-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut prefs = lite_core::prefs::Prefs::default();
            prefs.cache_backend = "memory".into();
            prefs.adblock_enabled = false;
            prefs.history_enabled = true;
            prefs.persist_cookies = false;
            prefs.save();
        }

        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logged = requests.clone();
        favicon::debug_set_offline_fetch(Some(Box::new(move |url| {
            logged.lock().unwrap().push(url.to_string());
            serve(url)
        })));

        let sh = Shell::build("about:blank");
        let mut ok = true;
        let count = |url: &str| {
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|u| u.as_str() == url)
                .count()
        };

        // 收藏夹：A 两条、K 一条；历史：A、B、C、W 各有记录
        sh.bookmarks.add("http://a.test/one", "A 一");
        sh.bookmarks.add("http://a.test/two", "A 二");
        sh.bookmarks.add("http://k.test/x", "K");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        {
            let history = sh.history.borrow();
            let history = history.as_ref().unwrap();
            for (i, url) in [
                "http://a.test/h1",
                "http://a.test/h2",
                "http://b.test/p",
                "http://b.test/q",
                "http://c.test/h1",
                "http://c.test/h2",
                "http://w.test/h",
            ]
            .iter()
            .enumerate()
            {
                history.add(url, &format!("t{i}"), now - i as i64);
            }
        }

        // ---- 1. 界面绘制时对条目调用 site_icon：同一站点只取一次，按顺序退到页面声明的图标 ----
        for url in [
            "http://a.test/h1",
            "http://a.test/one",
            "http://a.test/two",
            "http://a.test/h2",
            "http://b.test/p",
            "http://b.test/q",
            "http://c.test/h1",
            "http://c.test/h2",
            "http://w.test/h",
            "http://k.test/x",
        ] {
            favicon::site_icon(url);
        }
        ok &= expect(
            wait_until(&sh, 5.0, || {
                matches!(
                    (
                        favicon::debug_site_state("http://a.test/x"),
                        favicon::debug_site_state("http://b.test/x"),
                        favicon::debug_site_state("http://c.test/x"),
                        favicon::debug_site_state("http://w.test/x")
                    ),
                    (Some("ready"), Some("ready"), Some("failed"), Some("ready"))
                )
            }),
            "A、B、W 取到图标，C 失败",
        );
        ok &= expect(
            count("http://a.test/favicon.ico") == 1,
            "站点 A 的 4 个条目只取了一次",
        );
        ok &= expect(count("http://a.test/h1") == 0, "取到根图标后不再读页面");
        ok &= expect(
            count("http://b.test/favicon.ico") == 1
                && count("http://b.test/p") == 1
                && count("http://b.test/icon.png") == 1,
            "B：根图标不是图片 → 读页面 → 取页面声明的图标，各一次",
        );
        ok &= expect(
            count("http://c.test/favicon.ico") == 1 && count("http://c.test/h1") == 1,
            "C：根图标与页面各试一次后放弃",
        );
        ok &= expect(
            favicon::site_icon("http://c.test/h2").is_none(),
            "没有图标时返回 None（界面画地球）",
        );

        // ---- 2. 落盘：只有密文 ----
        let db = root.join("Library/Application Support/X1Browser/icons.db");
        ok &= expect(db.exists(), "图标已写入 icons.db");
        let mut raw = Vec::new();
        for suffix in ["", "-wal"] {
            let mut p = db.clone().into_os_string().into_string().unwrap();
            p.push_str(suffix);
            if let Ok(bytes) = std::fs::read(&p) {
                raw.extend(bytes);
            }
        }
        ok &= expect(
            !raw.windows(6).any(|w| w == b"a.test") && !raw.windows(8).any(|w| w == &PNG[..8]),
            "库文件里没有站点明文，也没有明文 PNG",
        );
        ok &= expect(
            favicon::debug_stored_sites()
                .iter()
                .all(|s| s != "http://c.test"),
            "失败的站点不落盘",
        );

        // ---- 3. 重开（清掉内存）后直接从库里读到，不再取图 ----
        let before = requests.lock().unwrap().len();
        favicon::debug_forget_memory();
        ok &= expect(
            favicon::site_icon("http://a.test/h9").is_some(),
            "重开后 A 的图标直接可用",
        );
        ok &= expect(
            favicon::site_icon("http://b.test/other").is_some(),
            "重开后 B 的图标直接可用",
        );
        pump(0.2);
        sh.poll_current();
        ok &= expect(
            requests.lock().unwrap().len() == before,
            "从库里读到图标时不发任何请求",
        );
        ok &= expect(
            favicon::site_icon("http://c.test/h3").is_none()
                && favicon::debug_site_state("http://c.test/x") == Some("loading"),
            "失败不落盘：重开后 C 重新排队去取",
        );
        wait_until(&sh, 5.0, || {
            favicon::debug_site_state("http://c.test/x") == Some("failed")
        });

        // ---- 4. 清空历史（白名单保留 W）：既不在收藏夹也不在白名单的站点被清掉 ----
        sh.prefs.borrow_mut().clear_whitelist = "w.test".into();
        sh.clear_history();
        let mut stored = favicon::debug_stored_sites();
        stored.sort();
        ok &= expect(
            stored == ["http://a.test", "http://k.test", "http://w.test"],
            "清空历史后：收藏的 A、K 与白名单的 W 保留，B 清掉",
        );
        ok &= expect(
            favicon::debug_site_state("http://b.test/x").is_none(),
            "内存里 B 也清掉了",
        );

        // ---- 5. 关闭历史记录：磁盘与内存只保留收藏夹里的站点 ----
        sh.prefs.borrow_mut().history_enabled = false;
        sh.set_history_enabled(false);
        let mut stored = favicon::debug_stored_sites();
        stored.sort();
        ok &= expect(
            stored == ["http://a.test", "http://k.test"],
            "关闭历史后只剩收藏的 A、K",
        );
        ok &= expect(
            favicon::debug_site_state("http://w.test/x").is_none(),
            "内存里 W 也清掉了",
        );
        favicon::site_icon("http://d.test/p");
        wait_until(&sh, 5.0, || {
            favicon::debug_site_state("http://d.test/x") == Some("ready")
        });
        ok &= expect(
            favicon::site_icon("http://d.test/q").is_some()
                && !favicon::debug_stored_sites()
                    .iter()
                    .any(|s| s == "http://d.test"),
            "关闭历史时新取到的图标只在内存里，不落盘",
        );

        // ---- 6. 重新打开历史：恢复落盘 ----
        sh.prefs.borrow_mut().history_enabled = true;
        sh.set_history_enabled(true);
        favicon::site_icon("http://e.test/p");
        wait_until(&sh, 5.0, || {
            favicon::debug_site_state("http://e.test/x") == Some("ready")
        });
        ok &= expect(
            favicon::debug_stored_sites()
                .iter()
                .any(|s| s == "http://e.test"),
            "重新打开历史后新图标恢复落盘",
        );

        // ---- 7. Tab / Site 两条通道的四种完成顺序 ----
        // 结果已经经正式 download 通道进入队列，按下面的顺序 poll 就能确定地复现竞态。
        let settle = |sh: &Rc<Shell>| {
            for _ in 0..4 {
                sh.poll_current();
            }
        };
        ok &= expect(
            favicon::debug_begin_tab_fetch(
                "http://race-a.test/page",
                "http://race-a.test/tab.png",
            ),
            "竞态 A：Tab 请求已发出",
        );
        favicon::site_icon("http://race-a.test/site-page");
        settle(&sh);
        ok &= expect(
            favicon::debug_site_state("http://race-a.test/x") == Some("ready")
                && favicon::site_icon("http://race-a.test/x").is_some(),
            "Tab 成功后 Site 晚失败：Ready 与图标都不能被清掉",
        );

        favicon::site_icon("http://race-b.test/site-page");
        ok &= expect(
            favicon::debug_begin_tab_fetch("http://race-b.test/page", "http://race-b.test/missing.png"),
            "竞态 B：Tab 失败请求已发出",
        );
        settle(&sh);
        ok &= expect(
            favicon::debug_site_state("http://race-b.test/x") == Some("ready"),
            "Site 成功后 Tab 晚失败：站点仍是 Ready",
        );

        favicon::site_icon("http://race-c.test/site-page");
        sh.poll_current(); // Site 根图标失败，页面请求进入队列
        ok &= expect(
            favicon::debug_begin_tab_fetch("http://race-c.test/page", "http://race-c.test/tab.png"),
            "竞态 C：Tab 成功请求已发出",
        );
        settle(&sh);
        ok &= expect(
            favicon::debug_site_state("http://race-c.test/x") == Some("ready"),
            "Site 失败后 Tab 晚成功：站点恢复 Ready",
        );

        ok &= expect(
            favicon::debug_begin_tab_fetch("http://race-d.test/page", "http://race-d.test/missing.png"),
            "竞态 D：Tab 失败请求已发出",
        );
        favicon::site_icon("http://race-d.test/site-page");
        settle(&sh);
        ok &= expect(
            favicon::debug_site_state("http://race-d.test/x") == Some("ready"),
            "Tab 失败后 Site 晚成功：站点仍是 Ready",
        );

        // ---- 8. Tab 请求途中清空历史：只更新标签，不复活站点缓存或磁盘记录 ----
        ok &= expect(
            favicon::debug_begin_tab_fetch("http://private.test/page", "http://private.test/icon.png"),
            "隐私回归：Tab 图标请求已发出但尚未处理",
        );
        sh.clear_history();
        settle(&sh);
        let tab_got_icon = sh.current_tab().is_some_and(|tab| {
            tab.favicon.borrow().is_some()
                && tab.favicon_url.borrow().as_str() == "http://private.test/icon.png"
        });
        ok &= expect(tab_got_icon, "清空历史后，晚到图标仍可更新标签自己");
        ok &= expect(
            favicon::debug_site_state("http://private.test/x").is_none()
                && !favicon::debug_stored_sites().iter().any(|site| site == "http://private.test"),
            "清空历史后，晚到结果不复活内存或磁盘站点记录",
        );
        favicon::debug_forget_memory();
        ok &= expect(
            !favicon::debug_stored_sites().iter().any(|site| site == "http://private.test"),
            "重开图标库后，被清理站点的晚到记录仍不存在",
        );

        println!();
        if ok {
            println!("✅ 站点图标库自检通过");
            std::process::exit(0);
        }
        println!("❌ 站点图标库自检有失败项（日志见上）");
        std::process::exit(1);
    });
}
