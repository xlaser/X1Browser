//! 收藏栏图标与溢出自检（不上屏、不联网）：
//!   cargo run -p shell-macos --example bookmark_overflow_selftest
//!
//! 收藏栏每个按钮是图标 + 文字，宽度按系统按钮量出的内容宽度加左右留白；
//! 放不下的收进右端的「»」。这里核对：
//! 1. 图标到达前后按钮宽度不变（地球与真图标都是 16pt）；
//! 2. 窗口宽度变化后，显示的按钮、「»」的位置与纯函数 layout 的结果一致；
//! 3. 「»」菜单：放不下的收藏各一项，带图标和子菜单；子菜单的动作作用于对应的收藏；
//! 4. 放不下的集合没变时菜单不重建。
//! 图标下载由离线应答接管（两个本机站点各一种颜色的图标）；收藏地址指向本机的临时端口，
//! 打开收藏不产生外部请求。
//!
//! 窗口尺寸变化的重排和菜单动作都挂在 app delegate 上，所以这里装上正式的 delegate
//! （`mac.rs`）；只屏蔽「建主菜单 + 激活应用」那一步，自检不会抢焦点。
//!
//! `LITE_BMBAR_PNG=1` 时另外把收藏栏离屏渲染成 `/tmp/lite-bookmark-bar-*.png`（不上屏），
//! 用来核对图标、文字与「»」的观感。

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
#[path = "../src/mac.rs"]
mod mac;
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

use bookmark_bar::{button_width, layout, MAX_W};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApp, NSAppearance, NSAppearanceNameAqua, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSBezierPath, NSBitmapImageFileType, NSButton, NSColor,
    NSCompositingOperation, NSGraphicsContext, NSImage, NSLineBreakMode,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use shell::Shell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

define_class! {
    /// 自检用的 app delegate：动作与通知处理和正式的完全一样，只是不建主菜单、不激活应用
    #[unsafe(super(mac::LiteAppDelegate))]
    #[thread_kind = MainThreadOnly]
    struct QuietDelegate;

    impl QuietDelegate {
        #[unsafe(method(createApplication:))]
        unsafe fn create_application(&self, _object: Option<&AnyObject>) {}
    }

    unsafe impl NSObjectProtocol for QuietDelegate {}
}

unsafe impl NSApplicationDelegate for QuietDelegate {}

/// 站点 A、B 的图标颜色
const BLUE: [u8; 3] = [0x1A, 0x73, 0xE8];
const GREEN: [u8; 3] = [0x1A, 0xA0, 0x4A];

/// 收藏的标题：长短不一，才看得出按钮宽度是量出来的
const TITLES: [&str; 30] = [
    "知乎",
    "GitHub",
    "哔哩哔哩",
    "Rust 程序设计语言",
    "Hacker News",
    "维基百科",
    "淘宝",
    "YouTube",
    "Stack Overflow",
    "MDN Web Docs",
    "V2EX",
    "豆瓣",
    "微博",
    "淘宝",
    "Google",
    "Bing",
    "知乎日报",
    "少数派",
    "掘金",
    "CSDN",
    "苹果",
    "Microsoft",
    "Amazon",
    "Reddit",
    "X",
    "网易云音乐",
    "QQ 邮箱",
    "百度",
    "Figma",
    "Notion",
];

/// 本机站点：任何路径都回一页 HTML（打开收藏时不产生外部请求）
fn serve(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    if reader.read_line(&mut request)? == 0 {
        return Ok(());
    }
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim_end().is_empty() {
            break;
        }
    }
    let body = b"<!doctype html><html><head><meta charset=\"utf-8\"><title>local</title></head><body>ok</body></html>";
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)
}

fn spawn_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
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
    format!("http://127.0.0.1:{port}")
}

fn pump(seconds: f64) {
    unsafe {
        let rl: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<objc2::runtime::AnyObject> =
            msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*rl, runMode: &*mode, beforeDate: &*until];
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

/// 收藏栏里的收藏按钮，按收藏序号排好（「»」的 tag 是 -1，不算）
fn buttons(sh: &Shell) -> Vec<Retained<NSButton>> {
    let mut out: Vec<(isize, Retained<NSButton>)> = Vec::new();
    for sub in sh.bmbar.subviews().iter() {
        if let Ok(btn) = Retained::downcast::<NSButton>(sub.clone()) {
            if btn.tag() >= 0 {
                out.push((btn.tag(), btn));
            }
        }
    }
    out.sort_by_key(|(tag, _)| *tag);
    out.into_iter().map(|(_, btn)| btn).collect()
}

fn more_button(sh: &Shell) -> Option<Retained<NSButton>> {
    sh.bmbar
        .subviews()
        .iter()
        .filter_map(|sub| {
            Retained::downcast::<NSButton>(sub.clone())
                .ok()
                .filter(|btn| btn.tag() < 0)
        })
        .next()
}

/// 收藏栏现在的状态
struct Bar {
    visible: Vec<usize>,
    hidden: Vec<usize>,
    more_x: Option<f64>,
    more_hidden: bool,
}

fn bar(sh: &Shell) -> Bar {
    let mut visible = Vec::new();
    let mut hidden = Vec::new();
    for btn in buttons(sh) {
        if btn.isHidden() {
            hidden.push(btn.tag() as usize);
        } else {
            visible.push(btn.tag() as usize);
        }
    }
    let more = more_button(sh);
    Bar {
        visible,
        hidden,
        more_x: more.as_ref().map(|m| m.frame().origin.x),
        more_hidden: more.is_none_or(|m| m.isHidden()),
    }
}

/// 实际显示的按钮、「»」是否与纯函数 layout 在当前栏宽下的结果一致
fn layout_mismatch(sh: &Shell) -> Result<(), String> {
    let btns = buttons(sh);
    let widths: Vec<f64> = btns.iter().map(|b| b.frame().size.width).collect();
    let bar_w = sh.bmbar.frame().size.width;
    let lay = layout(&widths, bar_w);
    for (i, btn) in btns.iter().enumerate() {
        match lay.visible.iter().find(|&&(k, _)| k == i) {
            Some(&(_, x)) => {
                if btn.isHidden() {
                    return Err(format!("按钮 {i} 应当显示（栏宽 {bar_w}）"));
                }
                if (btn.frame().origin.x - x).abs() > 0.001 {
                    return Err(format!(
                        "按钮 {i} 在 {}，应在 {x}（栏宽 {bar_w}）",
                        btn.frame().origin.x
                    ));
                }
            }
            None if !btn.isHidden() => return Err(format!("按钮 {i} 应当隐藏（栏宽 {bar_w}）")),
            None => {}
        }
    }
    let more = more_button(sh).ok_or_else(|| "没有「»」按钮".to_string())?;
    match lay.overflow_x {
        None if !more.isHidden() => return Err("全部放得下时「»」应当隐藏".into()),
        None => {}
        Some(x) => {
            if more.isHidden() {
                return Err(format!("有放不下的收藏时「»」应当显示（栏宽 {bar_w}）"));
            }
            if (more.frame().origin.x - x).abs() > 0.001 {
                return Err(format!(
                    "「»」在 {}，应在 {x}（栏宽 {bar_w}）",
                    more.frame().origin.x
                ));
            }
            let right = more.frame().origin.x + more.frame().size.width;
            if right > bar_w - 8.0 + 0.001 {
                return Err(format!("«» 贴到收藏栏右缘（右缘 {right}，栏宽 {bar_w}）"));
            }
        }
    }
    Ok(())
}

/// 改窗口宽度：收藏栏跟着变宽变窄，经 windowDidResize → apply_layout 重排
fn resize(sh: &Rc<Shell>, width: f64) {
    let h = sh
        .window
        .contentRectForFrameRect(sh.window.frame())
        .size
        .height;
    sh.window.setContentSize(NSSize::new(width, h));
    pump(0.15);
    sh.poll_current();
}

/// 把收藏栏从 `x` 起、宽 `width` 的一段离屏渲染成 PNG（不上屏）。
/// 收藏栏自己是透明的（白底和底边线由外层容器画），这里垫上白底再存。
fn write_bar_png(sh: &Shell, x: f64, width: f64, path: &str) {
    unsafe {
        let h = sh.bmbar.frame().size.height;
        let full_w = sh.bmbar.frame().size.width;
        #[allow(deprecated)]
        let full = NSImage::initWithSize(NSImage::alloc(), NSSize::new(full_w, h));
        #[allow(deprecated)]
        full.lockFocusFlipped(true);
        NSColor::whiteColor().setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(full_w, h)));
        if let Some(ctx) = NSGraphicsContext::currentContext() {
            sh.bmbar.displayRectIgnoringOpacity_inContext(
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(full_w, h)),
                &ctx,
            );
        }
        // 外层容器在收藏栏下沿画的 1px 分隔线
        NSColor::grayColor().setFill();
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(0.0, h - 1.0),
            NSSize::new(full_w, 1.0),
        ));
        #[allow(deprecated)]
        full.unlockFocus();

        let whole = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, h));
        #[allow(deprecated)]
        let image = NSImage::initWithSize(NSImage::alloc(), whole.size);
        #[allow(deprecated)]
        image.lockFocusFlipped(true);
        // 焦点上下文是翻转的：respectFlipped = true，否则图片上下颠倒
        full.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            whole,
            NSRect::new(NSPoint::new(x, 0.0), whole.size),
            NSCompositingOperation::Copy,
            1.0,
            true,
            None,
        );
        #[allow(deprecated)]
        image.unlockFocus();

        let tiff = image.TIFFRepresentation().expect("TIFF");
        let rep = objc2_app_kit::NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
        let props: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
        let png = rep
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
            .expect("PNG");
        assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
    }
    println!("预览图: {path}");
}

fn same_image(a: Option<Retained<objc2_app_kit::NSImage>>, b: &objc2_app_kit::NSImage) -> bool {
    a.is_some_and(|img| std::ptr::eq(Retained::as_ptr(&img), b))
}

fn expect(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "✓" } else { "❌" });
    ok
}

fn expect_layout(sh: &Shell, what: &str) -> bool {
    match layout_mismatch(sh) {
        Ok(()) => expect(true, what),
        Err(e) => {
            println!("❌ {what}：{e}");
            false
        }
    }
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        // 与正式应用一致：强制浅色外观（否则离屏渲染跟着系统深色走，文字是白的）
        if let Some(aqua) = NSAppearance::appearanceNamed(&NSAppearanceNameAqua) {
            NSApp(mtm).setAppearance(Some(&aqua));
        }

        let root = std::env::temp_dir().join(format!("lite-bm-overflow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut prefs = lite_core::prefs::Prefs::default();
            prefs.cache_backend = "memory".into();
            prefs.adblock_enabled = false;
            prefs.history_enabled = false;
            prefs.persist_cookies = false;
            prefs.new_tab_links = false;
            prefs.bookmark_bar_visible = true;
            prefs.bookmark_bar_auto_hide = false;
            prefs.save();
        }

        // 图标不联网：两个站点各有 /favicon.ico（蓝色、绿色），别的地址都失败
        let a = spawn_server();
        let b = spawn_server();
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logged = requests.clone();
        let icons = vec![(a.clone(), BLUE), (b.clone(), GREEN)];
        favicon::debug_set_offline_fetch(Some(Box::new(move |url| {
            logged.lock().unwrap().push(url.to_string());
            icons
                .iter()
                .find(|(site, _)| url == &format!("{site}/favicon.ico"))
                .map(|(_, rgb)| favicon::debug_solid_png(*rgb))
        })));

        // 装上 delegate 再建壳：按钮目标、窗口尺寸变化的通知都靠它
        let delegate: Retained<QuietDelegate> = msg_send![QuietDelegate::alloc(mtm), init];
        let proto = ProtocolObject::<dyn NSApplicationDelegate>::from_retained(delegate.clone());
        NSApp(mtm).setDelegate(Some(&proto));

        let sh = Shell::build("about:blank");
        if sh.window.isVisible() || NSApp(mtm).isActive() {
            println!("❌ 窗口上屏或应用被激活了（不应该）");
            std::process::exit(2);
        }
        let mut ok = true;

        // 30 条收藏在 A、B 两个站点之间交替，一条标题很长的（A），另加 3 条没有站点的地址（始终是地球）
        for (i, title) in TITLES.iter().enumerate() {
            let site = if i % 2 == 0 { &a } else { &b };
            sh.bookmarks.add(&format!("{site}/{i}"), title);
        }
        sh.bookmarks.add(
            &format!("{a}/long"),
            "这是一个很长很长很长很长很长很长的收藏标题",
        );
        for i in 0..3 {
            sh.bookmarks
                .add(&format!("about:blank#{i}"), &format!("空白页 {i}"));
        }
        let items = sh.bookmarks.all();
        let n = items.len();
        let (long, first_about) = (30, 31);
        let count = |url: &str| {
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|u| u.as_str() == url)
                .count()
        };

        // ---- 1. 图标 + 文字的按钮；此刻图标还没到，全是地球 ----
        resize(&sh, 1200.0);
        sh.refresh_bookmark_bar();
        let globe = tabbar::default_favicon();
        let btns = buttons(&sh);
        ok &= expect(
            btns.len() == n && more_button(&sh).is_some(),
            "每个收藏一个按钮，另有一个「»」",
        );
        ok &= expect(
            btns.iter().all(|b| same_image(b.image(), &globe)),
            "图标到达前：按钮显示地球",
        );
        let widths_before: Vec<f64> = btns.iter().map(|b| b.frame().size.width).collect();
        let sized = btns.iter().zip(&items).all(|(b, item)| {
            let content = b.cell().map_or(0.0, |cell| cell.cellSize().width);
            (b.frame().size.width - button_width(content)).abs() < 0.001
                && b.cell()
                    .is_some_and(|cell| cell.lineBreakMode() == NSLineBreakMode::ByTruncatingTail)
                && b.title().to_string() == item.title.chars().take(20).collect::<String>()
                && b.image()
                    .is_some_and(|img| img.size().width == 16.0 && img.size().height == 16.0)
        });
        ok &= expect(
            sized,
            "按钮宽度 = 图标 + 文字的实测宽度 + 左右留白，图标 16pt",
        );
        ok &= expect(
            widths_before[long] > widths_before[0] && widths_before[long] <= MAX_W,
            "标题越长按钮越宽，最宽不超过上限",
        );
        ok &= expect_layout(&sh, "栏宽 1200：显示的按钮与 layout 一致");
        let visible_1200 = bar(&sh).visible.len();

        // ---- 2. 图标到达：换成真图标，宽度不变 ----
        let ready = wait_until(&sh, 5.0, || {
            favicon::debug_site_state(&format!("{a}/x")) == Some("ready")
                && favicon::debug_site_state(&format!("{b}/x")) == Some("ready")
        });
        ok &= expect(ready, "两个站点的图标都取到了");
        let btns = buttons(&sh);
        ok &= expect(
            btns.iter()
                .zip(&widths_before)
                .all(|(b, w)| (b.frame().size.width - w).abs() < 0.001),
            "图标到达后按钮宽度不变",
        );
        ok &= expect(
            btns.iter()
                .take(first_about)
                .all(|b| b.image().is_some_and(|img| !same_image(Some(img), &globe))),
            "两个站点的按钮换成真图标",
        );
        ok &= expect(
            btns.iter()
                .skip(first_about)
                .all(|b| same_image(b.image(), &globe)),
            "没有站点的地址（about:）仍是地球",
        );
        ok &= expect(
            count(&format!("{a}/favicon.ico")) == 1 && count(&format!("{b}/favicon.ico")) == 1,
            "同一站点的按钮共用一次取图（A 16 个、B 14 个各取一次）",
        );
        let png = std::env::var_os("LITE_BMBAR_PNG").is_some();
        if png {
            write_bar_png(&sh, 0.0, 760.0, "/tmp/lite-bookmark-bar-1200.png");
        }

        // ---- 3. 窗口宽度变化 ----
        resize(&sh, 600.0);
        ok &= expect_layout(&sh, "栏宽 600：放不下的隐藏，「»」出现在右端");
        let s600 = bar(&sh);
        ok &= expect(
            s600.visible.len() < visible_1200 && s600.more_x.is_some() && !s600.more_hidden,
            "变窄后可见按钮变少，「»」显示",
        );
        if png {
            write_bar_png(&sh, 0.0, 600.0, "/tmp/lite-bookmark-bar-600.png");
        }

        // 放不下的集合没变（栏宽挪几格，可见数不变）→ 菜单不重建
        let widths: Vec<f64> = buttons(&sh).iter().map(|b| b.frame().size.width).collect();
        let menu_before = sh.bm_overflow_menu.borrow().clone();
        let same_set = (601..640)
            .map(|w| w as f64)
            .find(|w| layout(&widths, *w).visible.len() == s600.visible.len())
            .expect("总能找到一个可见数不变的宽度");
        resize(&sh, same_set);
        let menu_after = sh.bm_overflow_menu.borrow().clone();
        ok &= expect(
            bar(&sh).hidden == s600.hidden
                && matches!(
                    (menu_before.as_ref(), menu_after.as_ref()),
                    (Some(m), Some(n)) if Retained::as_ptr(m) == Retained::as_ptr(n)
                ),
            "放不下的收藏没变：菜单不重建",
        );

        resize(&sh, 900.0);
        ok &= expect_layout(&sh, "栏宽 900：从「»」里放回来的按钮回到栏上");
        ok &= expect(
            bar(&sh).visible.len() > s600.visible.len(),
            "拉宽后可见按钮变多",
        );
        resize(&sh, 4000.0);
        let wide = bar(&sh);
        ok &= expect(
            wide.visible.len() == n && wide.more_hidden,
            "够宽时全部放下，「»」隐藏",
        );
        if png {
            // 收藏栏末尾：长标题（截到上限宽）和三条没有图标的收藏
            let tail_x = (buttons(&sh)[long].frame().origin.x - 8.0).max(0.0);
            write_bar_png(&sh, tail_x, 460.0, "/tmp/lite-bookmark-bar-tail.png");
        }

        // ---- 4. 「»」菜单 ----
        resize(&sh, 600.0);
        ok &= expect_layout(&sh, "回到栏宽 600：与 layout 一致");
        let s = bar(&sh);
        let app_delegate = NSApp(mtm).delegate();
        let delegate_obj: Option<&AnyObject> = app_delegate.as_ref().map(|d| d.as_ref());
        let delegate_ptr = delegate_obj.map(|d| d as *const AnyObject);
        let mut menu_ok = false;
        if let Some(menu) = sh.bm_overflow_menu.borrow().clone() {
            menu_ok = menu.numberOfItems() as usize == s.hidden.len();
            for (k, &i) in s.hidden.iter().enumerate() {
                let Some(item) = menu.itemAtIndex(k as isize) else {
                    continue;
                };
                menu_ok &= item.title().to_string() == items[i].title;
                menu_ok &= item.image().is_some() && item.tag() == i as isize;
                let Some(sub) = item.submenu() else { continue };
                let titles: Vec<String> = (0..4)
                    .filter_map(|j| sub.itemAtIndex(j))
                    .map(|it| it.title().to_string())
                    .collect();
                menu_ok &= titles == ["打开", "在新标签页打开", "编辑…", "删除"];
                for j in 0..4 {
                    let Some(it) = sub.itemAtIndex(j) else {
                        continue;
                    };
                    menu_ok &= it.tag() == i as isize && it.isEnabled();
                    menu_ok &= it.target().as_ref().map(Retained::as_ptr) == delegate_ptr;
                }
            }
        }
        ok &= expect(
            menu_ok,
            "「»」菜单：放不下的收藏各一项，带图标与子菜单（标题、tag、目标都正确）",
        );

        // 弹出位置：按钮坐标系里的锚点换算到收藏栏，正好是按钮的左下角（菜单往下展开，不盖住按钮）
        let more = more_button(&sh).expect("「»」按钮");
        let anchor = bookmark_bar::menu_anchor(more.bounds(), more.isFlipped());
        let in_bar = more.convertPoint_toView(anchor, Some(&sh.bmbar));
        let f = more.frame();
        ok &= expect(
            (in_bar.x - f.origin.x).abs() < 0.001
                && (in_bar.y - (f.origin.y + f.size.height)).abs() < 0.001,
            "「»」菜单贴着按钮左下角弹出（往下展开）",
        );

        // 先取出来再用：if let 的临时借用会活到整个块结束，而下面的动作要改这个单元格
        let overflow_menu = sh.bm_overflow_menu.borrow().clone();
        let Some(menu) = overflow_menu.filter(|_| !s.hidden.is_empty()) else {
            println!("❌ 没有「»」菜单或没有放不下的收藏");
            std::process::exit(1);
        };
        // 第一项的「在新标签页打开」
        let first = s.hidden[0];
        let sub = menu.itemAtIndex(0).and_then(|item| item.submenu());
        let Some(item) = sub.as_ref().and_then(|sub| sub.itemAtIndex(1)) else {
            println!("❌ 找不到子菜单的「在新标签页打开」");
            std::process::exit(1);
        };
        let sent: bool = NSApp(mtm).sendAction_to_from(
            sel!(liteBookmarkNewTab:),
            item.target().as_deref(),
            Some(&*item),
        );
        ok &= expect(sent, "子菜单的「在新标签页打开」能触发");
        let url = sh.current_tab().map(|t| t.url.borrow().clone());
        ok &= expect(
            url.as_deref() == Some(items[first].url.as_str()),
            "当前标签打开的就是这条收藏",
        );
        // 同一项的「删除」
        let Some(item) = sub.as_ref().and_then(|sub| sub.itemAtIndex(3)) else {
            println!("❌ 找不到子菜单的「删除」");
            std::process::exit(1);
        };
        let _: bool = NSApp(mtm).sendAction_to_from(
            sel!(liteBookmarkDelete:),
            item.target().as_deref(),
            Some(&*item),
        );
        ok &= expect(
            sh.bookmarks.all().len() == n - 1
                && buttons(&sh).len() == n - 1
                && !sh.bookmarks.all().iter().any(|b| b.url == items[first].url),
            "子菜单的「删除」删掉对应的收藏，按钮随之重建",
        );
        ok &= expect_layout(&sh, "删除后收藏栏重新排版");

        println!();
        if ok {
            println!("✅ 收藏栏图标与溢出自检通过");
            std::process::exit(0);
        }
        println!("❌ 收藏栏图标与溢出自检有失败项（日志见上）");
        std::process::exit(1);
    });
}
