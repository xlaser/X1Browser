//! 设置对话框（独立 NSWindow 表单）。保存即写盘（lite-core Prefs），
//! 主页/搜索引擎即时生效；缓存模式重启生效。

use crate::shell::with_shell;
use objc2::rc::Retained;
use objc2::{sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSPopUpButton, NSTextField, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::cell::RefCell;

struct SettingsWindow {
    window: Retained<NSWindow>,
    auto_switch: Retained<NSButton>,
    engine: Retained<NSPopUpButton>,
    homepage: Retained<NSTextField>,
    cache: Retained<NSPopUpButton>,
    download_dir: Retained<NSTextField>,
}

thread_local! {
    static SETTINGS: RefCell<Option<SettingsWindow>> = const { RefCell::new(None) };
}

fn label(mtm: MainThreadMarker, text: &str, x: f64, y: f64) -> Retained<NSTextField> {
    unsafe {
        let f = NSTextField::new(mtm);
        f.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(160.0, 22.0)));
        f.setStringValue(&NSString::from_str(text));
        f.setEditable(false);
        f.setBezeled(false);
        f.setDrawsBackground(false);
        f
    }
}

/// 打开设置窗口（已存在则置前并刷新值）
pub fn show() {
    let mtm = MainThreadMarker::new().unwrap();
    let prefs = with_shell(|sh| sh.prefs.borrow().clone()).unwrap_or_default();

    SETTINGS.with(|s| {
        let mut slot = s.borrow_mut();
        if slot.is_none() {
            *slot = Some(build(mtm));
        }
        let sw = slot.as_ref().unwrap();
        unsafe {
            sw.auto_switch.setState(if prefs.auto_switch_new_tab { 1 } else { 0 });
            sw.engine.selectItemAtIndex(if prefs.search_engine == "baidu" { 1 } else { 0 });
            sw.homepage.setStringValue(&NSString::from_str(&prefs.homepage));
            sw.cache.selectItemAtIndex(if prefs.cache_backend == "disk" { 1 } else { 0 });
            sw.download_dir.setStringValue(&NSString::from_str(&prefs.download_dir));
            sw.window.makeKeyAndOrderFront(None);
        }
    });
}

fn build(mtm: MainThreadMarker) -> SettingsWindow {
    unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 330.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setTitle(&NSString::from_str("设置"));

        // flipped 根视图
        let root = crate::shell::FlippedView::new(mtm);
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 330.0)));
        window.setContentView(Some(&root));

        let app = objc2_app_kit::NSApp(mtm);
        let delegate = app.delegate();
        let target: Option<&objc2::runtime::AnyObject> = delegate.as_ref().map(|d| d.as_ref());

        root.addSubview(&label(mtm, "打开新标签后自动切换", 20.0, 24.0));
        let auto_switch = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str(""),
            None,
            None,
            mtm,
        );
        auto_switch.setFrame(NSRect::new(NSPoint::new(220.0, 24.0), NSSize::new(20.0, 20.0)));
        root.addSubview(&auto_switch);

        root.addSubview(&label(mtm, "搜索引擎", 20.0, 64.0));
        let engine = NSPopUpButton::new(mtm);
        engine.setFrame(NSRect::new(NSPoint::new(220.0, 60.0), NSSize::new(180.0, 26.0)));
        engine.addItemWithTitle(&NSString::from_str("必应"));
        engine.addItemWithTitle(&NSString::from_str("百度"));
        root.addSubview(&engine);

        root.addSubview(&label(mtm, "主页（新标签页）", 20.0, 104.0));
        let homepage = NSTextField::new(mtm);
        homepage.setFrame(NSRect::new(NSPoint::new(220.0, 100.0), NSSize::new(200.0, 24.0)));
        homepage.setPlaceholderString(Some(&NSString::from_str("about:start 或任意网址")));
        root.addSubview(&homepage);

        root.addSubview(&label(mtm, "缓存模式", 20.0, 144.0));
        let cache = NSPopUpButton::new(mtm);
        cache.setFrame(NSRect::new(NSPoint::new(220.0, 140.0), NSSize::new(180.0, 26.0)));
        cache.addItemWithTitle(&NSString::from_str("隐私（重启清空）"));
        cache.addItemWithTitle(&NSString::from_str("磁盘（保留登录态）"));
        root.addSubview(&cache);

        root.addSubview(&label(mtm, "下载目录", 20.0, 184.0));
        let download_dir = NSTextField::new(mtm);
        download_dir.setFrame(NSRect::new(NSPoint::new(220.0, 180.0), NSSize::new(200.0, 24.0)));
        root.addSubview(&download_dir);

        root.addSubview(&label(mtm, "缓存模式修改后重启生效", 20.0, 224.0));

        let save = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("保存"),
            target,
            Some(sel!(liteSaveSettings:)),
            mtm,
        );
        save.setFrame(NSRect::new(NSPoint::new(240.0, 270.0), NSSize::new(80.0, 30.0)));
        save.setKeyEquivalent(&NSString::from_str("\r"));
        root.addSubview(&save);

        let cancel = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("取消"),
            target,
            Some(sel!(liteCancelSettings:)),
            mtm,
        );
        cancel.setFrame(NSRect::new(NSPoint::new(330.0, 270.0), NSSize::new(80.0, 30.0)));
        root.addSubview(&cancel);

        SettingsWindow { window, auto_switch, engine, homepage, cache, download_dir }
    }
}

/// 保存：读控件 → 更新 Prefs → 写盘 → 关窗
pub fn save_and_close() {
    SETTINGS.with(|s| {
        let slot = s.borrow();
        let Some(sw) = slot.as_ref() else { return };
        unsafe {
            let auto = sw.auto_switch.state() == 1;
            let engine = if sw.engine.indexOfSelectedItem() == 1 { "baidu" } else { "bing" };
            let homepage = sw.homepage.stringValue().to_string();
            let cache = if sw.cache.indexOfSelectedItem() == 1 { "disk" } else { "memory" };
            let dd = sw.download_dir.stringValue().to_string();
            with_shell(|sh| {
                let mut p = sh.prefs.borrow_mut();
                p.auto_switch_new_tab = auto;
                p.search_engine = engine.to_string();
                if !homepage.trim().is_empty() {
                    p.homepage = homepage.trim().to_string();
                }
                p.cache_backend = cache.to_string();
                if !dd.trim().is_empty() && std::path::Path::new(dd.trim()).is_dir() {
                    p.download_dir = dd.trim().to_string();
                }
                p.save();
            });
            sw.window.orderOut(None);
        }
    });
}

pub fn close() {
    SETTINGS.with(|s| {
        if let Some(sw) = s.borrow().as_ref() {
            unsafe { sw.window.orderOut(None) };
        }
    });
}