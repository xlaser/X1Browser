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

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBackingStoreType, NSStandardKeyBindingResponding, NSTextField, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSRange, NSSize};

/// 让主线程跑一小会儿 run loop（滚动的通知与动画才会走完）
fn spin(secs: f64) {
    unsafe {
        let rl: Retained<objc2::runtime::AnyObject> =
            objc2::msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let date = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(secs);
        let _: () = objc2::msg_send![&*rl, runUntilDate: &*date];
    }
}
/// 把视图离屏渲染成 PNG（人工核对用）
fn write_png(view: &NSView, path: &str) {
    unsafe {
        let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(view.bounds()) else {
            return;
        };
        view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
        let props: Retained<objc2_foundation::NSDictionary<_, _>> = objc2_foundation::NSDictionary::new();
        if let Some(png) = rep.representationUsingType_properties(
            objc2_app_kit::NSBitmapImageFileType::PNG,
            &props,
        ) {
            let _ = png.writeToFile_atomically(&objc2_foundation::NSString::from_str(path), true);
            println!("预览图: {path}");
        }
    }
}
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
        for name in ["engine", "homepage", "cache", "ua", "ua_sites", "adblock_subs", "adblock_whitelist", "tab_sleep", "slider_label", "whitelist"] {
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
        for name in ["engine", "homepage", "ua", "adblock_subs", "adblock_whitelist", "tab_sleep"] {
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

        // 规则订阅框：单行、不自动换行
        let (wraps, single) = settings::debug_subs_single_line();
        println!("规则订阅：wraps={wraps} single={single}");
        ok &= !wraps && single;

        // 收藏栏两个开关：同一行、不重叠、不越出卡片
        let (cb1, cb2) = settings::debug_bm_checkboxes();
        println!("显示收藏栏={cb1:?} 自动隐藏={cb2:?}");
        ok &= (cb1.origin.y - cb2.origin.y).abs() < 0.5;
        ok &= cb2.origin.x >= cb1.origin.x + cb1.size.width;
        ok &= cb2.origin.x + cb2.size.width <= 400.0 - 14.0 + 0.5;

        // ---- 站点列表编辑框：系统标签栏，1～5 行自适应，更多滚动 ----
        // 模拟输入需要字段编辑器，得有窗口；这个窗口从不显示
        unsafe {
            // 这一段的断言带说明：哪条不过直接打印出来
            macro_rules! chk {
                ($cond:expr, $what:expr) => {
                    if !$cond {
                        println!("❌ 站点列表：{}", $what);
                    }
                    ok &= $cond;
                };
            }
            // ---- 站点列表编辑框：系统标签栏，1～5 行自适应，更多滚动 ----
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0)),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window.setContentView(Some(&root));
            root.layoutSubtreeIfNeeded();

            let (Some(ua), Some(wl)) = (settings::debug_site_editor(0), settings::debug_site_editor(1)) else {
                println!("❌ 设置页里找不到两个站点列表编辑框");
                std::process::exit(1);
            };
            // 编辑框所在卡片里，以 `prefix` 开头的那行说明文字的 y（卡片坐标）
            let text_y = |e: &site_list_editor::SiteListEditor, prefix: &str| -> f64 {
                e.superview()
                    .and_then(|card| {
                        card.subviews()
                            .iter()
                            .filter_map(|v| Retained::downcast::<NSTextField>(v.clone()).ok())
                            .find(|f| f.stringValue().to_string().starts_with(prefix))
                            .map(|f| f.frame().origin.y)
                    })
                    .unwrap_or(f64::NAN)
            };
            let card = |n: usize| -> NSRect {
                ua.superview()
                    .and_then(|c| c.superview())
                    .map(|f| f.subviews().objectAtIndex(n).frame())
                    .unwrap_or(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)))
            };
            let has_title_above = |e: &site_list_editor::SiteListEditor, title: &str| -> bool {
                e.superview()
                    .and_then(|card| {
                        card.subviews()
                            .iter()
                            .filter_map(|v| Retained::downcast::<NSTextField>(v.clone()).ok())
                            .find(|f| f.stringValue().to_string() == title)
                            .map(|f| {
                                let (lf, ef) = (f.frame(), e.frame());
                                let gap = ef.origin.y - (lf.origin.y + lf.size.height);
                                (0.0..=6.0).contains(&gap) && (lf.origin.x - ef.origin.x).abs() < 0.5
                            })
                    })
                    .unwrap_or(false)
            };

            println!(
                "站点列表：兼容站点 {} 个、高 {}；清理白名单 {} 个、高 {}",
                ua.value().len(),
                ua.frame().size.height,
                wl.value().len(),
                wl.frame().size.height
            );
            // 初始：都是 1 行高；小标题在上一行、左缘对齐；编辑框占满卡片宽度
            chk!((ua.frame().size.height - 24.0).abs() < 0.5, "初始：兼容站点 1 行高");
            chk!((wl.frame().size.height - 24.0).abs() < 0.5, "初始：清理白名单 1 行高");
            chk!(has_title_above(&ua, "兼容站点") && has_title_above(&wl, "清理白名单"), "小标题在编辑框正上方、左缘对齐");
            for e in [&ua, &wl] {
                let f = e.frame();
                let right = e.superview().map(|c| c.bounds().size.width).unwrap_or(0.0)
                    - (f.origin.x + f.size.width);
                chk!((f.origin.x - 14.0).abs() < 0.5 && (right - 14.0).abs() < 0.5, "编辑框占满卡片宽度（左右各 14）");
            }
            // 拉宽抽屉：编辑框下方的说明文字宽度要跟着卡片（纵向重排不能把它们改回初始宽度）
            root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(700.0, 700.0)));
            let note_right = |e: &site_list_editor::SiteListEditor, prefix: &str| -> f64 {
                e.superview()
                    .and_then(|card| {
                        card.subviews()
                            .iter()
                            .filter_map(|v| Retained::downcast::<NSTextField>(v.clone()).ok())
                            .find(|f| f.stringValue().to_string().starts_with(prefix))
                            .map(|f| card.bounds().size.width - (f.frame().origin.x + f.frame().size.width))
                    })
                    .unwrap_or(f64::NAN)
            };
            let (r1, r2) = (note_right(&ua, "兼容站点自动"), note_right(&wl, "清空历史"));
            println!("拉宽到 700：两条说明的右缘边距 = {r1}、{r2}（应为 14）");
            chk!((r1 - 14.0).abs() < 0.5 && (r2 - 14.0).abs() < 0.5, "拉宽后编辑框下方的说明宽度跟着卡片");
            chk!((ua.frame().size.width - 632.0).abs() < 0.5, "拉宽后编辑框宽度 632");
            root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0)));
            if let Some(path) = std::env::var_os("LITE_SETTINGS_PNG") {
                let _ = &path;
                write_png(&root, "/tmp/lite-settings-sitelist-1.png");
            }

            // 连续录入到超过 5 行：长到 5 行为止，内容高出可视区，可视区滚到光标行
            let (ua_note0, ad_y0, ua_card0) = (text_y(&ua, "兼容站点自动"), card(3).origin.y, card(2));
            assert!(window.makeFirstResponder(Some(ua.token_field())));
            let editor = ua.token_field().currentEditor().expect("进入编辑状态");
            // 程序化聚焦等同于全选；把光标放到末尾，相当于点在最后一个标签后面
            {
                let len = editor.string().length();
                let _: () = objc2::msg_send![&*editor, setSelectedRange: NSRange::new(len, 0)];
            }
            let mut last = ua.frame().size.height;
            for i in 0..12 {
                editor.insertText(&objc2_foundation::NSString::from_str(&format!(
                    "Site{i}.Example.com/Path "
                )));
                let h = ua.frame().size.height;
                chk!(h >= last - 0.5 && h <= 88.5, &format!("高度只增且不超过 5 行：第 {i} 个之后 {h}"));
                last = h;
            }
            // 已有的站点（大小写不同）不重复加
            editor.insertText(&objc2_foundation::NSString::from_str("site0.example.com "));
            spin(0.2);
            let v = ua.value();
            println!(
                "录入后：高 {}（内容 {}），可视区滚动 {}；{} 个标签；说明下移 {}，广告过滤卡片下移 {}",
                ua.frame().size.height,
                ua.content_height(),
                ua.scroll_y(),
                v.len(),
                text_y(&ua, "兼容站点自动") - ua_note0,
                card(3).origin.y - ad_y0
            );
            chk!((ua.frame().size.height - 88.0).abs() < 0.5, "录入超过 5 行后封顶在 88");
            chk!(ua.content_height() > 88.0 && ua.scroll_y() > 0.0, "内容高于可视区、可视区滚到光标行");
            chk!(ua.is_editing(), "编辑中有光环");
            // 粘贴的网址只留域名、转小写
            chk!(v.iter().all(|s| s == &s.to_lowercase() && !s.contains(['/', ':'])), "粘贴的网址只留域名并转小写");
            chk!(v.iter().filter(|s| *s == "site0.example.com").count() == 1, "已有的站点不重复加");
            // 编辑框下方的说明、后面的卡片同步下移 64（88 - 24）
            chk!((text_y(&ua, "兼容站点自动") - ua_note0 - 64.0).abs() < 0.5, "编辑框下方的说明下移 64");
            chk!((card(3).origin.y - ad_y0 - 64.0).abs() < 0.5, "后面的卡片下移 64");
            chk!((card(2).size.height - ua_card0.size.height - 64.0).abs() < 0.5, "所在卡片变高 64");
            if std::env::var_os("LITE_SETTINGS_PNG").is_some() {
                write_png(&root, "/tmp/lite-settings-sitelist-2.png");
            }

            // 光标挪到最前：滚回顶部
            {
                let _: () = objc2::msg_send![&*editor, setSelectedRange: NSRange::new(0, 0)];
            }
            spin(0.2);
            chk!(ua.scroll_y() == 0.0, "光标挪到最前后滚回顶部");

            // 结束编辑：光环消失
            window.makeFirstResponder(None);
            chk!(!ua.is_editing(), "结束编辑后光环消失");

            // 删到只剩 3 个短标签：缩回 1 行，下方内容回到原位
            ua.set_value(&["a.com".to_string(), "b.com".to_string(), "c.com".to_string()]);
            settings::relayout_form();
            chk!((ua.frame().size.height - 24.0).abs() < 0.5, "删到 3 个短标签后缩回 1 行");
            chk!((card(3).origin.y - ad_y0).abs() < 0.5 && (text_y(&ua, "兼容站点自动") - ua_note0).abs() < 0.5, "缩回后下方内容回到原位");

            // 系统设成常驻滚动条：可视宽度变窄，标签重新换行，高度仍然封顶在 5 行
            let many: Vec<String> = (0..14).map(|i| format!("site{i}.example.com")).collect();
            wl.set_value(&many);
            settings::relayout_form();
            let _: () = objc2::msg_send![wl.scroll_view(), setScrollerStyle: 0isize];
            settings::relayout_form();
            println!(
                "常驻滚动条：可视宽 {}，清理白名单高 {}（内容 {}）",
                wl.clip_width(),
                wl.frame().size.height,
                wl.content_height()
            );
            chk!(wl.clip_width() < 356.0, "常驻滚动条占掉宽度");
            chk!((wl.frame().size.height - 88.0).abs() < 0.5 && wl.content_height() > 88.0, "常驻滚动条下高度仍封顶、内容可滚动");
            let _: () = objc2::msg_send![wl.scroll_view(), setScrollerStyle: 1isize];
            settings::relayout_form();
        }

        if ok {
            println!("✅ 设置页布局自检通过（表单滚动、底栏固定靠右）");
            std::process::exit(0);
        } else {
            println!("❌ 设置页布局自检失败");
            std::process::exit(1);
        }
    });
}
