//! 站点图标库自检（窗口不上屏、不联网）：
//!
//!   cargo run -p shell-windows --example site_icon_store_selftest
//!
//! 下载改由一个按 URL 应答的函数接管，确定地覆盖：
//! 1. 取图顺序（/favicon.ico → 读页面里声明的图标）、失败后本次会话不再试；
//! 2. 同一站点的多个条目只取一次；
//! 3. 落盘加密、重开库后直接读到且不再取图；
//! 4. 清空历史 / 关闭历史记录后的清理规则；
//! 5. 标签页与站点两条取图通道谁先谁后、清理途中晚到的结果。

mod support;

use shell_windows::favicon::{self, testing as fav};
use shell_windows::shell;
use shell_windows::window::testing as ui;
use std::cell::RefCell;
use std::rc::Rc;
use support::check;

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

/// 自检期间发出的下载请求（离线应答是同步调用的，只有主线程碰它）
struct Requests(Rc<RefCell<Vec<String>>>);

impl Requests {
    fn count(&self, url: &str) -> usize {
        self.0.borrow().iter().filter(|u| u.as_str() == url).count()
    }

    fn total(&self) -> usize {
        self.0.borrow().len()
    }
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

/// 让下载走离线应答，并记下每个请求
fn go_offline() -> Requests {
    let requests = Rc::new(RefCell::new(Vec::new()));
    let logged = requests.clone();
    fav::set_offline_fetch(Some(Rc::new(move |url| {
        logged.borrow_mut().push(url.to_string());
        serve(url)
    })));
    Requests(requests)
}

fn state(url: &str) -> Option<&'static str> {
    fav::site_state(url)
}

/// 磁盘图标库里现有的站点（排好序）
fn stored() -> Vec<String> {
    let mut sites = fav::stored_sites();
    sites.sort();
    sites
}

/// 离线应答是同步送进结果队列的：轮询几次，所有在途的结果都处理完
fn settle() {
    for _ in 0..4 {
        shell::poll();
    }
}

fn main() {
    support::init();
    check(ui::hidden_window(None), "建窗口");
    fav::reset().expect("清空图标库");
    let requests = go_offline();

    // 收藏夹：A 两条、K 一条；历史：A、B、C、W 各有记录
    shell::testing::add_bookmark("http://a.test/one", "A 一");
    shell::testing::add_bookmark("http://a.test/two", "A 二");
    shell::testing::add_bookmark("http://k.test/x", "K");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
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
        shell::testing::add_history(url, &format!("t{i}"), now - i as i64);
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
    support::wait(5_000, "A、B、W 取到图标，C 失败", || {
        matches!(
            (state("http://a.test/x"), state("http://b.test/x"), state("http://c.test/x"), state("http://w.test/x")),
            (Some("ready"), Some("ready"), Some("failed"), Some("ready"))
        )
    });
    check(requests.count("http://a.test/favicon.ico") == 1, "站点 A 的 4 个条目只取了一次");
    check(requests.count("http://a.test/h1") == 0, "取到根图标后不再读页面");
    check(
        requests.count("http://b.test/favicon.ico") == 1
            && requests.count("http://b.test/p") == 1
            && requests.count("http://b.test/icon.png") == 1,
        "B：根图标不是图片 → 读页面 → 取页面声明的图标，各一次",
    );
    check(
        requests.count("http://c.test/favicon.ico") == 1 && requests.count("http://c.test/h1") == 1,
        "C：根图标与页面各试一次后放弃",
    );
    check(favicon::site_icon("http://c.test/h2").is_none(), "没有图标时返回 None（界面画地球）");

    // ---- 2. 落盘：只有密文 ----
    let db = fav::store_path().expect("图标库的位置");
    check(db.file_name().is_some_and(|name| name == "icons.db") && db.exists(), "图标已写进 icons.db");
    let mut raw = Vec::new();
    for suffix in ["", "-wal"] {
        let mut path = db.clone().into_os_string().into_string().unwrap();
        path.push_str(suffix);
        if let Ok(bytes) = std::fs::read(&path) {
            raw.extend(bytes);
        }
    }
    check(
        !raw.windows(6).any(|w| w == b"a.test") && !raw.windows(8).any(|w| w == &PNG[..8]),
        "库文件里没有站点明文，也没有明文 PNG",
    );
    check(!fav::stored_sites().iter().any(|s| s == "http://c.test"), "失败的站点不落盘");

    // ---- 3. 重开（清掉内存）后直接从库里读到，不再取图 ----
    let before = requests.total();
    fav::forget_memory();
    check(favicon::site_icon("http://a.test/h9").is_some(), "重开后 A 的图标直接可用");
    check(favicon::site_icon("http://b.test/other").is_some(), "重开后 B 的图标直接可用");
    support::run_for(500);
    check(requests.total() == before, "从库里读到图标时不发任何请求");
    check(
        favicon::site_icon("http://c.test/h3").is_none() && state("http://c.test/x") == Some("loading"),
        "失败不落盘：重开后 C 重新排队去取",
    );
    support::wait(5_000, "C 又试了一轮", || state("http://c.test/x") == Some("failed"));

    // ---- 4. 清空历史（白名单保留 W）：既不在收藏夹也不在白名单的站点被清掉 ----
    shell::testing::set_pref(|prefs| prefs.clear_whitelist = "w.test".into());
    shell::clear_history();
    check(
        stored() == ["http://a.test", "http://k.test", "http://w.test"],
        "清空历史后：收藏的 A、K 与白名单的 W 保留，B 清掉",
    );
    check(state("http://b.test/x").is_none(), "内存里 B 也清掉了");

    // ---- 5. 关闭历史记录：磁盘与内存只保留收藏夹里的站点 ----
    shell::testing::set_history_enabled(false);
    check(stored() == ["http://a.test", "http://k.test"], "关闭历史后只剩收藏的 A、K");
    check(state("http://w.test/x").is_none(), "内存里 W 也清掉了");
    favicon::site_icon("http://d.test/p");
    support::wait(5_000, "D 取到图标", || state("http://d.test/x") == Some("ready"));
    check(
        favicon::site_icon("http://d.test/q").is_some()
            && !fav::stored_sites().iter().any(|s| s == "http://d.test"),
        "关闭历史时新取到的图标只在内存里，不落盘",
    );

    // ---- 6. 重新打开历史：恢复落盘 ----
    shell::testing::set_history_enabled(true);
    favicon::site_icon("http://e.test/p");
    support::wait(5_000, "E 取到图标", || state("http://e.test/x") == Some("ready"));
    check(fav::stored_sites().iter().any(|s| s == "http://e.test"), "重新打开历史后新图标恢复落盘");

    // ---- 7. Tab / Site 两条通道的四种完成顺序 ----
    // 结果已经经正式 download 通道进入队列，按下面的顺序轮询就能确定地复现竞态。
    check(
        fav::begin_tab_fetch("http://race-a.test/page", "http://race-a.test/tab.png"),
        "竞态 A：Tab 请求已发出",
    );
    favicon::site_icon("http://race-a.test/site-page");
    settle();
    check(
        state("http://race-a.test/x") == Some("ready") && favicon::site_icon("http://race-a.test/x").is_some(),
        "Tab 成功后 Site 晚失败：Ready 与图标都不能被清掉",
    );

    favicon::site_icon("http://race-b.test/site-page");
    check(
        fav::begin_tab_fetch("http://race-b.test/page", "http://race-b.test/missing.png"),
        "竞态 B：Tab 失败请求已发出",
    );
    settle();
    check(state("http://race-b.test/x") == Some("ready"), "Site 成功后 Tab 晚失败：站点仍是 Ready");

    favicon::site_icon("http://race-c.test/site-page");
    shell::poll(); // Site 根图标失败，页面请求进入队列
    check(
        fav::begin_tab_fetch("http://race-c.test/page", "http://race-c.test/tab.png"),
        "竞态 C：Tab 成功请求已发出",
    );
    settle();
    check(state("http://race-c.test/x") == Some("ready"), "Site 失败后 Tab 晚成功：站点恢复 Ready");

    check(
        fav::begin_tab_fetch("http://race-d.test/page", "http://race-d.test/missing.png"),
        "竞态 D：Tab 失败请求已发出",
    );
    favicon::site_icon("http://race-d.test/site-page");
    settle();
    check(state("http://race-d.test/x") == Some("ready"), "Tab 失败后 Site 晚成功：站点仍是 Ready");

    // ---- 8. Tab 请求途中清空历史：只更新标签，不复活站点缓存或磁盘记录 ----
    check(
        fav::begin_tab_fetch("http://private.test/page", "http://private.test/icon.png"),
        "隐私回归：Tab 图标请求已发出但尚未处理",
    );
    shell::clear_history();
    settle();
    check(
        shell::testing::tab_icon().0 && shell::testing::tab_icon_url() == "http://private.test/icon.png",
        "清空历史后，晚到图标仍可更新标签自己",
    );
    check(
        state("http://private.test/x").is_none()
            && !fav::stored_sites().iter().any(|site| site == "http://private.test"),
        "清空历史后，晚到结果不复活内存或磁盘站点记录",
    );
    fav::forget_memory();
    check(
        !fav::stored_sites().iter().any(|site| site == "http://private.test"),
        "重开图标库后，被清理站点的晚到记录仍不存在",
    );

    // ---- 9. 标签栏拿到的就是这个标签的图标 ----
    let (icons, current) = (shell::tab_views().1, shell::testing::current_index());
    check(icons.get(current).is_some_and(|icon| icon.is_some()), "标签栏的快照里带着当前标签的图标");
    check(icons.get(current).and_then(|icon| icon.as_ref().map(|icon| icon.image().size())) == Some((32, 32)), "图标是 32×32");

    support::finish();
}
