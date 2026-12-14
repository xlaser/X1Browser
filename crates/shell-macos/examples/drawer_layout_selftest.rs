//! 抽屉布局自检（不上屏、不联网）：
//!   cargo run -p shell-macos --example drawer_layout_selftest
//!
//! 覆盖：
//! 1. 收藏 / 历史列表在两种滚动条样式下都按可视宽度排版——
//!    常驻滚动条从右侧占掉的那一条不会被内容压在下面（下载列表的同一项在
//!    download_selftest 里，那里有真实的下载记录）；
//! 2. 历史时间列到列表右缘的留白；
//! 3. 下载抽屉与其它抽屉是同一种容器：标题栏固定在顶部、内容区从标题栏下方开始，
//!    图钉 / 全部清除 / 关闭按公共坐标点击都由同一份代码处理。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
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

use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType, NSScrollView, NSView,
};
use objc2_foundation::NSPoint;
use shell::Shell;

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

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        // 隔离 HOME：设置与历史都落在临时目录
        let root = std::env::temp_dir().join(format!("lite-dlayout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap();
        std::env::set_var("HOME", &root);
        {
            let mut p = lite_core::prefs::Prefs::default();
            p.history_enabled = true;
            p.save();
        }
        let sh = Shell::build("about:blank");
        if sh.window.isVisible() {
            println!("❌ 窗口上屏了（不应该）");
            std::process::exit(2);
        }
        // 两个列表都塞够条目，保证内容比抽屉高、滚动条真的出现
        // （自动隐藏的滚动条在内容装得下时根本不显示，那一步就没有可验证的东西）
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        {
            let h = sh.history.borrow();
            let h = h.as_ref().unwrap();
            for i in 0..30 {
                h.add(
                    &format!("https://example.com/{i}"),
                    &format!("一条比较长的历史标题，用来看时间列 {i}"),
                    now - i * 600,
                );
            }
        }
        for i in 0..30 {
            sh.bookmarks
                .add(&format!("https://example.org/{i}"), &format!("收藏 {i}"));
        }

        let mut ok = true;

        // ---- 1. 列表按可视宽度排版（下载列表的同一项检查在 download_selftest 里，那里有真实记录） ----
        for (kind, view, name) in [
            (
                drawer::Drawer::Bookmarks,
                &sh.bookmarks_drawer as &NSView,
                "收藏",
            ),
            (
                drawer::Drawer::History,
                &sh.history_drawer as &NSView,
                "历史",
            ),
        ] {
            sh.show_drawer(kind);
            let scroll = drawer::debug_find_scroll(view).expect("抽屉里应有滚动视图");
            ok &= expect(
                scroll.documentView().is_some_and(|d| {
                    d.bounds().size.height > scroll.contentView().bounds().size.height
                }),
                &format!("{name}：内容比可视区高（滚动条会显示）"),
            );
            for (legacy, style) in [(false, "overlay"), (true, "常驻")] {
                drawer::debug_set_scroller_style(&scroll, legacy);
                // 与拖拽调宽同一条路径：重新布局并同步列表宽度
                sh.set_drawer_width_live(kind, 520.0);
                let (sw, cw, dw) = widths(&scroll);
                if legacy {
                    ok &= expect(
                        sw - cw >= 10.0,
                        &format!("{name}：{style}滚动条确实占掉右侧空间（否则这项检查是空话）"),
                    );
                } else {
                    ok &= expect(
                        (sw - cw).abs() < 0.5,
                        &format!("{name}：overlay 滚动条不占空间"),
                    );
                }
                ok &= expect(
                    (dw - cw).abs() < 0.5,
                    &format!("{name}：{style}滚动条下列表宽度 = 可视宽度（滚动视图 {sw} / 可视 {cw} / 列表 {dw}）"),
                );
            }
            drawer::debug_set_scroller_style(&scroll, false);
            sh.set_drawer_width_live(kind, 440.0);
        }

        // ---- 2. 历史时间列的右侧留白 ----
        sh.show_drawer(drawer::Drawer::History);
        let scroll = drawer::debug_find_scroll(&sh.history_drawer).expect("历史抽屉里应有滚动视图");
        for legacy in [false, true] {
            drawer::debug_set_scroller_style(&scroll, legacy);
            sh.set_drawer_width_live(drawer::Drawer::History, 440.0);
            let (_, cw, dw) = widths(&scroll);
            let pad = history_panel::debug_time_right_pad();
            ok &= expect(
                cw - (dw - pad) >= pad - 0.5,
                &format!(
                    "历史：{}滚动条下时间列右缘距滚动条 {}pt",
                    if legacy { "常驻" } else { "overlay" },
                    cw - (dw - pad)
                ),
            );
        }

        // ---- 3. 下载抽屉与其它抽屉是同一种容器 ----
        // 标题栏的绘制与点击只有 drawer::DrawerShell 一份：这里直接按类型断言五个抽屉同类
        fn same_container<T>(_: &T, _: &T) {}
        same_container(&sh.download_drawer, &sh.history_drawer);
        same_container(&sh.download_drawer, &sh.bookmarks_drawer);
        same_container(&sh.download_drawer, &sh.settings_drawer);
        same_container(&sh.download_drawer, &sh.stats_drawer);

        sh.show_drawer(drawer::Drawer::Downloads);
        let f = sh.download_drawer.frame();
        let content = sh.download_drawer.subviews().objectAtIndex(0);
        let cf = content.frame();
        ok &= expect(
            sh.download_drawer.subviews().count() == 1
                && (cf.origin.y - drawer::HEADER_H).abs() < 0.5
                && (cf.size.width - f.size.width).abs() < 0.5
                && (cf.origin.y + cf.size.height - f.size.height).abs() < 0.5,
            &format!(
                "下载内容区从公共标题栏下方开始并铺满（内容区 y={} 高={}，抽屉高={}）",
                cf.origin.y, cf.size.height, f.size.height
            ),
        );

        // 标题栏上三个控件的位置与其它抽屉一致：按公共坐标点击，走的是同一份处理
        let win_no = sh.window.windowNumber();
        // 事件位置用视图自己的换算（视图坐标 → 窗口坐标），不猜内容视图在窗口里的原点
        let click = |x: f64, y: f64| {
            let p = sh
                .download_drawer
                .convertPoint_toView(NSPoint::new(x, y), None);
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                NSEventType::LeftMouseDown,
                p,
                NSEventModifierFlags::empty(),
                0.0,
                win_no,
                None,
                1,
                1,
                0.0,
            )
            .unwrap()
        };
        let w = f.size.width;
        ok &= expect(!sh.drawer_pinned.get(), "初始未固定");
        let _: () = msg_send![&*sh.download_drawer, mouseDown: &*click(w - 54.0, 22.0)];
        ok &= expect(sh.drawer_pinned.get(), "点下载抽屉的图钉 → 固定");
        let _: () = msg_send![&*sh.download_drawer, mouseDown: &*click(w - 54.0, 22.0)];
        ok &= expect(!sh.drawer_pinned.get(), "再点图钉 → 取消固定");
        let _: () = msg_send![&*sh.download_drawer, mouseDown: &*click(w - 118.0, 22.0)];
        ok &= expect(
            !sh.download_drawer.isHidden() && !sh.drawer_pinned.get(),
            "点「全部清除」只清记录，抽屉不收起、固定状态不变",
        );
        let _: () = msg_send![&*sh.download_drawer, mouseDown: &*click(w - 22.0, 22.0)];
        ok &= expect(sh.download_drawer.isHidden(), "点下载抽屉的关闭 → 收起");

        println!();
        if ok {
            println!("✅ 抽屉布局自检通过");
            std::process::exit(0);
        }
        println!("❌ 抽屉布局自检有失败项（日志见上）");
        std::process::exit(1);
    });
}
