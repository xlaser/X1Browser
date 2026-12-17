//! 页面引擎数据目录的自检（窗口不上屏；只连 127.0.0.1 上本次运行自己起的服务器）。
//!
//!   cargo run -p shell-windows --example data_dir_selftest                 # 设置里写了目录：引擎用它，默认目录下不留东西
//!   cargo run -p shell-windows --example data_dir_selftest -- --unusable   # 设置里的目录用不了：退回默认目录，说出来
//!
//! 页面引擎一个进程只起一次，数据目录在启动的时候就定了：设置要在建窗口之前写进盘。
//! 退出码 0 = 全部通过

mod support;

use shell_windows::drawer::Drawer;
use shell_windows::settings_panel::{testing as sp, Ctl};
use shell_windows::shell;
use shell_windows::window::testing as ui;
use support::check;

/// 页面的标题：加载完了标题才是它
const TITLE: &str = "数据目录自检";

fn main() {
    support::init();
    // 目录带空格和中文；放在自检的数据目录下面，收尾时一起删
    let root = support::data_dir().join("D 盘");
    std::fs::create_dir_all(&root).expect("建临时目录");
    let (custom, file) = (root.join("页面数据"), root.join("是个文件"));
    std::fs::write(&file, b"x").expect("建一个文件");
    let unusable = std::env::args().nth(1).as_deref() == Some("--unusable");
    let wanted = if unusable { file.join("data") } else { custom.clone() };

    let mut prefs = lite_core::prefs::Prefs::default();
    prefs.engine_data_dir = wanted.to_string_lossy().to_string();
    prefs.save();
    let base = support::site(&[("/", &format!("<title>{TITLE}</title><p>ok</p>"))]);
    check(ui::hidden_window(Some(base)), "建窗口");

    // 启动那一下：引擎拿到的目录、有没有退回、右下角的提示（3 秒就没了，建完窗口马上看）
    let default_dir = lite_core::paths::cache_dir();
    let (engine_dir, fallback) = (shell::testing::engine_data_dir(), shell::data_dir_fallback());
    let status = shell::status().unwrap_or_default();
    if unusable {
        check(engine_dir == default_dir, "设置里的目录用不了：引擎拿的是默认目录");
        check(fallback.as_ref().is_some_and(|(dir, why)| dir == &wanted.to_string_lossy() && why.contains("建不出")), format!("记下了没用的原因（{fallback:?}）"));
        check(status.contains("数据目录") && status.contains("这次用默认目录"), format!("右下角说明了：{status}"));
        check(!wanted.exists(), "用不了的目录没有被硬建出来");
    } else {
        check(engine_dir == custom && custom.is_dir(), "引擎拿的是设置里的目录（还没有的建出来）");
        check(fallback.is_none() && status.is_empty(), format!("没有退回，也没有提示（{fallback:?}，{status:?}）"));
    }

    support::wait(30_000, "页面加载", || shell::testing::current().is_some_and(|c| c.title == TITLE && c.has_webview));
    // 数据是页面引擎的子进程写的，给它一点时间落盘
    support::run_for(2_000);
    check(engine_dir.join("EBWebView").is_dir(), "页面引擎的数据落在交给它的目录下面");
    check(default_dir.join("EBWebView").exists() == unusable, if unusable { "退回时默认目录下才有东西" } else { "默认目录下没留东西" });

    // 设置里那一行：磁盘模式下才出；退回了的话，下面那句说明是警告
    shell::toggle_drawer(Drawer::Settings);
    support::run_for(80);
    check(shell::testing::drawer() == Some(Drawer::Settings), "设置抽屉开着");
    sp::select(Ctl::Cache, 1);
    support::run_for(40);
    let shown = sp::field_text(Ctl::DataDir) == wanted.to_string_lossy() && sp::field_shown(Ctl::DataDir);
    check(shown, "输入框里是设置里写的目录（用不了也照写，好让人改）");
    check(sp::data_placeholder() == format!("默认：{}", default_dir.display()), format!("留空时的提示是默认目录（{}）", sp::data_placeholder()));
    let note = sp::data_note().unwrap_or_default();
    if unusable {
        check(note.contains("用不了") && note.contains("默认目录"), format!("数据目录下面是警告：{note}"));
    } else {
        check(note.contains("不搬过来"), format!("数据目录下面是平常那句说明：{note}"));
    }
    shell::hide_drawer();
    support::finish();
}
