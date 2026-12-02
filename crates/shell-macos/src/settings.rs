//! 设置对话框（独立 NSWindow 表单）。保存即写盘（lite-core Prefs），
//! 主页/搜索引擎/浏览器标识即时生效；缓存模式与容量重启生效。
//! 缓存容量用物理内存百分比滑块（1–80%）表达，默认纯内存缓存。
//! 浏览器标识是一个下拉：Chrome / Edge / Firefox 稳定版、Safari（不伪装）、自定义版本。

use crate::shell::{installed_browsers, total_mem_bytes, with_shell};
use lite_core::ua::Preset;
use objc2::rc::Retained;
use objc2::{sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSPopUpButton, NSSlider, NSTextField, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::cell::RefCell;

struct SettingsWindow {
    window: Retained<NSWindow>,
    auto_switch: Retained<NSButton>,
    engine: Retained<NSPopUpButton>,
    homepage: Retained<NSTextField>,
    cache: Retained<NSPopUpButton>,
    slider: Retained<NSSlider>,
    slider_label: Retained<NSTextField>,
    download_dir: Retained<NSTextField>,
    /// 浏览器标识下拉
    ua: Retained<NSPopUpButton>,
    /// 选"自定义版本…"时才显示：填 Chrome 主版本号
    ua_custom: Retained<NSTextField>,
}

thread_local! {
    static SETTINGS: RefCell<Option<SettingsWindow>> = const { RefCell::new(None) };
}

/// 下拉里"自定义版本…"的序号
fn custom_index() -> isize {
    Preset::Custom(0).index() as isize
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

/// 物理内存对应的 MB 数
fn total_mb() -> f64 {
    total_mem_bytes() as f64 / 1048576.0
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
            // 滑块：由 quota_mb 反推物理内存百分比
            let pct = (prefs.cache_quota_mb as f64 * 100.0 / total_mb()).clamp(1.0, 80.0);
            sw.slider.setDoubleValue(pct);
            sw.download_dir.setStringValue(&NSString::from_str(&prefs.download_dir));
            // 浏览器标识：选中当前预设；下拉标题带当前能声明的版本号，每次打开时刷新
            let preset = Preset::from_key(&prefs.ua_preset, prefs.ua_custom_major);
            sw.ua.selectItemAtIndex(preset.index() as isize);
            let titles = lite_core::ua::preset_titles_now(&installed_browsers());
            for (i, title) in titles.iter().enumerate() {
                if let Some(item) = sw.ua.itemAtIndex(i as isize) {
                    item.setTitle(&NSString::from_str(title));
                }
            }
            let custom = if prefs.ua_custom_major == 0 {
                String::new()
            } else {
                prefs.ua_custom_major.to_string()
            };
            sw.ua_custom.setStringValue(&NSString::from_str(&custom));
            sw.ua_custom.setHidden(sw.ua.indexOfSelectedItem() != custom_index());
            // 打开时居中于当前屏幕（而非默认左下角）
            sw.window.center();
            sw.window.makeKeyAndOrderFront(None);
        }
    });
    // 注意：update_slider_label 内部也 s.borrow()，必须在上面 borrow_mut
    // 释放后调用，否则 RefCell 重入借用 panic（经 objc2 → ObjC 异常 → abort）
    update_slider_label();
}

/// 滑块拖动时实时更新"X% · Y MB"标签
pub fn update_slider_label() {
    SETTINGS.with(|s| {
        if let Some(sw) = s.borrow().as_ref() {
            let pct = sw.slider.doubleValue();
            let mb = pct / 100.0 * total_mb();
            let text = if mb >= 1024.0 {
                format!("{pct:.0}% · {:.1} GB", mb / 1024.0)
            } else {
                format!("{pct:.0}% · {mb:.0} MB")
            };
            unsafe {
                sw.slider_label.setStringValue(&NSString::from_str(&text));
            }
        }
    });
}

/// 下拉切到"自定义版本…"时才显示版本号输入框
pub fn update_ua_fields() {
    SETTINGS.with(|s| {
        if let Some(sw) = s.borrow().as_ref() {
            sw.ua_custom.setHidden(sw.ua.indexOfSelectedItem() != custom_index());
        }
    });
}

fn build(mtm: MainThreadMarker) -> SettingsWindow {
    unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(460.0, 420.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        );
        // 窗口对象由 SETTINGS 持有到进程结束。AppKit 默认"关闭即 release"，点红钮就会把窗口销毁，
        // 留下一个悬垂引用：再点齿轮打开设置是在用它，退出时线程局部变量析构去释放它也会崩
        window.setReleasedWhenClosed(false);
        window.setTitle(&NSString::from_str("设置"));

        let root = crate::shell::FlippedView::new(mtm);
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(460.0, 420.0)));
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
        auto_switch.setFrame(NSRect::new(NSPoint::new(230.0, 24.0), NSSize::new(20.0, 20.0)));
        root.addSubview(&auto_switch);

        root.addSubview(&label(mtm, "搜索引擎", 20.0, 64.0));
        let engine = NSPopUpButton::new(mtm);
        engine.setFrame(NSRect::new(NSPoint::new(230.0, 60.0), NSSize::new(180.0, 26.0)));
        engine.addItemWithTitle(&NSString::from_str("必应"));
        engine.addItemWithTitle(&NSString::from_str("百度"));
        root.addSubview(&engine);

        root.addSubview(&label(mtm, "主页（新标签页）", 20.0, 104.0));
        let homepage = NSTextField::new(mtm);
        homepage.setFrame(NSRect::new(NSPoint::new(230.0, 100.0), NSSize::new(200.0, 24.0)));
        homepage.setPlaceholderString(Some(&NSString::from_str("about:start 或任意网址")));
        root.addSubview(&homepage);

        root.addSubview(&label(mtm, "缓存模式", 20.0, 144.0));
        let cache = NSPopUpButton::new(mtm);
        cache.setFrame(NSRect::new(NSPoint::new(230.0, 140.0), NSSize::new(180.0, 26.0)));
        cache.addItemWithTitle(&NSString::from_str("内存（重启清空）"));
        cache.addItemWithTitle(&NSString::from_str("磁盘（保留登录态）"));
        root.addSubview(&cache);

        // 缓存容量滑块（物理内存百分比 1–80%）
        root.addSubview(&label(mtm, "缓存容量", 20.0, 184.0));
        let slider = NSSlider::new(mtm);
        slider.setFrame(NSRect::new(NSPoint::new(170.0, 184.0), NSSize::new(170.0, 24.0)));
        slider.setMinValue(1.0);
        slider.setMaxValue(80.0);
        slider.setContinuous(true);
        slider.setTarget(target);
        slider.setAction(Some(sel!(liteCacheSlider:)));
        root.addSubview(&slider);
        let slider_label = label(mtm, "", 350.0, 184.0);
        root.addSubview(&slider_label);

        root.addSubview(&label(mtm, "下载目录", 20.0, 224.0));
        let download_dir = NSTextField::new(mtm);
        download_dir.setFrame(NSRect::new(NSPoint::new(230.0, 220.0), NSSize::new(200.0, 24.0)));
        root.addSubview(&download_dir);

        // 浏览器标识：报给网站看的名字（见 lite-core ua 模块）。标题带当前能声明的版本号
        root.addSubview(&label(mtm, "浏览器标识", 20.0, 264.0));
        let ua = NSPopUpButton::new(mtm);
        ua.setFrame(NSRect::new(NSPoint::new(230.0, 260.0), NSSize::new(160.0, 26.0)));
        for title in lite_core::ua::preset_titles_now(&installed_browsers()) {
            ua.addItemWithTitle(&NSString::from_str(&title));
        }
        ua.setTarget(target);
        ua.setAction(Some(sel!(liteUaPreset:)));
        root.addSubview(&ua);
        let ua_custom = NSTextField::new(mtm);
        ua_custom.setFrame(NSRect::new(NSPoint::new(396.0, 262.0), NSSize::new(44.0, 22.0)));
        ua_custom.setPlaceholderString(Some(&NSString::from_str("版本")));
        ua_custom.setHidden(true);
        root.addSubview(&ua_custom);

        root.addSubview(&label(mtm, "浏览器标识对已打开的页面即时生效；缓存模式与容量重启后生效", 20.0, 304.0));

        let save = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("保存"),
            target,
            Some(sel!(liteSaveSettings:)),
            mtm,
        );
        save.setFrame(NSRect::new(NSPoint::new(250.0, 352.0), NSSize::new(80.0, 30.0)));
        save.setKeyEquivalent(&NSString::from_str("\r"));
        root.addSubview(&save);

        let cancel = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("取消"),
            target,
            Some(sel!(liteCancelSettings:)),
            mtm,
        );
        cancel.setFrame(NSRect::new(NSPoint::new(340.0, 352.0), NSSize::new(80.0, 30.0)));
        root.addSubview(&cancel);

        SettingsWindow {
            window,
            auto_switch,
            engine,
            homepage,
            cache,
            slider,
            slider_label,
            download_dir,
            ua,
            ua_custom,
        }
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
            let ua_index = sw.ua.indexOfSelectedItem();
            let ua_custom = sw
                .ua_custom
                .stringValue()
                .to_string()
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0);
            // 滑块百分比 → cache_quota_mb
            let quota_mb = (sw.slider.doubleValue() / 100.0 * total_mb()).round().max(1.0) as u32;
            with_shell(|sh| {
                {
                    let mut p = sh.prefs.borrow_mut();
                    p.auto_switch_new_tab = auto;
                    p.search_engine = engine.to_string();
                    if !homepage.trim().is_empty() {
                        p.homepage = homepage.trim().to_string();
                    }
                    p.cache_backend = cache.to_string();
                    p.cache_quota_mb = quota_mb.max(64);
                    if !dd.trim().is_empty() && std::path::Path::new(dd.trim()).is_dir() {
                        p.download_dir = dd.trim().to_string();
                    }
                    // 浏览器标识：下拉序号 → 预设；"自定义"时才采用输入框里的版本号
                    let preset = Preset::from_index(ua_index.max(0) as usize, p.ua_custom_major);
                    p.ua_preset = preset.key().to_string();
                    if let (Preset::Custom(_), Some(n)) = (preset, ua_custom) {
                        p.ua_custom_major = n;
                    }
                    p.save();
                }
                // 浏览器标识对已开标签即时生效（后续请求用新标识，不重载页面）
                sh.apply_user_agent_all();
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
