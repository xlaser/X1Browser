//! 设置抽屉自检——窗口不上屏：
//!
//!   cargo run -p shell-windows --example settings_drawer_selftest
//!
//! 覆盖（和 macOS 版的 settings_selftest 相同的用例）：底栏固定在底部、按钮靠右；卡片和控件随抽屉宽度
//! 伸缩、控件右缘对齐；「自定义版本」时下拉给版本号输入框让位；收藏栏的两个复选框同一行；
//! 站点列表编辑框 1–5 行自适应、录入去重和规范化、下方的卡片跟着下移、缩回后复位。
//! 另外是 Windows 版自己的：复选框 / 下拉 / 滑块 / 「浏览…」的操作；保存写进设置并马上生效、取消不写、
//! 回车保存；滚出滚动区的输入控件藏起来；「更新规则」从本机回环地址上的服务器下载（不联外网）；
//! 更新出错时状态行（地址加原因）在卡片里折行、卡片长高，换回能用的地址再缩回去；
//! 每种状态下每样东西都收在各自的卡片里（控件、一行的文字、折行的说明、状态行）。
//!
//! 选目录的对话框不弹（`auto_pick`），下拉不真弹菜单（`select`）。

mod support;

use shell_windows::adblock;
use shell_windows::drawer::{self, Drawer};
use shell_windows::overlay::testing as ov;
use shell_windows::settings_panel::{testing as sp, Ctl, FOOTER_H, Layout};
use shell_windows::shell;
use shell_windows::tabbar::TABBAR_H;
use shell_windows::toolbar::{self, Tool};
use shell_windows::window::testing as ui;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

/// 两个站点列表：兼容站点 / 清理白名单
const UA: bool = true;
const WL: bool = false;

/// 此刻的排版（抽屉没开着就直接报错退出）
fn layout() -> Layout {
    sp::layout().expect("抽屉没开着")
}

/// 内容区的矩形（浮层坐标）
fn body() -> (f32, f32, f32, f32) {
    drawer::body_rect(ov::parts().0.expect("抽屉的矩形").1)
}

fn open() -> bool {
    shell::toggle_drawer(Drawer::Settings);
    support::run_for(80);
    check(shell::testing::drawer() == Some(Drawer::Settings), "设置抽屉开着")
}

/// 设了 LITE_SELFTEST_SNAP=<目录>：把浮层此刻的样子存成 <目录>/<名字>.png（人工核对用；没设就什么都不做）
fn snap(name: &str) {
    if let Ok(dir) = std::env::var("LITE_SELFTEST_SNAP") {
        let path = format!("{dir}/{name}.png");
        eprintln!("截图 {name} → {path}：{}", if ov::snapshot(&path) { "存好了" } else { "没存成" });
    }
}

fn close() {
    shell::hide_drawer();
    support::run_for(60);
}

/// 点工具栏上的一个按钮，等它的动作处理完（动作是投递给窗口过程的）
fn click_tool(tool: Tool) {
    let (x, y) = tool.origin(ui::window_width());
    ui::click(x + toolbar::BTN_W / 2.0, TABBAR_H + y + toolbar::BTN_H / 2.0);
    support::run_for(60);
}

/// 在一个控件的中心点一下
fn click(ctl: Ctl, what: &str) -> bool {
    match sp::center_of(ctl) {
        Some((x, y)) => {
            ov::click(x, y);
            support::run_for(40);
            true
        }
        None => check(false, format!("{what}：拿不到 {ctl:?} 的位置")),
    }
}

/// 在任意一点点一下
fn click_at(spot: Option<(f32, f32)>, what: &str) -> bool {
    match spot {
        Some((x, y)) => {
            ov::click(x, y);
            support::run_for(40);
            true
        }
        None => check(false, format!("{what}：拿不到位置")),
    }
}

/// 把表单滚回顶部
fn scroll_to_top() {
    let (bx, by, bw, bh) = body();
    let spot = (bx + bw - 10.0, by + bh / 2.0);
    for _ in 0..40 {
        if sp::scroll_offset() == 0.0 {
            return;
        }
        ov::wheel(spot.0, spot.1, 120);
        support::run_for(30);
    }
}

/// 滚轮一路向下滚到底：滚到位置不再变为止。表单多高都可能，不按固定格数滚
fn scroll_to_end() {
    let (bx, by, bw, bh) = body();
    let spot = (bx + bw - 10.0, by + bh / 2.0);
    for _ in 0..60 {
        let before = sp::scroll_offset();
        ov::wheel(spot.0, spot.1, -120);
        support::run_for(30);
        if sp::scroll_offset() == before {
            return;
        }
    }
}

/// 滚动表单，直到某个控件整个落在滚动区里（底栏会挡住滚到它下面的控件，得先滚进来）
fn scroll_into_view(ctl: Ctl) {
    let (bx, by, bw, bh) = body();
    let spot = (bx + bw - 10.0, by + bh / 2.0);
    for _ in 0..40 {
        let lay = layout();
        let Some(r) = lay.rect(ctl) else { return };
        if r.1 >= 0.0 && r.1 + r.3 <= lay.view.3 {
            return;
        }
        let down = r.1 + r.3 > lay.view.3;
        ov::wheel(spot.0, spot.1, if down { -120 } else { 120 });
        support::run_for(30);
    }
}

/// 控件在控件列里：左缘离卡片 170，右缘到卡片右缘 14
fn in_column(ctl: Ctl, card: usize) -> bool {
    let (lay, c) = (layout(), layout().cards[card]);
    lay.rect(ctl).is_some_and(|r| (r.0 - c.0 - 170.0).abs() < 0.5 && (c.0 + c.2 - 14.0 - r.0 - r.2).abs() < 0.5)
}

/// 「规则订阅」：标签只占 64 宽，和输入框之间留 8；输入框左缘离卡片 86，右缘照旧离卡片右缘 14
fn subs_uses_space() -> bool {
    let (lay, c) = (layout(), layout().cards[3]);
    lay.rect(Ctl::AdblockSubs).is_some_and(|r| {
        (r.0 - c.0 - 86.0).abs() < 0.5
            && (c.0 + c.2 - 14.0 - r.0 - r.2).abs() < 0.5
            && (lay.label_subs.0 + lay.label_subs.2 + 8.0 - r.0).abs() < 0.5
    })
}

/// 控件铺满卡片宽度（左右各 14）
fn full_width(ctl: Ctl, card: usize) -> bool {
    let (lay, c) = (layout(), layout().cards[card]);
    lay.rect(ctl).is_some_and(|r| (r.0 - c.0 - 14.0).abs() < 0.5 && (c.0 + c.2 - 14.0 - r.0 - r.2).abs() < 0.5)
}

/// 第 `card` 张卡片的高度
fn card_h(card: usize) -> f32 {
    layout().cards[card].3
}

/// 一个控件在第几张卡片里
fn card_of(ctl: Ctl) -> usize {
    match ctl {
        Ctl::Engine | Ctl::Homepage => 0,
        Ctl::Cache | Ctl::Slider | Ctl::DataDir | Ctl::DataBrowse | Ctl::DownloadDir | Ctl::Browse => 1,
        Ctl::Ua | Ctl::UaCustom | Ctl::UaSites => 2,
        Ctl::AdblockEnabled | Ctl::AdblockSubs | Ctl::AdblockRules | Ctl::AdblockUpdate => 3,
        _ => 4,
    }
}

/// 排版里的东西都收在各自的卡片里：控件、一行的文字、折行的说明、状态行（底栏的「保存 / 取消」不在卡片里）。
/// 有出去的就说是谁。和单元测试里 `every_card_holds_its_own_content…` 那一组是同一条规矩，
/// 这里是在真窗口、真宽度、真的状态行上再核一遍
fn inside_cards() -> Result<(), String> {
    let lay = layout();
    // 排版是内容区的坐标，文字的位置（sp::texts）是浮层坐标：都换成浮层坐标再比
    let (bx, by, _, _) = body();
    let at_overlay = |r: (f32, f32, f32, f32)| (bx + r.0, by + r.1, r.2, r.3);
    let cards: Vec<(f32, f32, f32, f32)> = lay.cards.iter().map(|c| at_overlay(*c)).collect();
    let within = |r: (f32, f32, f32, f32), c: (f32, f32, f32, f32)| {
        r.0 >= c.0 - 0.5 && r.0 + r.2 <= c.0 + c.2 + 0.5 && r.1 >= c.1 - 0.5 && r.1 + r.3 <= c.1 + c.3 + 0.5
    };
    let mut things: Vec<(String, (f32, f32, f32, f32))> =
        lay.ctl.iter().filter(|(c, _)| !matches!(c, Ctl::Save | Ctl::Cancel)).map(|(c, r)| (format!("{c:?}"), at_overlay(*r))).collect();
    things.extend(sp::texts());
    for (what, r) in things {
        if !cards.iter().any(|c| within(r, *c)) {
            return Err(format!("「{what}」{r:?} 出了卡片"));
        }
    }
    for pair in lay.cards.windows(2) {
        if pair[1].1 < pair[0].1 + pair[0].3 {
            return Err(format!("卡片压到了下一张：{pair:?}"));
        }
    }
    Ok(())
}

/// 核一遍「都收在卡片里」；没过的话在断言里说出是谁出去了
fn check_inside(state: &str) -> bool {
    match inside_cards() {
        Ok(()) => check(true, format!("{state}：每样东西都收在各自的卡片里（控件、一行的文字、折行的说明、状态行）")),
        Err(who) => check(false, format!("{state}：有东西出了卡片——{who}")),
    }
}

/// 控件列里的那几个（下拉和输入框）
const COLUMN: [Ctl; 5] = [Ctl::Engine, Ctl::Homepage, Ctl::Cache, Ctl::Ua, Ctl::TabSleep];

fn main() {
    support::init();
    let root = std::env::temp_dir().join(format!("lite-settings-selftest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let download_dir = root.join("下载目录");
    std::fs::create_dir_all(&download_dir).expect("建临时目录");
    // 回环上的订阅服务器：一份四行的规则（第一行是注释，不算条数）
    let rules = "! Title: lite selftest\n||ads.example.com^\n##.ad-banner\ntrack.example.com\n";
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
    let port = listener.local_addr().expect("端口").port();
    let rules_url = format!("http://127.0.0.1:{port}/rules.txt");
    std::thread::spawn(move || {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rules.len());
        for stream in listener.incoming().flatten() {
            let (head, rules) = (head.clone(), rules);
            std::thread::spawn(move || {
                let mut stream = stream;
                // 先把请求读完再回：带着没读的数据关连接，对方会当成连接被掐断
                let mut reader = BufReader::new(stream.try_clone().expect("复制连接"));
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim_end().is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(rules.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
                // 等对方先关
                let _ = reader.read_to_end(&mut Vec::new());
            });
        }
    });
    check(ui::hidden_window(None), "建窗口（起始页）");
    let download_text = download_dir.to_string_lossy().to_string();
    shell::testing::set_pref(|p| {
        p.auto_switch_new_tab = false;
        p.new_tab_links = true;
        p.search_engine = "bing".into();
        p.homepage = "about:start".into();
        p.cache_backend = "memory".into();
        p.cache_quota_mb = 2048;
        p.bookmark_bar_visible = true;
        p.bookmark_bar_auto_hide = false;
        p.ask_download_path = false;
        p.download_dir = download_text.clone();
        p.ua_preset = "chrome".into();
        p.ua_custom_major = 0;
        p.ua_system_sites = "atcoder.jp *.github.com".into();
        p.clear_whitelist = String::new();
        p.adblock_subscriptions = rules_url.clone();
        p.history_enabled = true;
    });

    // ---- 1. 打开：表单里是设置里的值 ----
    click_tool(Tool::Gear);
    let prefs = shell::testing::prefs();
    let form = sp::form();
    check(!form.auto_switch && form.new_tab_links && form.bookmark_bar && !form.bookmark_auto_hide, "复选框是设置里的值");
    check(!form.ask_download && form.engine == 0 && form.cache == 0 && form.ua == 0, "下拉是设置里的值（必应 / 内存 / Chrome）");
    check(form.history_enabled == prefs.history_enabled && form.adblock_enabled == prefs.adblock_enabled, "隐私与性能、广告过滤的开关是设置里的值");
    check(form.quota_mb == 2048, "磁盘缓存大小是设置里的值（2048 MB）");
    check(!sp::slider_shown(), "内存模式：没有缓存大小的滑块（缓存在内存里，由页面引擎自适应）");
    let fields = sp::field_text(Ctl::Homepage) == "about:start" && sp::field_text(Ctl::DownloadDir) == download_text && sp::field_text(Ctl::AdblockSubs) == rules_url;
    check(fields, "输入框里是设置里的文字");
    check(sp::sites(UA) == ["atcoder.jp", "*.github.com"] && sp::sites(WL).is_empty(), "两个站点列表是设置里的值");

    // ---- 2. 布局：底栏固定靠右，表单能滚 ----
    let (lay, body) = (layout(), body());
    check(
        (lay.view.3 + FOOTER_H - body.3).abs() < 0.5 && lay.content_h > lay.view.3,
        format!("底栏 52 高固定在底部；表单 {} 高、滚动区 {} 高，能上下滚", lay.content_h as i32, lay.view.3 as i32),
    );
    let save = lay.rect(Ctl::Save);
    check(save == Some((body.2 - 20.0 - 80.0, body.3 - FOOTER_H + 11.0, 80.0, 30.0)), "「保存」靠右");
    check(lay.rect(Ctl::Cancel).is_some_and(|c| c.1 == save.unwrap().1 && (c.0 + c.2 + 8.0 - save.unwrap().0).abs() < 0.5), "「取消」在「保存」左边 8，同一行");
    check(lay.cards.iter().all(|c| (c.2 - 400.0).abs() < 0.5 && (c.0 - 20.0).abs() < 0.5), "抽屉 440 宽：卡片 400 宽，左右各 20");
    check(COLUMN.iter().all(|c| in_column(*c, card_of(*c))), "控件列左缘 170，右缘到卡片右缘都是 14");
    check(subs_uses_space(), "「规则订阅」标签收窄，输入框左缘 86、右缘对齐");
    let (ua_box, wl_box) = (lay.rect(Ctl::UaSites).unwrap(), lay.rect(Ctl::Whitelist).unwrap());
    check(full_width(Ctl::UaSites, 2) && full_width(Ctl::Whitelist, 4) && ua_box.3 == 24.0 && wl_box.3 == 24.0, "站点列表铺满卡片宽度（左右各 14），条目少时 1 行 24 高");
    let (ul, wl) = (lay.label_ua, lay.label_wl);
    let above = |label: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| (label.0 - b.0).abs() < 0.5 && (b.1 - label.1 - label.3 - 6.0).abs() < 0.5;
    check(above(ul, ua_box) && above(wl, wl_box), "「兼容站点」「清理白名单」的小标题在编辑框正上方、左缘对齐");

    // ---- 3. 拉宽到 700 ----
    shell::resize_drawer(Drawer::Settings, 700.0);
    support::run_for(80);
    let lay = layout();
    check(lay.cards.iter().all(|c| (c.2 - 660.0).abs() < 0.5 && (c.0 - 20.0).abs() < 0.5), "卡片跟着拉宽到 660");
    check_inside("拉宽到 700");
    check(COLUMN.iter().all(|c| in_column(*c, card_of(*c))), "拉宽后控件列右缘依旧对齐");
    check(subs_uses_space() && (lay.rect(Ctl::AdblockSubs).unwrap().2 - 560.0).abs() < 0.5, "拉宽后订阅输入框跟着变宽到 560");
    check(lay.rect(Ctl::UaSites).unwrap().2 == 632.0 && lay.rect(Ctl::Whitelist).unwrap().2 == 632.0, "站点列表宽 632");
    let edge = |r: (f32, f32, f32, f32), c: usize| (lay.cards[c].0 + lay.cards[c].2 - 14.0 - r.0 - r.2).abs() < 0.5;
    check(edge(lay.note_ua, 2) && edge(lay.note_wl, 4) && edge(lay.note_sleep, 4), "编辑框下方的说明宽度跟着卡片（右缘边距 14）");
    shell::resize_drawer(Drawer::Settings, 440.0);
    support::run_for(80);
    check(layout().cards.iter().all(|c| (c.2 - 400.0).abs() < 0.5), "缩回 440：卡片回到 400 宽");
    check_inside("440 宽、内存模式");

    // ---- 4. 「自定义版本…」 ----
    sp::select(Ctl::Ua, 4);
    let lay = layout();
    let custom = lay.rect(Ctl::UaCustom);
    check(custom.is_some() && sp::field_shown(Ctl::UaCustom), "选「自定义版本…」：版本号输入框显示出来");
    check(custom.is_some_and(|c| (lay.rect(Ctl::Ua).unwrap().0 + lay.rect(Ctl::Ua).unwrap().2 + 8.0 - c.0).abs() < 0.5 && c.2 == 52.0), "下拉给版本号输入框让位：下拉右缘 = 输入框左缘 − 8");
    check(custom.is_some_and(|c| (lay.cards[2].0 + lay.cards[2].2 - 14.0 - c.0 - c.2).abs() < 0.5), "版本号输入框右缘贴卡片内右边距");
    sp::select(Ctl::Ua, 0);
    check(layout().rect(Ctl::UaCustom).is_none() && !sp::field_shown(Ctl::UaCustom) && in_column(Ctl::Ua, 2), "切回去：输入框收起，下拉恢复整列宽");

    // ---- 5. 收藏栏的两个开关 ----
    let lay = layout();
    let (a, b) = (lay.rect(Ctl::BookmarkBar).unwrap(), lay.rect(Ctl::BookmarkAutoHide).unwrap());
    check(a.1 == b.1 && b.0 >= a.0 + a.2 && b.0 + b.2 <= lay.cards[0].0 + lay.cards[0].2 - 14.0 + 0.5, "「显示收藏栏」「自动隐藏」同一行、不重叠、不越出卡片");

    // ---- 6. 操作：复选框、滑块、「浏览…」 ----
    // 悬停要在消息循环空转之前看：窗口是藏着的，系统跟着就补一条「鼠标离开」
    let spot = sp::center_of(Ctl::AutoSwitch).expect("复选框的位置");
    ov::move_to(spot.0, spot.1);
    check(sp::hover() == Some(Ctl::AutoSwitch), "移到复选框上：悬停高亮");
    ov::left_down(spot.0, spot.1);
    ov::left_up(spot.0, spot.1);
    support::run_for(40);
    check(sp::form().auto_switch, "点「打开新标签后自动切换」：勾上");
    click(Ctl::AutoSwitch, "自动切换");
    check(!sp::form().auto_switch, "再点一下：取消勾选");
    click(Ctl::BookmarkBar, "显示收藏栏");
    click(Ctl::BookmarkAutoHide, "自动隐藏");
    check(!sp::form().bookmark_bar && !sp::form().bookmark_auto_hide, "「显示收藏栏」关着：「自动隐藏」是灰的，点不动");
    click(Ctl::BookmarkBar, "显示收藏栏");
    click(Ctl::BookmarkAutoHide, "自动隐藏");
    check(sp::form().bookmark_bar && sp::form().bookmark_auto_hide, "「显示收藏栏」开着：「自动隐藏」点得动");
    // 磁盘缓存大小的滑块只有磁盘模式才有
    sp::select(Ctl::Cache, 1);
    support::run_for(40);
    let lay = layout();
    let (mode, slider) = (lay.rect(Ctl::Cache), lay.rect(Ctl::Slider));
    check(slider.is_some_and(|s| s.1 >= mode.unwrap().1 + mode.unwrap().3), "切到磁盘模式：滑块出现在「缓存模式」下一行");
    check(slider.is_some_and(|s| s.1 + s.3 <= lay.rect(Ctl::DownloadDir).unwrap().1 + 0.5), "滑块不压到「下载目录」");
    sp::drag_slider(0.5);
    support::run_for(40);
    check(sp::quota_mb() == 1536, format!("拖动磁盘缓存大小到中间：落在 1536 MB（{}）", sp::quota_mb()));
    check(sp::slider_label() == "1.5 GB", format!("滑块右边的文字跟着变：{}", sp::slider_label()));
    sp::drag_slider(1.0);
    support::run_for(40);
    check(sp::quota_mb() == 16384 && sp::slider_label() == "16 GB", format!("拖到最右：16 GB（{}，{}）", sp::quota_mb(), sp::slider_label()));
    sp::select(Ctl::Cache, 0);
    support::run_for(40);
    check(!sp::slider_shown() && sp::quota_mb() == 16384, "切回内存模式：滑块收起，数留在表单里");
    sp::set_field(Ctl::DownloadDir, "");
    sp::auto_pick(Some(&download_text));
    click(Ctl::Browse, "浏览");
    check(sp::field_text(Ctl::DownloadDir) == download_text, "点「浏览…」：选中的目录写进输入框");

    // 数据目录那一行也只在磁盘模式下有：夹在滑块和下载目录之间，下面的各行跟着下移（存、取消见 11b）
    let (memory_card, memory_download, memory_next) = (card_h(1), layout().rect(Ctl::DownloadDir).unwrap().1, layout().cards[2].1);
    check(layout().rect(Ctl::DataDir).is_none() && !sp::field_shown(Ctl::DataDir), "内存模式：没有数据目录这一行");
    sp::select(Ctl::Cache, 1);
    support::run_for(40);
    let lay = layout();
    let data = lay.rect(Ctl::DataDir);
    check(
        data.is_some_and(|d| d.1 >= lay.rect(Ctl::Slider).unwrap().1 + lay.rect(Ctl::Slider).unwrap().3 && lay.rect(Ctl::DownloadDir).unwrap().1 >= lay.note_data.1 + lay.note_data.3),
        "切到磁盘模式：数据目录在滑块下面，一句说明，再下面才是下载目录",
    );
    check(
        (card_h(1) - memory_card - 54.0).abs() < 0.5 && (lay.rect(Ctl::DownloadDir).unwrap().1 - memory_download - 54.0).abs() < 0.5 && (lay.cards[2].1 - memory_next - 54.0).abs() < 0.5,
        "卡片长高 54，下面的各行下移 54，再往下的卡片跟着下移",
    );
    check_inside("磁盘模式");
    sp::select(Ctl::Cache, 0);
    support::run_for(40);

    // ---- 7. 站点列表：录入到超过 5 行 ----
    // 基准：兼容站点 1 行时，它所在卡片的高度、下面那张卡片和下方说明的位置
    let (ua_card0, ad_top0, note0) = (card_h(2), layout().cards[3].1, layout().note_ua.1);
    sp::set_sites(UA, &[]);
    let (mut grows, mut last) = (true, layout().rect(Ctl::UaSites).unwrap().3);
    for i in 0..14 {
        sp::type_sites(UA, &format!("Site{i}.Example.com/Path "));
        let h = layout().rect(Ctl::UaSites).unwrap().3;
        grows &= h >= last && h <= 96.0;
        last = h;
    }
    check(grows, format!("连着录入 14 个：高度只增、封顶在 5 行（最后 {last}）"));
    check((last - 96.0).abs() < 0.5 && sp::sites(UA).len() == 14, "14 个标签排成 5 行，96 高");
    sp::type_sites(UA, "site0.example.com");
    check(sp::sites(UA).len() == 14, "已有的站点（大小写不同）不重复加");
    let sites = sp::sites(UA);
    let clean = sites.iter().all(|s| *s == s.to_lowercase() && !s.contains(['/', ':']));
    check(clean && sp::site_input(UA).is_empty(), "录进来的网址只留域名、转小写；提交后输入处清空");
    check(sp::first_row(UA) > 0, "内容比看得下的多：跟着输入处滚到末尾");
    let lay = layout();
    let moved = (lay.note_ua.1 - note0 - 72.0).abs() < 0.5 && (lay.cards[3].1 - ad_top0 - 72.0).abs() < 0.5 && (card_h(2) - ua_card0 - 72.0).abs() < 0.5;
    check(moved, "编辑框下方的说明、后面的卡片下移 72，所在卡片变高 72");
    // 不像域名的文字不加，留在输入处让人改
    sp::type_sites(UA, "不是域名");
    check(sp::sites(UA).len() == 14 && sp::site_input(UA) == "不是域名", "不像域名的文字不加，留在输入处");
    // 粘贴一串：各种分隔符都认
    sp::set_sites(WL, &[]);
    sp::type_sites(WL, "A.COM, b.com；https://AtCoder.jp/contests?lang=ja");
    check(sp::sites(WL) == ["a.com", "b.com", "atcoder.jp"] && sp::site_input(WL).is_empty(), "粘贴一串：空格 / 逗号 / 分号都认，网址只留域名，输入处清空");
    check(sp::backspace_sites(WL) && sp::sites(WL) == ["a.com", "b.com"], "输入处空着时按退格：删最后一个");
    sp::type_raw(WL, "x");
    check(!sp::backspace_sites(WL) && sp::sites(WL).len() == 2, "输入处有字：退格不归这里管，留给编辑控件删字符");
    sp::set_sites(WL, &["a.com", "b.com", "c.com", "d.com"]);
    // 「×」：悬停、点一下删掉（先把列表滚进可视区）
    scroll_into_view(Ctl::Whitelist);
    let spot = sp::close_spot(WL, 1);
    if let Some((x, y)) = spot {
        ov::move_to(x, y);
    }
    check(sp::hover_sites(WL) == Some(1), "移到第二个标签的「×」上：悬停");
    click_at(spot, "×");
    check(sp::sites(WL) == ["a.com", "c.com", "d.com"] && sp::hover_sites(WL).is_none(), "点「×」：那一个删掉，悬停清了");
    scroll_to_top();
    // 删到只剩 3 个短标签：缩回 1 行，下方内容回到原位
    sp::set_sites(UA, &["a.com", "b.com", "c.com"]);
    let lay = layout();
    check((lay.rect(Ctl::UaSites).unwrap().3 - 24.0).abs() < 0.5 && (card_h(2) - ua_card0).abs() < 0.5, "删到 3 个短标签后缩回 1 行");
    check((lay.cards[3].1 - ad_top0).abs() < 0.5 && (lay.note_ua.1 - note0).abs() < 0.5, "缩回后下方内容回到原位");
    // 白名单放 14 个：封顶 5 行，在框内滚动，表单不动
    let many: Vec<&str> = (0..14).map(|i| &*Box::leak(format!("site{i}.example.com").into_boxed_str())).collect();
    sp::set_sites(WL, &many);
    check((layout().rect(Ctl::Whitelist).unwrap().3 - 96.0).abs() < 0.5 && sp::first_row(WL) == 0, "14 个标签封顶在 5 行，从头显示");
    let list = sp::center_of(Ctl::Whitelist);
    if let Some((x, y)) = list {
        ov::wheel(x, y, -120);
    }
    support::run_for(40);
    check(sp::first_row(WL) == 1 && sp::scroll_offset() == 0.0, "滚轮在放不下的站点列表上：滚的是它，不是表单");
    if let Some((x, y)) = list {
        ov::wheel(x, y, 120);
    }
    support::run_for(40);
    check(sp::first_row(WL) == 0, "往上滚：回到第一行");

    // ---- 8. 滚出滚动区的输入控件藏起来 ----
    sp::set_sites(UA, &["a.com"]);
    sp::set_sites(WL, &["x.com"]);
    let (view, subs) = (layout().view.3, layout().rect(Ctl::AdblockSubs).unwrap());
    check(sp::field_shown(Ctl::Homepage) && sp::field_shown(Ctl::DownloadDir), "在滚动区里的输入控件显示着");
    check(!sp::field_shown(Ctl::UaCustom), "没选「自定义版本」：版本号输入框不显示");
    if subs.1 >= view {
        check(!sp::field_shown(Ctl::AdblockSubs), format!("滚动区只有 {view} 高：「规则订阅」的输入框整个在下面，先不显示"));
    } else {
        check(sp::field_shown(Ctl::AdblockSubs), "「规则订阅」的输入框在滚动区里：显示着");
    }
    let spot = sp::center_of(Ctl::Engine).expect("搜索引擎下拉的位置");
    scroll_to_end();
    let lay = layout();
    check((sp::scroll_offset() - (lay.content_h - lay.view.3)).abs() < 0.5, format!("滚轮一路向下：滚到底（{}）", sp::scroll_offset() as i32));
    let shown = !sp::field_shown(Ctl::Homepage) && !sp::field_shown(Ctl::DownloadDir) && !sp::field_shown(Ctl::AdblockSubs);
    check(shown, "滚到底：卷出滚动区上方的输入控件都藏起来");
    // 往回滚一点：「规则订阅」的输入框滚进可视区，子窗口重新显示
    for _ in 0..6 {
        ov::wheel(spot.0, spot.1, 120);
    }
    support::run_for(60);
    check(sp::field_shown(Ctl::AdblockSubs), "往回滚：「规则订阅」的输入控件重新显示");
    for _ in 0..12 {
        ov::wheel(spot.0, spot.1, 120);
    }
    support::run_for(60);
    check(sp::scroll_offset() == 0.0 && sp::field_shown(Ctl::Homepage), "滚回顶部：输入控件重新显示");

    // 拖滚动条：拖动中每移动一下都重新排版（输入控件是子窗口，得跟着重摆）。
    // 再滚到底、把窗口拉高到内容不用滚：滚动位置收回范围——排版变了，这一步就真的「变了」
    match sp::thumb() {
        Some((tx, ty, tw, _)) => {
            let (x, y) = (tx + tw / 2.0, ty + 12.0);
            ov::drag(x, y, x, y + 40.0);
            support::run_for(60);
            let dragged = sp::scroll_offset();
            check(dragged > 0.0, format!("拖滚动条：表单跟着滚（{}）", dragged as i32));
            scroll_to_end();
            let bottom = sp::scroll_offset();
            check(bottom > dragged, format!("再滚到底（{bottom}）"));
            // 窗口拉高（要 1100；屏幕不够高时系统只给到整个虚拟桌面那么高，显示缩放 125% 时就是这样）：
            // 能看见的多了，滚动位置得收回范围。
            // 以前这一步会崩：收回范围时重新排版，排版里又去借滚动状态，而这时它还被借着
            let before = sp::layout().map_or(0.0, |lay| lay.view.3);
            ui::resize(1200.0, 1100.0);
            support::wait(5_000, "窗口拉高了", || sp::layout().is_some_and(|lay| lay.view.3 > before + 10.0));
            let lifted = sp::scroll_offset();
            check(lifted < bottom && lifted > 0.0, format!("滚动位置收回范围（{bottom} → {lifted}）"));
            check(sp::field_shown(Ctl::AdblockSubs), "收回之后重摆过：滚进来的输入控件显示着");
            ui::resize(1200.0, 800.0);
            support::wait(5_000, "窗口缩回来", || sp::layout().is_some_and(|lay| lay.view.3 <= before + 0.5));
            check(sp::thumb().is_some() && sp::scroll_offset() == lifted, "窗口缩回来：又能滚了，位置不变");
            scroll_to_top();
            check(sp::scroll_offset() == 0.0 && sp::field_shown(Ctl::Homepage), "回到顶部，后面照旧");
        }
        None => {
            check(false, "内容比滚动区高，应该有滚动条");
        }
    }

    // ---- 9. 保存：写进设置，马上生效 ----
    let before = shell::testing::prefs();
    sp::toggle(Ctl::AutoSwitch);
    sp::toggle(Ctl::HistoryEnabled);
    sp::select(Ctl::Engine, 1);
    sp::select(Ctl::Cache, 1);
    sp::select(Ctl::Ua, 3);
    sp::drag_slider(0.6);
    support::run_for(40);
    sp::set_field(Ctl::Homepage, "https://example.com/home");
    sp::set_field(Ctl::DownloadDir, &root.join("不存在的目录").to_string_lossy());
    sp::set_sites(UA, &["AtCoder.jp", "*.github.com/x"]);
    sp::set_sites(WL, &["a.com", "b.com", "A.COM"]);
    let quota = sp::quota_mb();
    click(Ctl::Save, "保存");
    let after = shell::testing::prefs();
    check(shell::testing::drawer().is_none(), "点「保存」：抽屉关了");
    check(after.auto_switch_new_tab && after.search_engine == "baidu" && after.cache_backend == "disk" && after.ua_preset == "system", "复选框、下拉写进了设置");
    check(after.homepage == "https://example.com/home" && after.download_dir == before.download_dir, "主页写进了设置；下载目录不是已有的目录，原来的不变");
    check(after.ua_system_sites == "atcoder.jp *.github.com" && after.clear_whitelist == "a.com b.com", "两个站点列表规范化、去重后写进设置");
    check(quota == 2048 && after.cache_quota_mb == quota, format!("磁盘缓存大小写进了设置：{} MB", after.cache_quota_mb));
    check(lite_core::prefs::Prefs::load().homepage == after.homepage, "设置写进了盘");
    // 「记录浏览历史」关掉马上生效：往历史库里写不进去
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    shell::testing::add_history("https://a.example/", "A", now);
    check(!after.history_enabled && shell::testing::history_count() == 0, "「记录浏览历史」关掉：马上不记了");
    open();
    let shown = sp::form().auto_switch && sp::form().engine == 1 && sp::field_text(Ctl::Homepage) == after.homepage && sp::sites(WL) == ["a.com", "b.com"];
    check(shown, "再打开：表单里是刚保存的值");
    // 重新打开历史：库接上，又能记了
    sp::toggle(Ctl::HistoryEnabled);
    click(Ctl::Save, "保存");
    shell::testing::add_history("https://b.example/", "B", now);
    check(shell::testing::prefs().history_enabled && shell::testing::history_count() == 1, "「记录浏览历史」打开：库接上，又能记了");

    // ---- 10. 取消：改动不写进设置 ----
    let saved = shell::testing::prefs();
    sp::toggle(Ctl::AskDownload);
    sp::set_field(Ctl::Homepage, "https://changed.example/");
    click(Ctl::Cancel, "取消");
    let kept = shell::testing::drawer().is_none() && !shell::testing::prefs().ask_download_path && shell::testing::prefs().homepage == saved.homepage;
    check(kept, "点「取消」：抽屉关了，设置没动");
    open();
    check(!sp::form().ask_download && sp::field_text(Ctl::Homepage) == saved.homepage, "再打开：没保存的改动不在了");
    sp::toggle(Ctl::AskDownload);
    close();
    open();
    check(!sp::form().ask_download, "关掉抽屉再打开：没保存的改动不在了");

    // ---- 11. 回车保存、Esc 取消 ----
    sp::toggle(Ctl::NewTabLinks);
    ov::key(VK_RETURN);
    support::run_for(80);
    check(shell::testing::drawer().is_none() && !shell::testing::prefs().new_tab_links, "回车：保存并关抽屉");
    open();
    sp::toggle(Ctl::NewTabLinks);
    ov::key(VK_ESCAPE);
    support::run_for(80);
    check(shell::testing::drawer().is_none() && !shell::testing::prefs().new_tab_links, "Esc：关抽屉，不保存");

    // ---- 11b. 数据目录：留空是默认目录；填了的要建得出来、写得了才存，存不上的在状态提示里说 ----
    // 启动时目录用不了的退回、设置里那一行的警告，见 examples/data_dir.rs
    let (data_dir, bad_path) = (root.join("新数据目录").join("页面数据"), root.join("是个文件"));
    std::fs::write(&bad_path, b"x").expect("建一个文件");
    let (data_text, bad_text) = (data_dir.to_string_lossy().to_string(), bad_path.to_string_lossy().to_string());
    open();
    check(layout().rect(Ctl::DataDir).is_some() && sp::field_shown(Ctl::DataDir), "磁盘模式（9 里存的）：有「数据目录」一行");
    check(sp::field_text(Ctl::DataDir) == "" && sp::data_placeholder() == format!("默认：{}", lite_core::paths::cache_dir().display()), "没设过：输入框空着，提示里是默认目录");
    check(sp::data_note().is_some_and(|n| n.contains("不搬过来")), format!("下面一句说明（{:?}）", sp::data_note()));
    sp::auto_pick(Some(&download_text));
    click(Ctl::DataBrowse, "数据目录的浏览");
    check(sp::field_text(Ctl::DataDir) == download_text, "点「浏览…」：选中的目录写进输入框");
    // 直接填一个还没有的目录：存的时候建出来
    sp::set_field(Ctl::DataDir, &format!(" \"{}\" ", data_text));
    click(Ctl::Save, "保存");
    check(shell::testing::prefs().engine_data_dir == data_text && data_dir.is_dir(), "填的目录还没有（还带着粘贴来的一对引号）：建出来，去掉引号存进设置");
    check(lite_core::prefs::Prefs::load().engine_data_dir == data_text, "写进了盘");
    // 填的是个文件：不存，原来是啥还是啥，状态提示里说原因
    open();
    sp::set_field(Ctl::DataDir, &bad_text);
    click(Ctl::Save, "保存");
    let status = shell::status().unwrap_or_default();
    check(shell::testing::prefs().engine_data_dir == data_text, "数据目录是个文件：设置里的没变");
    check(status.contains("数据目录") && status.contains("没有改"), format!("状态提示说了没存上：{status}"));
    // 设着的目录这会儿用不了、又没改它：照旧留着，不提（那块盘只是没插着，不能把存的目录弄丢）
    shell::set_status("上一条提示换掉");
    shell::testing::set_pref(|p| p.engine_data_dir = bad_text.clone());
    open();
    check(sp::field_text(Ctl::DataDir) == bad_text, "输入框里是设置里写的目录（哪怕它现在用不了）");
    click(Ctl::Save, "保存");
    check(shell::testing::prefs().engine_data_dir == bad_text && !shell::status().unwrap_or_default().contains("数据目录"), "没改动的不再验：原样留着，不提");
    // 留空：回到默认目录
    open();
    sp::set_field(Ctl::DataDir, "   ");
    click(Ctl::Save, "保存");
    check(shell::testing::prefs().engine_data_dir.is_empty() && lite_core::prefs::Prefs::load().engine_data_dir.is_empty(), "留空：回到默认目录，写进了盘");
    let _ = std::fs::remove_dir_all(&data_dir);

    // ---- 12. 更新规则：从回环地址上的服务器下载 ----
    open();
    check(sp::adblock_status() == "未加载", "还没更新过：状态是「未加载」");
    scroll_into_view(Ctl::AdblockUpdate);
    click(Ctl::AdblockUpdate, "更新规则");
    support::wait(20_000, "规则下载完", || sp::adblock_status() != "正在更新规则…");
    let status = sp::adblock_status();
    check(status.starts_with("已加载 3 条 · "), format!("状态行：{status}"));
    let stored = std::fs::read_to_string(lite_core::paths::config_dir().join("adblock").join("sub-0.txt"));
    check(stored.is_ok_and(|t| t.starts_with("! Title: lite selftest")), "订阅存进了配置目录");

    // ---- 12b. 更新出错：状态行是「⚠ 地址：原因」，在卡片里折行，卡片跟着长高 ----
    // 以前照直画成一行，地址连着原因冲出卡片的右缘。订阅地址换成一个没人听的回环端口：一连就被拒
    let closed = {
        let probe = TcpListener::bind("127.0.0.1:0").expect("再绑一个回环端口");
        probe.local_addr().expect("端口").port()
    };
    let dead = format!("http://127.0.0.1:{closed}/a-deliberately-long-subscription-address.example.com/rules.txt");
    let (plain, below, content_h0, input_y0) = (card_h(3), layout().cards[4].1, layout().content_h, sp::site_input_rect(WL).map(|r| r.1));
    sp::set_field(Ctl::AdblockSubs, &dead);
    scroll_into_view(Ctl::AdblockUpdate);
    click(Ctl::AdblockUpdate, "更新规则");
    support::wait(20_000, "出错的结果回来", || sp::adblock_status().starts_with('⚠'));
    let lay = layout();
    let lines = sp::status_lines().expect("抽屉开着");
    check(lines.len() >= 2 && lay.status_lines == lines.len(), format!("出错的状态一行放不下：折成 {} 行", lines.len()));
    check(
        lines.iter().all(|(_, w)| *w <= lay.status_ad.2 + 0.5),
        format!(
            "每一行都在卡片的宽度之内（最宽的一行 {:.0}，卡片里 {:.0}）",
            lines.iter().map(|(_, w)| *w).fold(0.0, f32::max),
            lay.status_ad.2
        ),
    );
    let card = lay.cards[3];
    check(
        (lay.status_ad.0 - card.0 - 14.0).abs() < 0.5 && (card.0 + card.2 - 14.0 - lay.status_ad.0 - lay.status_ad.2).abs() < 0.5,
        "状态行左右贴着卡片里的留白",
    );
    let grown = 18.0 * (lines.len() - 1) as f32;
    check(
        (card_h(3) - plain - grown).abs() < 0.5 && (lay.status_ad.3 - 20.0 - grown).abs() < 0.5,
        format!("多出来的 {} 行把广告过滤卡片撑高了 {:.0}", lines.len() - 1, grown),
    );
    check(
        (lay.cards[4].1 - below - grown).abs() < 0.5 && (lay.content_h - content_h0 - grown).abs() < 0.5,
        "下面的卡片、表单总高跟着下移",
    );
    check((lay.note_ad.1 - lay.status_ad.1 - lay.status_ad.3 - 2.0).abs() < 0.5, "说明文字还紧跟在状态行下面");
    check_inside("状态行折成两行");
    // 更新在后台线程里跑，结果回来靠轮询发现：发现了整张表单重排，白名单的输入控件（子窗口）跟着挪
    let in_place = |grown: f32| match (input_y0, sp::site_input_rect(WL), sp::site_input_spot(WL)) {
        (Some(before), Some(actual), Some(drawn)) => {
            (actual.1 - before - grown).abs() < 0.6 && (actual.1 - drawn.1).abs() < 0.6 && (actual.0 - drawn.0).abs() < 0.6
        }
        _ => false,
    };
    support::wait(3_000, "轮询到状态行变了、重排了", || in_place(grown));
    check(in_place(grown), "状态行长高之后：下面的输入控件挪到了新画出来的位置");
    // 滚到底，广告过滤卡片露在滚动区里，存一张图（滚轮落在滚动区的正中）
    let (bx, by, bw, bh) = body;
    let spot = (bx + bw / 2.0, by + bh / 2.0);
    for _ in 0..16 {
        ov::wheel(spot.0, spot.1, -120);
    }
    support::run_for(80);
    snap("settings-status-error");
    // 滚回顶部：下面的比较是和出错前（那时在顶部）同一个滚动位置上比
    for _ in 0..16 {
        ov::wheel(spot.0, spot.1, 120);
    }
    support::run_for(80);
    // 换回能下载的地址再更新一次：状态回到一行，卡片缩回原高
    sp::set_field(Ctl::AdblockSubs, &rules_url);
    scroll_into_view(Ctl::AdblockUpdate);
    click(Ctl::AdblockUpdate, "更新规则");
    support::wait(20_000, "规则重新下载完", || sp::adblock_status().starts_with("已加载 3 条"));
    let lay = layout();
    check(
        lay.status_lines == 1 && (card_h(3) - plain).abs() < 0.5 && (lay.cards[4].1 - below).abs() < 0.5 && (lay.content_h - content_h0).abs() < 0.5,
        "改回能下载的地址：状态回到一行，卡片缩回原高",
    );
    support::wait(3_000, "缩回之后重排了", || in_place(0.0));
    check(in_place(0.0), "缩回之后：下面的输入控件回到原来的位置");
    for _ in 0..16 {
        ov::wheel(spot.0, spot.1, -120);
    }
    support::run_for(80);
    snap("settings-status-ok");

    // ---- 13. 规则生效走的是真实路径：磁盘上的规则 → 后台线程编译 → 装进引擎 → 通知主线程 → 各个标签挂上 ----
    // （拦截自检里规则是直接装进引擎的，这条路只有设置这边会走。过滤默认开着，所以第 12 步更新完，
    //   引擎里就该有规则、当前标签上就该挂着过滤器）
    let site = support::site(&[(
        "/page",
        "<!doctype html><html><head><meta charset='utf-8'><title>adp</title></head><body>\
         <div id='b' class='ad-banner'>banner</div><div id='r' class='ad-banner-300x250'>real</div><script>\
         window.probe = (id) => Promise.resolve(getComputedStyle(document.getElementById(id)).display);\
         </script></body></html>",
    )]);
    // 测试的那份小规则藏 .ad-banner（#b）；随包带的真实订阅里通用隐藏的是 .ad-banner-300x250（#r）
    let url = format!("{site}/page");
    // 打开这个页面，问一句某个元素的 display（页面把答案写进标题）
    let open_page = |want: &str, what: &str| {
        ui::set_address_text(&url);
        ui::address_key(VK_RETURN);
        support::wait(15_000, "页面加载完", || shell::testing::current().is_some_and(|c| c.url == url && !c.loading));
        support::wait(10_000, "页面的标题到达", || shell::testing::current().is_some_and(|c| c.title == "adp"));
        shell::testing::execute("probe('b').then((r) => document.title = r)");
        support::wait(10_000, "页面报来结果", || shell::testing::current().is_some_and(|c| c.title != "adp"));
        let title = shell::testing::current().map(|c| c.title).unwrap_or_default();
        check(title == want, format!("{what}：.ad-banner 的 display 是 {title}（要 {want}）"));
    };
    support::wait(10_000, "更新完的规则编译好、装进了引擎", || adblock::testing::active());
    support::wait(5_000, "当前标签挂上了过滤器", || shell::testing::adblock_on());
    check(shell::testing::prefs().adblock_enabled, "过滤的开关开着（默认值）");
    let (script, image) = (adblock::Kind::Script, adblock::Kind::Image);
    check(adblock::should_block("https://ads.example.com/x.js", None, script), "装进去的规则能用：||ads.example.com^ 拦得住");
    check(adblock::should_block("https://cdn.example.com/track.example.com/t.gif", None, image), "不带选项的规则拦得住（track.example.com）");
    check(!adblock::should_block("https://example.com/", None, script), "不相干的地址不拦");
    adblock::testing::logging(true);
    open_page("none", "更新规则之后");
    let asked = adblock::testing::take_requests();
    check(asked.iter().any(|(u, _, _)| u == &url), format!("页面的请求都来问过引擎（过滤器挂在这个标签上；问了 {} 条）", asked.len()));

    // 关掉：抽屉从第 12 步起一直开着（toggle 是开↔关，别再开一次）
    check(shell::testing::drawer() == Some(Drawer::Settings), "设置抽屉还开着");
    sp::toggle(Ctl::AdblockEnabled);
    click(Ctl::Save, "保存");
    support::wait(10_000, "规则从引擎里撤了", || !adblock::testing::active());
    support::wait(5_000, "当前标签的过滤器撤了", || !shell::testing::adblock_on());
    check(!shell::testing::prefs().adblock_enabled, "开关写进了设置：关");
    open_page("block", "关掉过滤");

    // 第一次启动：没有缓存，拿随包带的四份规则（真实的那四份订阅）起头。编译完成之前网络页面先不放行，
    // 不然刚启动打开的页面会漏掉广告
    std::fs::remove_file(lite_core::paths::config_dir().join("adblock").join("sub-0.txt")).expect("删掉测试用的那份缓存");
    adblock::testing::bundled(true);
    shell::testing::set_pref(|p| p.adblock_enabled = true);
    shell_windows::adblock::init();
    check(adblock::testing::should_defer("https://example.com/"), "规则在编译：网络页面先等一等");
    check(!adblock::testing::should_defer("about:start") && !adblock::testing::should_defer("data:text/html,x"), "内部页不用等");
    // 这会儿打开一个页面：地址先摆出来，页面本身等规则
    ui::set_address_text(&url);
    ui::address_key(VK_RETURN);
    check(shell::testing::current().is_some_and(|c| c.url == url && !c.loading), "暂缓的加载：地址栏显示这个地址，标签不转圈");
    support::wait(60_000, "随包带的规则编译好", || adblock::testing::active() && shell::testing::adblock_on());
    check(!adblock::testing::should_defer("https://example.com/"), "规则就绪：不用等了");
    let status = sp::adblock_status();
    let count: usize = status.split(char::is_whitespace).nth(1).and_then(|w| w.parse().ok()).unwrap_or(0);
    check(status.starts_with("已加载") && count > 100_000, format!("状态行：{status}"));
    let stored = (0..4).filter(|i| lite_core::paths::config_dir().join("adblock").join(format!("sub-{i}.txt")).is_file()).count();
    check(stored == 4, "四份订阅存进了配置目录，当成上次下载好的那一份");
    support::wait(15_000, "等着规则的那次加载自己补上了", || shell::testing::current().is_some_and(|c| c.title == "adp"));
    shell::testing::execute("probe('r').then((r) => document.title = r)");
    support::wait(10_000, "页面报来结果", || shell::testing::current().is_some_and(|c| c.title != "adp"));
    let title = shell::testing::current().map(|c| c.title).unwrap_or_default();
    check(title == "none", format!("第一次启动打开的页面：.ad-banner-300x250 的 display 是 {title}（要 none）"));

    // ---- 13b. 广告过滤的类型开关和白名单走界面：滚到广告过滤卡底部，点复选框、填白名单、保存 ----
    open();
    scroll_into_view(Ctl::AdblockTypeImage);
    check(sp::form().adblock_types.is_all(), "默认所有过滤类型都勾着");
    check(click(Ctl::AdblockTypeImage, "取消「图片」"), "点得到「图片」复选框");
    check(!sp::form().adblock_types.image, "点「图片」：取消了");
    sp::set_adblock_whitelist(&["bilibili.com"]);
    click(Ctl::Save, "保存广告过滤类型和白名单");
    let prefs = shell::testing::prefs();
    check(!prefs.adblock_types.image && prefs.adblock_whitelist == "bilibili.com", "过滤类型和白名单写进了设置");
    check(adblock::testing::active() && shell::testing::adblock_on(), "只改类型 / 白名单：规则还在、过滤器还挂着");
    // 恢复默认
    shell::testing::set_pref(|p| {
        p.adblock_types = lite_core::adblock::FilterTypes::all();
        p.adblock_whitelist.clear();
    });
    shell_windows::adblock::refresh();
    support::run_for(80);

    // ---- 14. 「内存模式加密保存 Cookie」的开关走界面：关掉并保存 → 备份删掉；打开并保存 → 马上写一份 ----
    let file = shell_windows::cookies::testing::path();
    std::fs::write(&file, b"LITE1 placeholder").expect("先造一份备份");
    open();
    sp::select(Ctl::Cache, 0);
    check(sp::form().persist_cookies, "默认开着：表单里的复选框是勾上的");
    sp::toggle(Ctl::PersistCookies);
    click(Ctl::Save, "保存");
    check(!shell::testing::prefs().persist_cookies && !file.exists(), "关掉开关并保存：磁盘上的备份删了");
    open();
    check(!sp::form().persist_cookies, "再打开：复选框没勾");
    sp::toggle(Ctl::PersistCookies);
    click(Ctl::Save, "保存");
    let written = shell_windows::cookies::testing::file();
    check(
        shell::testing::prefs().persist_cookies && written.as_deref().is_some_and(|bytes| bytes.starts_with(b"LITE1")),
        "打开开关并保存：马上写了一份备份（是加密格式）",
    );

    // ---- 14b. 「内存模式加密保存 localStorage」的开关走界面：关掉并保存 → 常规域的快照删掉，清理白名单里的留着 ----
    shell::testing::set_pref(|p| p.persist_localstorage = true);
    shell_windows::localstore::save_snapshot("http://regular.example", "{\"a\":\"1\"}");
    shell_windows::localstore::save_snapshot("http://kept.example", "{\"b\":\"2\"}");
    let snapshot = |origin: &str| shell_windows::localstore::snapshot(origin);
    open();
    check(sp::form().persist_localstorage, "localStorage：默认开着，表单里的复选框是勾上的");
    sp::toggle(Ctl::PersistLocalstorage);
    sp::set_sites(false, &["kept.example"]);
    click(Ctl::Save, "保存");
    let prefs = shell::testing::prefs();
    check(
        !prefs.persist_localstorage && prefs.clear_whitelist == "kept.example",
        "localStorage：开关和清理白名单写进了设置",
    );
    check(
        snapshot("http://regular.example").is_none() && snapshot("http://kept.example").is_some(),
        "关掉开关并保存：常规域的快照删了，清理白名单里的留着",
    );
    open();
    check(!sp::form().persist_localstorage, "再打开：复选框没勾");
    sp::toggle(Ctl::PersistLocalstorage);
    sp::set_sites(false, &[""]);
    click(Ctl::Save, "保存");
    let prefs = shell::testing::prefs();
    check(prefs.persist_localstorage && prefs.clear_whitelist.is_empty(), "打开开关并保存：写进了设置");

    // ---- 15. 历史黑名单：界面、保存时清已有历史、Cookie 可保留也可一并清掉 ----
    shell::testing::set_pref(|p| p.history_enabled = true);
    let _ = shell::with_shell(|sh| sh.set_history_enabled(true));
    shell::testing::add_history("https://127.0.0.1/secret", "secret", now);
    shell::testing::add_history("https://localhost/keep", "keep", now);
    // 两个域名各放一个 Cookie：黑名单只应清自己那个域名的
    ui::set_address_text(&url);
    ui::address_key(VK_RETURN);
    support::wait(15_000, "黑名单测试页（127）加载完", || shell::testing::current().is_some_and(|c| c.url == url && !c.loading));
    shell::testing::execute("document.cookie = 'bl_probe=1; path=/'");
    let localhost_url = url.replace("127.0.0.1", "localhost");
    ui::set_address_text(&localhost_url);
    ui::address_key(VK_RETURN);
    support::wait(15_000, "黑名单测试页（localhost）加载完", || {
        shell::testing::current().is_some_and(|c| c.url == localhost_url && !c.loading)
    });
    shell::testing::execute("document.cookie = 'keep_probe=1; path=/'");
    support::wait(5_000, "两个 Cookie 都进了引擎", || {
        shell_windows::cookies::testing::snapshot().is_some_and(|cookies| {
            cookies.iter().any(|c| c.starts_with("bl_probe=")) && cookies.iter().any(|c| c.starts_with("keep_probe="))
        })
    });

    open();
    let lay = layout();
    check(lay.rect(Ctl::Blacklist).is_some() && lay.rect(Ctl::BlacklistKeep).is_some(), "设置里有历史黑名单列表和「保留 Cookie」");
    check(
        lay.note_bl.1 + lay.note_bl.3 <= lay.cards[4].1 + lay.cards[4].3 - 14.0 + 0.5,
        "黑名单的说明也收在隐私卡里，没有顶出卡片",
    );
    sp::set_blacklist(&["127.0.0.1"]);
    click(Ctl::Save, "保存黑名单（不保留 Cookie）");
    let prefs = shell::testing::prefs();
    check(prefs.blacklist == "127.0.0.1" && !prefs.blacklist_keep_cookies, "黑名单和保留开关写进了设置");
    let entries = shell::history_entries("").expect("历史库开着");
    check(
        !entries.iter().any(|e| e.url.contains("127.0.0.1")) && entries.iter().any(|e| e.url.contains("localhost")),
        "保存黑名单：已有的该站历史删掉，其它站点保留",
    );
    support::wait(5_000, "黑名单域名的 Cookie 清掉", || {
        shell_windows::cookies::testing::snapshot().is_some_and(|cookies| !cookies.iter().any(|c| c.starts_with("bl_probe=")))
    });
    let cookies = shell_windows::cookies::testing::snapshot().unwrap_or_default();
    check(
        !cookies.iter().any(|c| c.starts_with("bl_probe=")) && cookies.iter().any(|c| c.starts_with("keep_probe=")),
        "不保留 Cookie：只清黑名单域名，localhost 的还在",
    );

    // 保留 Cookie：历史照删，Cookie 不动。回到 127 也顺带验证黑名单生效期间不记历史
    ui::set_address_text(&url);
    ui::address_key(VK_RETURN);
    support::wait(15_000, "回到 127 测试页", || shell::testing::current().is_some_and(|c| c.url == url && !c.loading));
    shell::testing::execute("document.cookie = 'bl_probe=2; path=/'");
    open();
    check(sp::blacklist() == ["127.0.0.1"], "再打开设置：黑名单列表是刚保存的值");
    // 「保留黑名单域名的 Cookie」在隐私卡最下面：滚到底，用真实鼠标点击勾上（不是直接改表单）
    let (bx, by, bw, bh) = body;
    for _ in 0..30 {
        ov::wheel(bx + bw - 10.0, by + bh / 2.0, -120);
    }
    support::run_for(80);
    check(!sp::form().blacklist_keep, "「保留黑名单域名的 Cookie」默认没勾");
    click(Ctl::BlacklistKeep, "点「保留黑名单域名的 Cookie」");
    check(sp::form().blacklist_keep, "点「保留黑名单域名的 Cookie」：勾上了");
    click(Ctl::Save, "保存黑名单（保留 Cookie）");
    check(shell::testing::prefs().blacklist_keep_cookies, "「保留黑名单域名的 Cookie」写进了设置");
    support::run_for(300);
    let cookies = shell_windows::cookies::testing::snapshot().unwrap_or_default();
    check(cookies.iter().any(|c| c.starts_with("bl_probe=2")), "保留 Cookie：黑名单域名的 Cookie 没删");
    check(
        !shell::history_entries("").expect("历史库开着").iter().any(|e| e.url.contains("127.0.0.1")),
        "黑名单生效期间不记历史；保留 Cookie 也会删掉该站已有历史",
    );

    let _ = std::fs::remove_dir_all(&root);
    support::finish();
}
