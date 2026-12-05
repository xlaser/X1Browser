//! 设置抽屉布局自检（不上屏）：
//!   cargo run -p shell-macos --example settings_selftest
//! 断言：表单可滚动、底栏固定在底部且按钮靠右，窗口（抽屉）变矮时底栏跟着移动。

#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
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
#[path = "../src/history_panel.rs"]
mod history_panel;
#[path = "../src/hover.rs"]
mod hover;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplicationActivationPolicy, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};

fn main() {
    objc2::rc::autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let root = settings::build_content(mtm);
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0)));
        let subs: Vec<Retained<NSView>> = root.subviews().iter().collect();
        let mut ok = subs.len() >= 2;
        if subs.len() >= 2 {
            let scroll = &subs[0];
            let footer = &subs[1];
            let sf = scroll.frame();
            let ff = footer.frame();
            println!("初始：scroll={:?} footer={:?}", sf, ff);
            ok &= (sf.size.height - 648.0).abs() < 0.5 && (ff.origin.y - 648.0).abs() < 0.5;
            // 按钮靠右
            let btns: Vec<Retained<NSView>> = footer.subviews().iter().collect();
            for b in &btns {
                println!("footer 按钮 x={} y={}", b.frame().origin.x, b.frame().origin.y);
            }
            ok &= btns.len() == 2
                && btns.iter().all(|b| b.frame().origin.x >= 240.0 && b.frame().origin.y < 20.0);
        }

        // 可选：把设置页离屏渲染成 PNG，人工核对分组卡片
        if std::env::var_os("LITE_SETTINGS_PNG").is_some() {
            unsafe {
            if let Some(rep) = root.bitmapImageRepForCachingDisplayInRect(root.bounds()) {
                root.cacheDisplayInRect_toBitmapImageRep(root.bounds(), &rep);
                let props: objc2::rc::Retained<objc2_foundation::NSDictionary<_, _>> =
                    objc2_foundation::NSDictionary::new();
                if let Some(png) = rep.representationUsingType_properties(
                    objc2_app_kit::NSBitmapImageFileType::PNG,
                    &props,
                ) {
                    let path = "/tmp/lite-settings-layout.png";
                    let _ = png.writeToFile_atomically(&objc2_foundation::NSString::from_str(path), true);
                    println!("设置页预览图: {path}");
                }
            }
            }
        }

        // 模拟抽屉变矮：底栏必须固定在底部
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 500.0)));
        let subs: Vec<Retained<NSView>> = root.subviews().iter().collect();
        if subs.len() >= 2 {
            let sf = subs[0].frame();
            let ff = subs[1].frame();
            println!("缩小后：scroll={:?} footer={:?}", sf, ff);
            ok &= (sf.size.height - 448.0).abs() < 0.5
                && (ff.origin.y - 448.0).abs() < 0.5
                && (ff.size.height - 52.0).abs() < 0.5;
        } else {
            ok = false;
        }

        // 单页内容必须比滚动区高（能上下滚动）
        let form_h = settings::debug_form_height();
        println!("表单内容高度 = {form_h}");
        ok &= form_h > 648.0;

        // 下载目录：单行、左截断（露出路径最右端）、可编辑以便光标查看左侧
        let (wraps, single, mode, editable) = settings::debug_download_field();
        println!("下载目录：wraps={wraps} single={single} break={mode} editable={editable}");
        ok &= !wraps && single && mode == 3 && editable;

        // ---- 拉宽到 700：表单/卡片跟随，控件右缘对齐（消除右侧空白）----
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(700.0, 700.0)));
        let (form_w, cards, margins) = settings::debug_layout();
        println!("拉宽后 form_w={form_w} 卡片宽={cards:?}");
        ok &= (form_w - 700.0).abs() < 0.5;
        ok &= !cards.is_empty() && cards.iter().all(|w| (*w - 660.0).abs() < 0.5);
        for (name, x, right) in &margins {
            println!("  {name}: x={x} 右缘边距={right}");
        }
        for name in ["engine", "homepage", "cache", "ua", "ua_sites", "adblock_subs", "slider_label", "whitelist"] {
            let r = margins.iter().find(|m| m.0 == name).map(|m| m.2).unwrap_or(-1.0);
            if (r - 14.0).abs() >= 0.5 { println!("❌ {name} 右缘未对齐: {r}"); }
            ok &= (r - 14.0).abs() < 0.5;
        }
        // 规则订阅输入框与其余控件列左缘对齐（170）
        let subs_x = margins.iter().find(|m| m.0 == "adblock_subs").map(|m| m.1).unwrap_or(0.0);
        ok &= (subs_x - 170.0).abs() < 0.5;

        // 自定义版本号：下拉让位，右缘 = 版本号输入框左缘 - 8，不重叠
        settings::debug_select_ua_custom(true);
        let (_, _, m2) = settings::debug_layout();
        let ua = *m2.iter().find(|m| m.0 == "ua").unwrap();
        let uc = *m2.iter().find(|m| m.0 == "ua_custom").unwrap();
        let ua_right = 660.0 - ua.2;
        println!("自定义：ua 右缘={ua_right} ua_custom.x={}", uc.1);
        ok &= (ua_right + 8.0 - uc.1).abs() < 0.5;
        ok &= (uc.2 - 14.0).abs() < 0.5;
        // 切回：下拉恢复整列、右缘重新对齐
        settings::debug_select_ua_custom(false);
        let (_, _, m3) = settings::debug_layout();
        let ua3 = m3.iter().find(|m| m.0 == "ua").unwrap();
        ok &= (ua3.2 - 14.0).abs() < 0.5;

        // 缩回 440：回到初始排版，控件右缘依旧对齐
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0)));
        let (form_w2, cards2, m4) = settings::debug_layout();
        println!("缩回后 form_w={form_w2} 卡片宽={cards2:?}");
        ok &= (form_w2 - 440.0).abs() < 0.5 && cards2.iter().all(|w| (*w - 400.0).abs() < 0.5);
        for name in ["engine", "homepage", "ua", "adblock_subs"] {
            let r = m4.iter().find(|m| m.0 == name).map(|m| m.2).unwrap_or(-1.0);
            ok &= (r - 14.0).abs() < 0.5;
        }

        // 可选：440 与 700 各渲染一张，人工核对对齐
        if std::env::var_os("LITE_SETTINGS_PNG").is_some() {
            for w in [440.0, 700.0] {
                root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, 1000.0)));
                unsafe {
                    if let Some(rep) = root.bitmapImageRepForCachingDisplayInRect(root.bounds()) {
                        root.cacheDisplayInRect_toBitmapImageRep(root.bounds(), &rep);
                        let props: Retained<objc2_foundation::NSDictionary<_,_>> = objc2_foundation::NSDictionary::new();
                        if let Some(png) = rep.representationUsingType_properties(objc2_app_kit::NSBitmapImageFileType::PNG, &props) {
                            let path = format!("/tmp/lite-settings-{w}.png");
                            let _ = png.writeToFile_atomically(&objc2_foundation::NSString::from_str(&path), true);
                            println!("预览图: {path}");
                        }
                    }
                }
            }
        }

        // 收藏栏两个开关：同一行、不重叠、不越出卡片
        let (cb1, cb2) = settings::debug_bm_checkboxes();
        println!("显示收藏栏={cb1:?} 自动隐藏={cb2:?}");
        ok &= (cb1.origin.y - cb2.origin.y).abs() < 0.5;
        ok &= cb2.origin.x >= cb1.origin.x + cb1.size.width;
        ok &= cb2.origin.x + cb2.size.width <= 400.0 - 14.0 + 0.5;

        if ok {
            println!("✅ 设置页布局自检通过（表单滚动、底栏固定靠右）");
            std::process::exit(0);
        } else {
            println!("❌ 设置页布局自检失败");
            std::process::exit(1);
        }
    });
}
