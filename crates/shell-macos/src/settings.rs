//! 设置对话框（独立 NSWindow 表单）。保存即写盘（lite-core Prefs），
//! 主页/搜索引擎/浏览器标识即时生效；缓存模式与容量重启生效。
//! 缓存容量用物理内存百分比滑块（1–80%）表达，默认纯内存缓存。
//! 浏览器标识是一个下拉：Chrome / Edge / Firefox 稳定版、Safari（系统原生标识）、自定义版本。

use crate::shell::{installed_browsers, total_mem_bytes, with_shell};
use crate::site_list_editor::SiteListEditor;
use lite_core::ua::Preset;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBezierPath, NSButton, NSColor, NSFont, NSOpenPanel, NSPopUpButton, NSScrollView, NSSlider,
    NSTextField, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSURL};
use std::cell::{Cell, RefCell};

struct SettingsWindow {
    root: Retained<NSView>,
    auto_switch: Retained<NSButton>,
    /// 点击收藏在新标签打开
    new_tab_links: Retained<NSButton>,
    /// 显示收藏栏
    bookmark_bar: Retained<NSButton>,
    /// 收藏栏自动隐藏（关闭则常显）
    bookmark_auto_hide: Retained<NSButton>,
    engine: Retained<NSPopUpButton>,
    homepage: Retained<NSTextField>,
    cache: Retained<NSPopUpButton>,
    slider: Retained<NSSlider>,
    slider_label: Retained<NSTextField>,
    download_dir: Retained<NSTextField>,
    /// 每次下载前询问保存位置
    ask_dl: Retained<NSButton>,
    /// 广告过滤开关
    adblock_enabled: Retained<NSButton>,
    /// 广告过滤的类型开关
    adblock_type_image: Retained<NSButton>,
    adblock_type_script: Retained<NSButton>,
    adblock_type_media: Retained<NSButton>,
    adblock_type_other: Retained<NSButton>,
    adblock_type_hide: Retained<NSButton>,
    /// 广告过滤白名单（站点列表；保存成空格分隔）
    adblock_whitelist: Retained<SiteListEditor>,
    /// 后台标签休眠时长（5 分钟～24 小时，或永不休眠）
    tab_sleep: Retained<NSPopUpButton>,
    /// Cookie 持久化开关（常规域；白名单一律存、黑名单一律不存）
    persist_cookies: Retained<NSButton>,
    /// localStorage 持久化开关（同上三档）
    persist_localstorage: Retained<NSButton>,
    /// 记录浏览历史
    history_enabled: Retained<NSButton>,
    /// 清理白名单（站点列表；保存成空格分隔）
    whitelist: Retained<SiteListEditor>,
    blacklist: Retained<SiteListEditor>,
    blacklist_keep: Retained<NSButton>,
    /// 广告过滤状态文字
    adblock_status: Retained<NSTextField>,
    /// 规则订阅地址（空格分隔）
    adblock_subs: Retained<NSTextField>,
    /// 浏览器标识下拉
    ua: Retained<NSPopUpButton>,
    /// 选"自定义版本…"时才显示：填 Chrome 主版本号
    ua_custom: Retained<NSTextField>,
    /// 使用系统 WebView 标识的兼容站点（站点列表；保存成空格分隔）
    ua_sites: Retained<SiteListEditor>,
    /// 表单滚动区
    scroll: Retained<NSScrollView>,
}

thread_local! {
    /// 每窗一份设置面板实例与状态（多窗口抽屉互不抢视图/状态）
    static SETTINGS: RefCell<std::collections::HashMap<u64, std::rc::Rc<RefCell<Option<SettingsWindow>>>>> =
        RefCell::new(std::collections::HashMap::new());
    static SETTINGS_CTX: Cell<u64> = const { Cell::new(0) };
}
fn ctx_win() -> u64 { SETTINGS_CTX.with(|c| c.get()) }
pub fn set_context(win: u64) { SETTINGS_CTX.with(|c| c.set(win)); }
fn active_win() -> u64 { with_shell(|sh| sh.id).unwrap_or(0) }
fn with_cur<R>(f: impl FnOnce(&Option<SettingsWindow>) -> R) -> R {
    let rc = SETTINGS.with(|s| {
        let mut m = s.borrow_mut();
        m.entry(ctx_win()).or_insert_with(|| std::rc::Rc::new(RefCell::new(None))).clone()
    });
    let b = rc.borrow();
    f(&b)
}
fn with_cur_mut<R>(f: impl FnOnce(&mut Option<SettingsWindow>) -> R) -> R {
    let rc = SETTINGS.with(|s| {
        let mut m = s.borrow_mut();
        m.entry(ctx_win()).or_insert_with(|| std::rc::Rc::new(RefCell::new(None))).clone()
    });
    let mut b = rc.borrow_mut();
    f(&mut b)
}
fn drawer_hidden() -> bool {
    crate::shell::all_shells().into_iter().find(|sh| sh.id == ctx_win())
        .map(|sh| sh.settings_drawer.isHidden()).unwrap_or(true)
}

/// 下拉里"自定义版本…"的序号
fn custom_index() -> isize {
    Preset::Custom(0).index() as isize
}

/// 加宽的说明文字（label 默认 160pt 会把长句截断）
fn label_wide(mtm: MainThreadMarker, text: &str, x: f64, y: f64, w: f64) -> Retained<NSTextField> {
    let f = label(mtm, text, x, y);
    f.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(w, 22.0)));
    f
}

fn label(mtm: MainThreadMarker, text: &str, x: f64, y: f64) -> Retained<NSTextField> {
    let f = NSTextField::new(mtm);
    f.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(160.0, 22.0)));
    f.setStringValue(&NSString::from_str(text));
    f.setEditable(false);
    f.setBezeled(false);
    f.setDrawsBackground(false);
    f
}

/// 物理内存对应的 MB 数
fn total_mb() -> f64 {
    total_mem_bytes() as f64 / 1048576.0
}

/// 打开设置窗口（已存在则置前并刷新值）
fn refresh_values_impl() {
    let mtm = MainThreadMarker::new().unwrap();
    let prefs = with_shell(|sh| sh.prefs.borrow().clone()).unwrap_or_default();

    with_cur_mut(|slot| {
        if slot.is_none() {
            *slot = Some(build(mtm));
        }
        let sw = slot.as_ref().unwrap();
        sw.auto_switch.setState(if prefs.auto_switch_new_tab { 1 } else { 0 });
        sw.engine.selectItemAtIndex(if prefs.search_engine == "baidu" { 1 } else { 0 });
        sw.homepage.setStringValue(&NSString::from_str(&prefs.homepage));
        sw.cache.selectItemAtIndex(if prefs.cache_backend == "disk" { 1 } else { 0 });
        // 滑块：由 quota_mb 反推物理内存百分比
        let pct = (prefs.cache_quota_mb as f64 * 100.0 / total_mb()).clamp(1.0, 80.0);
        sw.slider.setDoubleValue(pct);
        sw.download_dir.setStringValue(&NSString::from_str(&prefs.download_dir));
        sw.ask_dl.setState(if prefs.ask_download_path { 1 } else { 0 });
        sw.adblock_enabled.setState(if prefs.adblock_enabled { 1 } else { 0 });
        sw.adblock_type_image.setState(if prefs.adblock_types.image { 1 } else { 0 });
        sw.adblock_type_script.setState(if prefs.adblock_types.script { 1 } else { 0 });
        sw.adblock_type_media.setState(if prefs.adblock_types.media { 1 } else { 0 });
        sw.adblock_type_other.setState(if prefs.adblock_types.other { 1 } else { 0 });
        sw.adblock_type_hide.setState(if prefs.adblock_types.hide { 1 } else { 0 });
        sw.adblock_whitelist
            .set_value(&lite_core::whitelist::parse(&prefs.adblock_whitelist));
        sw.tab_sleep.selectItemAtIndex(
            lite_core::tab_sleep::choice_index(prefs.tab_sleep_minutes) as isize,
        );
        sw.persist_cookies.setState(if prefs.persist_cookies { 1 } else { 0 });
        sw.persist_localstorage.setState(if prefs.persist_localstorage { 1 } else { 0 });
        sw.history_enabled.setState(if prefs.history_enabled { 1 } else { 0 });
        sw.adblock_subs
            .setStringValue(&NSString::from_str(&prefs.adblock_subscriptions));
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
        sw.ua_sites.set_value(&lite_core::whitelist::parse(&prefs.ua_system_sites));
        sw.new_tab_links.setState(if prefs.new_tab_links { 1 } else { 0 });
        sw.bookmark_bar.setState(if prefs.bookmark_bar_visible { 1 } else { 0 });
        sw.bookmark_auto_hide.setState(if prefs.bookmark_bar_auto_hide { 1 } else { 0 });
        sw.whitelist.set_value(&lite_core::whitelist::parse(&prefs.clear_whitelist));
        sw.blacklist.set_value(&lite_core::whitelist::parse(&prefs.blacklist));
        sw.blacklist_keep.setState(if prefs.blacklist_keep_cookies { 1 } else { 0 });
    });
    update_ua_fields_impl();
    sync_bm_auto_hide_enabled_impl();
    // 注意：update_slider_label 内部也 s.borrow()，必须在上面 borrow_mut
    // 释放后调用，否则 RefCell 重入借用 panic（经 objc2 → ObjC 异常 → abort）
    update_slider_label_impl();
    refresh_adblock_status_impl();
    relayout_form_impl();
}

/// 设置抽屉的内容视图（由 Shell 创建一次）。
/// 结构：上方是可滚动的分组表单，下方是固定的按钮栏（不随内容滚动）。
#[allow(dead_code)]
pub fn build_content(mtm: MainThreadMarker) -> Retained<NSView> {
    build_content_for(mtm, active_win())
}
pub fn build_content_for(mtm: MainThreadMarker, win: u64) -> Retained<NSView> {
    set_context(win);
    with_cur_mut(|slot| {
        if slot.is_none() {
            *slot = Some(build(mtm));
        }
        slot.as_ref().unwrap().root.clone()
    })
}

/// 滑块拖动时实时更新"X% · Y MB"标签
fn update_slider_label_impl() {
    with_cur(|slot| {
        if let Some(sw) = slot.as_ref() {
            let pct = sw.slider.doubleValue();
            let mb = pct / 100.0 * total_mb();
            let text = if mb >= 1024.0 {
                format!("{pct:.0}% · {:.1} GB", mb / 1024.0)
            } else {
                format!("{pct:.0}% · {mb:.0} MB")
            };
            sw.slider_label.setStringValue(&NSString::from_str(&text));
        }
    });
}

/// 下拉切到"自定义版本…"时才显示版本号输入框
fn update_ua_fields_impl() {
    with_cur(|slot| {
        if let Some(sw) = slot.as_ref() {
            let custom_on = sw.ua.indexOfSelectedItem() == custom_index();
            sw.ua_custom.setHidden(!custom_on);
            if custom_on {
                // 版本号输入框靠右（已随卡片 autoresizing 对齐右缘），下拉让出它的位置；
                // 此状态下拉固定宽度，继续拉宽时只是与版本号间距变大，不会重叠。
                let cx = sw.ua_custom.frame().origin.x;
                let w = (cx - 8.0 - CARD_CTRL_X).max(80.0);
                let f = sw.ua.frame();
                sw.ua.setTag(0);
                sw.ua.setFrame(NSRect::new(f.origin, NSSize::new(w, f.size.height)));
            } else {
                // 非自定义：下拉恢复整列宽，并继续随卡片伸缩
                let w = unsafe { sw.ua.superview() }
                    .map(|c| c.bounds().size.width - CARD_CTRL_X - CARD_PAD)
                    .unwrap_or(CARD_CTRL_W);
                let f = sw.ua.frame();
                sw.ua.setFrame(NSRect::new(f.origin, NSSize::new(w, f.size.height)));
                sw.ua.setTag(TAG_FILL);
            }
        }
    });
}

const FOOTER_H: f64 = 52.0;
const CARD_X: f64 = 20.0;
const CARD_W: f64 = 400.0;
const CARD_PAD: f64 = 14.0;
const CARD_CTRL_X: f64 = 170.0;
/// 控件列右边缘统一贴到卡片内右边距：所有下拉/输入框右缘对齐
const CARD_CTRL_W: f64 = CARD_W - CARD_PAD - CARD_CTRL_X;
// 控件布局角色（用 tag 标记；重排是幂等的，反复拉宽/收窄不会漂移）
const TAG_FILL: isize = 1; // 整列控件：x=170，右缘贴卡片内右边距
const TAG_RIGHT: isize = 2; // 靠右控件：宽不变，右缘贴卡片内右边距
const TAG_WIDE: isize = 3; // 整行文字/复选框：x 不变，右缘贴卡片内右边距
const TAG_FLEX: isize = 4; // 滑块/下载目录：右缘给右侧按钮/标签留出 86pt

// 表单顶部留白、卡片之间的间距、最后一张卡片下方的留白
const FORM_TOP: f64 = 16.0;
const CARD_GAP: f64 = 12.0;
const FORM_BOTTOM: f64 = 4.0;

/// 纵向重排的纯计算：各卡片自上而下的位置，以及表单总高。
/// `deltas[i]` 是第 i 张卡片比基准高多少，`gaps[i]` 是第 i 张卡片下方留的空隙。
fn stack_cards(base_heights: &[f64], deltas: &[f64], gaps: &[f64]) -> (Vec<f64>, f64) {
    let mut y = FORM_TOP;
    let mut ys = Vec::with_capacity(base_heights.len());
    for ((h, d), gap) in base_heights.iter().zip(deltas).zip(gaps) {
        ys.push(y);
        y += h + d + gap;
    }
    (ys, y)
}

fn gray(v: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(v, v, v, 1.0)
}

/// 根容器：自己负责「上方滚动 + 下方固定底栏」的布局
pub struct SettingsRootIvars;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsRootIvars]
    pub struct SettingsRoot;

    impl SettingsRoot {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(resizeSubviewsWithOldSize:))]
        unsafe fn resize_subviews(&self, _old: NSSize) {
            self.layout_children();
        }
    }

    unsafe impl NSObjectProtocol for SettingsRoot {}
}

impl SettingsRoot {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = SettingsRoot::alloc(mtm).set_ivars(SettingsRootIvars);
        unsafe { msg_send![super(this), init] }
    }

    fn layout_children(&self) {
        let b = self.bounds();
        let subs: Vec<Retained<NSView>> = self.subviews().iter().collect();
        if subs.len() < 2 {
            return;
        }
        let scroll = &subs[0];
        let footer = &subs[1];
        scroll.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(b.size.width, (b.size.height - FOOTER_H).max(0.0)),
        ));
        // 表单（documentView）宽度跟随滚动区，卡片与控件按 tag 幂等重排：
        // 拉宽抽屉后不再出现右侧空白，反复拖拽也不会累积漂移。
        let scroll: Retained<NSScrollView> = unsafe { Retained::cast_unchecked(scroll.clone()) };
        if let Some(form) = scroll.documentView() {
            layout_form(&form, b.size.width);
        }
        // 底栏按钮固定靠右（保存最右，取消在它左边）
        let fb: Vec<Retained<NSView>> = footer.subviews().iter().collect();
        if fb.len() == 2 {
            let save = &fb[0];
            let cancel = &fb[1];
            save.setFrame(NSRect::new(
                NSPoint::new(b.size.width - 20.0 - 80.0, 11.0),
                NSSize::new(80.0, 30.0),
            ));
            cancel.setFrame(NSRect::new(
                NSPoint::new(b.size.width - 20.0 - 80.0 - 8.0 - 80.0, 11.0),
                NSSize::new(80.0, 30.0),
            ));
        }
        footer.setFrame(NSRect::new(
            NSPoint::new(0.0, (b.size.height - FOOTER_H).max(0.0)),
            NSSize::new(b.size.width, FOOTER_H),
        ));
    }
}

/// 按当前宽度重排表单：卡片铺满（左右各 20），控件按 tag 对齐，最后做纵向重排。
/// 所有坐标都是绝对重算，重复调用结果一致。
fn layout_form(form: &NSView, width: f64) {
    let f = form.frame();
    if (f.size.width - width).abs() > 0.5 {
        form.setFrame(NSRect::new(f.origin, NSSize::new(width, f.size.height)));
    }
    let card_w = (width - CARD_X * 2.0).max(200.0);
    for card in form.subviews().iter() {
        let cf = card.frame();
        card.setFrame(NSRect::new(
            NSPoint::new(CARD_X, cf.origin.y),
            NSSize::new(card_w, cf.size.height),
        ));
        for v in card.subviews().iter() {
            // 站点列表编辑框不是 NSControl（没有 tag）：小标题下面占满一整行，高度由纵向重排定
            if Retained::downcast::<SiteListEditor>(v.clone()).is_ok() {
                let vf = v.frame();
                v.setFrame(NSRect::new(
                    NSPoint::new(CARD_PAD, vf.origin.y),
                    NSSize::new((card_w - CARD_PAD * 2.0).max(40.0), vf.size.height),
                ));
                continue;
            }
            let mut vf = v.frame();
            match v.tag() {
                TAG_FILL => {
                    vf.origin.x = CARD_CTRL_X;
                    vf.size.width = (card_w - CARD_CTRL_X - CARD_PAD).max(40.0);
                }
                TAG_RIGHT => {
                    vf.origin.x = card_w - CARD_PAD - vf.size.width;
                }
                TAG_WIDE => {
                    vf.size.width = (card_w - vf.origin.x - CARD_PAD).max(40.0);
                }
                TAG_FLEX => {
                    vf.size.width = (card_w - CARD_CTRL_X - CARD_PAD - 86.0).max(40.0);
                }
                _ => continue,
            }
            v.setFrame(vf);
        }
    }
    reflow_vertical(form);
}

/// 纵向重排：站点列表编辑框按当前宽度定高，它下方的元素和后面的卡片按高度差整体移动。
/// 全部按构建时记下的基准绝对重算，反复调用、拉宽再拉窄都不会漂移。
/// 每张卡片最多一个编辑框。
fn reflow_vertical(form: &NSView) {
    let cards: Vec<Retained<NSView>> = form.subviews().iter().collect();
    let mut base_heights = Vec::with_capacity(cards.len());
    let mut deltas = Vec::with_capacity(cards.len());
    for card in &cards {
        let group = as_group(card);
        let iv = group.ivars();
        let base = iv.base.borrow().clone();
        let subs: Vec<Retained<NSView>> = card.subviews().iter().collect();
        let mut delta = 0.0;
        for (j, v) in subs.iter().enumerate() {
            let Ok(editor) = Retained::downcast::<SiteListEditor>(v.clone()) else { continue };
            editor.set_height(editor.fit());
            delta = v.frame().size.height - base[j].size.height;
            // 同一张卡片里，编辑框下方的元素 = 基准位置 + 高度差（每次都重算，缩回时才归位）。
            // 只改 y：宽度已由横向重排定好
            let editor_y = base[j].origin.y;
            for (k, s) in subs.iter().enumerate() {
                if base[k].origin.y > editor_y + 0.5 {
                    let mut f = s.frame();
                    f.origin.y = base[k].origin.y + delta;
                    s.setFrame(f);
                }
            }
            break;
        }
        base_heights.push(iv.base_h.get());
        deltas.push(delta);
    }
    let gaps: Vec<f64> = (0..cards.len())
        .map(|i| if i + 1 < cards.len() { CARD_GAP } else { FORM_BOTTOM })
        .collect();
    let (ys, form_h) = stack_cards(&base_heights, &deltas, &gaps);
    let card_w = cards.first().map(|c| c.frame().size.width).unwrap_or(0.0);
    for (i, card) in cards.iter().enumerate() {
        card.setFrame(NSRect::new(
            NSPoint::new(CARD_X, ys[i]),
            NSSize::new(card_w, base_heights[i] + deltas[i]),
        ));
    }
    if (form.frame().size.height - form_h).abs() > 0.5 {
        form.setFrameSize(NSSize::new(form.frame().size.width, form_h));
    }
}

/// 编辑框高度变化 → 整张表单重排。回调只持有表单的弱引用：不经过 SETTINGS，
/// 打开设置给编辑框赋值期间也不会重入借用。
fn wire_editors(form: &NSView) {
    for card in form.subviews().iter() {
        for v in card.subviews().iter() {
            let Ok(editor) = Retained::downcast::<SiteListEditor>(v.clone()) else { continue };
            let form = Weak::from(form);
            editor.set_on_change(Box::new(move || {
                if let Some(form) = form.load() {
                    layout_form(&form, form.frame().size.width);
                }
            }));
        }
    }
}

/// 按当前宽度把整张表单重排一遍（打开设置、给编辑框赋值之后调用）
fn relayout_form_impl() {
    with_cur(|slot| {
        if let Some(sw) = slot.as_ref() {
            if let Some(form) = sw.scroll.documentView() {
                let width = form.frame().size.width;
                layout_form(&form, width);
            }
        }
    });
}

pub struct SettingsFooterIvars;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsFooterIvars]
    pub struct SettingsFooter;

    impl SettingsFooter {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            NSColor::whiteColor().setFill();
            NSBezierPath::fillRect(self.bounds());
            gray(0.90).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(self.bounds().size.width, 1.0),
            ));
        }
    }

    unsafe impl NSObjectProtocol for SettingsFooter {}
}

impl SettingsFooter {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = SettingsFooter::alloc(mtm).set_ivars(SettingsFooterIvars);
        unsafe { msg_send![super(this), init] }
    }
}

/// 自检用：(表单宽, 各卡片宽, 各控件(名字, x, 右缘到卡片右缘的距离))
/// 右缘距离统一应为 CARD_PAD（14），即所有控件列右缘对齐。
#[allow(dead_code)]
fn debug_layout_impl() -> (f64, Vec<f64>, Vec<(&'static str, f64, f64)>) {
    with_cur(|slot| {
        let Some(sw) = slot.as_ref() else {
            return (0.0, Vec::new(), Vec::new());
        };
        let form = sw.scroll.documentView();
        let form_w = form.as_ref().map(|f| f.frame().size.width).unwrap_or(0.0);
        let cards: Vec<f64> = form
            .as_ref()
            .map(|f| f.subviews().iter().map(|c| c.frame().size.width).collect())
            .unwrap_or_default();
        let mut out: Vec<(&'static str, f64, f64)> = Vec::new();
        let mut m = |name: &'static str, v: &NSView| {
            let f = v.frame();
            let right = unsafe { v.superview() }
                .map(|sv| sv.bounds().size.width)
                .unwrap_or(0.0);
            out.push((name, f.origin.x, right - (f.origin.x + f.size.width)));
        };
        m("engine", &sw.engine);
        m("homepage", &sw.homepage);
        m("cache", &sw.cache);
        m("ua", &sw.ua);
        m("ua_custom", &sw.ua_custom);
        m("ua_sites", &sw.ua_sites);
        m("adblock_subs", &sw.adblock_subs);
        m("adblock_whitelist", &sw.adblock_whitelist);
        m("tab_sleep", &sw.tab_sleep);
        m("whitelist", &sw.whitelist);
        m("download_dir", &sw.download_dir); // 伸缩控件，右缘给「浏览」按钮留位
        m("slider", &sw.slider);
        m("slider_label", &sw.slider_label);
        (form_w, cards, out)
    })
}

/// 自检用：切到/离开「自定义版本…」并触发 UA 行重排
#[allow(dead_code)]
fn debug_select_ua_custom_impl(custom: bool) {
    with_cur(|slot| {
        if let Some(sw) = slot.as_ref() {
            sw.ua.selectItemAtIndex(if custom { custom_index() } else { 0 });
        }
    });
    update_ua_fields_impl();
    sync_bm_auto_hide_enabled_impl();
}

/// 「显示收藏栏」关掉时，「自动隐藏」无意义 → 禁用
fn sync_bm_auto_hide_enabled_impl() {
    with_cur(|slot| {
        if let Some(sw) = slot.as_ref() {
            sw.bookmark_auto_hide.setEnabled(sw.bookmark_bar.state() == 1);
        }
    });
}

/// 自检用：规则订阅框是否单行不 wrap
#[allow(dead_code)]
fn debug_subs_single_line_impl() -> (bool, bool) {
    with_cur(|slot| {
        slot
            .as_ref()
            .map(|sw| {
                let c = sw.adblock_subs.cell();
                (
                    c.as_ref().map(|c| c.wraps()).unwrap_or(true),
                    c.as_ref().map(|c| c.usesSingleLineMode()).unwrap_or(false),
                )
            })
            .unwrap_or((true, false))
    })
}

/// 自检用：两个收藏栏开关的 frame（核查同一行、不重叠）
#[allow(dead_code)]
fn debug_bm_checkboxes_impl() -> (NSRect, NSRect) {
    with_cur(|slot| {
        slot
            .as_ref()
            .map(|sw| (sw.bookmark_bar.frame(), sw.bookmark_auto_hide.frame()))
            .unwrap_or((NSRect::ZERO, NSRect::ZERO))
    })
}

/// 自检用：下载目录输入框的单行/截断设置
#[allow(dead_code)]
fn debug_download_field_impl() -> (bool, bool, usize, bool) {
    with_cur(|slot| {
        slot
            .as_ref()
            .map(|sw| {
                let wraps = sw.download_dir.cell().map(|c| c.wraps()).unwrap_or(true);
                let single = sw
                    .download_dir
                    .cell()
                    .map(|c| c.usesSingleLineMode())
                    .unwrap_or(false);
                let mode = sw
                    .download_dir
                    .cell()
                    .map(|c| c.lineBreakMode().0)
                    .unwrap_or(0);
                (wraps, single, mode, sw.download_dir.isEditable())
            })
            .unwrap_or((true, false, 0, false))
    })
}

/// 自检用：当前表单（documentView）高度
#[allow(dead_code)]
fn debug_form_height_impl() -> f64 {
    with_cur(|slot| {
        slot
            .as_ref()
            .and_then(|sw| sw.scroll.documentView().map(|v| v.frame().size.height))
            .unwrap_or(0.0)
    })
}

/// 自检用：第 n 个站点列表编辑框（按卡片顺序，从 0 数）
#[allow(dead_code)]
fn debug_site_editor_impl(n: usize) -> Option<Retained<SiteListEditor>> {
    with_cur(|slot| {
        let sw = slot.as_ref()?;
        let form = sw.scroll.documentView()?;
        let mut left = n;
        for card in form.subviews().iter() {
            for v in card.subviews().iter() {
                if let Ok(editor) = Retained::downcast::<SiteListEditor>(v.clone()) {
                    if left == 0 {
                        return Some(editor);
                    }
                    left -= 1;
                }
            }
        }
        None
    })
}

/// 选择下载目录（不可手输，点「浏览…」自由选）
fn choose_download_dir_impl() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let current = with_cur(|slot| {
        slot.as_ref().map(|sw| sw.download_dir.stringValue().to_string())
    })
    .unwrap_or_default();
    let panel = NSOpenPanel::new(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    panel.setCanCreateDirectories(true);
    panel.setMessage(Some(&NSString::from_str("选择下载文件保存的目录")));
    if !current.is_empty() {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&current));
        panel.setDirectoryURL(Some(&url));
    }
    if panel.runModal() == 1 {
        if let Some(url) = panel.URL() {
            if let Some(path) = url.path() {
                with_cur(|slot| {
                    if let Some(sw) = slot.as_ref() {
                        sw.download_dir.setStringValue(&path);
                    }
                });
            }
        }
    }
}

/// 设置分组卡片：浅灰圆角底 + 细边框（圆角 8，保持收敛）。
/// 记着「站点列表编辑框 1 行高时」各个子视图的位置和卡片高度，作为纵向重排的基准。
pub struct SettingsGroupIvars {
    base: RefCell<Vec<NSRect>>,
    base_h: Cell<f64>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsGroupIvars]
    pub struct SettingsGroup;

    impl SettingsGroup {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let r = self.bounds();
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 8.0, 8.0);
            NSColor::colorWithSRGBRed_green_blue_alpha(0.969, 0.973, 0.980, 1.0).setFill();
            path.fill();
            NSColor::colorWithSRGBRed_green_blue_alpha(0.918, 0.929, 0.941, 1.0).setStroke();
            path.setLineWidth(1.0);
            path.stroke();
        }
    }

    unsafe impl NSObjectProtocol for SettingsGroup {}
}

fn as_group(card: &NSView) -> Retained<SettingsGroup> {
    Retained::downcast::<SettingsGroup>(unsafe {
        Retained::retain(card as *const NSView as *mut NSView).unwrap()
    })
    .unwrap()
}

impl SettingsGroup {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = SettingsGroup::alloc(mtm).set_ivars(SettingsGroupIvars {
            base: RefCell::new(Vec::new()),
            base_h: Cell::new(0.0),
        });
        unsafe { msg_send![super(this), init] }
    }
}

unsafe fn card_header(mtm: MainThreadMarker, card: &SettingsGroup, title: &str) {
    let f = label(mtm, title, CARD_PAD, 10.0);
    f.setFrame(NSRect::new(
        NSPoint::new(CARD_PAD, 10.0),
        NSSize::new(240.0, 20.0),
    ));
    f.setFont(Some(&NSFont::boldSystemFontOfSize(12.0)));
    f.setTextColor(Some(&gray(0.42)));
    card.addSubview(&f);
}

fn card_label(mtm: MainThreadMarker, card: &SettingsGroup, text: &str, y: f64) -> Retained<NSTextField> {
    let f = label(mtm, text, CARD_PAD, y + 4.0);
    f.setFrame(NSRect::new(
        NSPoint::new(CARD_PAD, y + 4.0),
        NSSize::new(150.0, 20.0),
    ));
    card.addSubview(&f);
    f
}

fn build(mtm: MainThreadMarker) -> SettingsWindow {
    unsafe {
        let root = SettingsRoot::new(mtm);
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0)));

        let app = objc2_app_kit::NSApp(mtm);
        let delegate = app.delegate();
        let target: Option<&objc2::runtime::AnyObject> = delegate.as_ref().map(|d| d.as_ref());

        let form = crate::shell::FlippedView::new(mtm);
        let mut outer = FORM_TOP;

        // ---- 常规 ----
        let g = SettingsGroup::new(mtm);
        card_header(mtm, &g, "常规");
        let mut y = 36.0;
        card_label(mtm, &g, "打开新标签后自动切换", y);
        let auto_switch = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str(""),
            None,
            None,
            mtm,
        );
        auto_switch.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y), NSSize::new(20.0, 20.0)));
        g.addSubview(&auto_switch);
        y += 32.0;

        card_label(mtm, &g, "点击收藏在新标签打开", y);
        let new_tab_links = NSButton::checkboxWithTitle_target_action(&NSString::from_str(""), None, None, mtm);
        new_tab_links.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y), NSSize::new(20.0, 20.0)));
        g.addSubview(&new_tab_links);
        y += 32.0;

        // 收藏栏：显示开关 + 自动隐藏开关，同一行
        let bookmark_bar = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("显示收藏栏"),
            target,
            Some(sel!(liteBmVisible:)),
            mtm,
        );
        bookmark_bar.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y), NSSize::new(112.0, 20.0)));
        g.addSubview(&bookmark_bar);
        let bookmark_auto_hide = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("自动隐藏"),
            None,
            None,
            mtm,
        );
        bookmark_auto_hide.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X + 122.0, y), NSSize::new(86.0, 20.0)));
        g.addSubview(&bookmark_auto_hide);
        y += 32.0;

        card_label(mtm, &g, "搜索引擎", y);
        let engine = NSPopUpButton::new(mtm);
        engine.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y), NSSize::new(CARD_CTRL_W, 26.0)));
        engine.addItemWithTitle(&NSString::from_str("必应"));
        engine.addItemWithTitle(&NSString::from_str("百度"));
        engine.setTag(TAG_FILL);
        g.addSubview(&engine);
        y += 36.0;

        card_label(mtm, &g, "主页（新标签页）", y);
        let homepage = NSTextField::new(mtm);
        homepage.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y + 1.0), NSSize::new(CARD_CTRL_W, 24.0)));
        homepage.setPlaceholderString(Some(&NSString::from_str("about:start 或任意网址")));
        if let Some(cell) = homepage.cell() {
            cell.setWraps(false);
            cell.setUsesSingleLineMode(true);
            cell.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingHead);
        }
        homepage.setTag(TAG_FILL);
        g.addSubview(&homepage);
        y += 36.0;
        let h = y + 10.0;
        g.setFrame(NSRect::new(NSPoint::new(CARD_X, outer), NSSize::new(CARD_W, h)));
        form.addSubview(&g);
        outer += h + CARD_GAP;

        // ---- 缓存与下载 ----
        let g = SettingsGroup::new(mtm);
        card_header(mtm, &g, "缓存与下载");
        y = 36.0;
        card_label(mtm, &g, "缓存模式", y);
        let cache = NSPopUpButton::new(mtm);
        cache.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y), NSSize::new(CARD_CTRL_W, 26.0)));
        cache.addItemWithTitle(&NSString::from_str("内存（重启清空缓存）"));
        cache.addItemWithTitle(&NSString::from_str("磁盘（重启保留缓存）"));
        cache.setTag(TAG_FILL);
        g.addSubview(&cache);
        y += 36.0;

        card_label(mtm, &g, "缓存容量", y);
        let slider = NSSlider::new(mtm);
        slider.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y + 2.0), NSSize::new(130.0, 24.0)));
        slider.setMinValue(1.0);
        slider.setMaxValue(80.0);
        slider.setContinuous(true);
        slider.setTarget(target);
        slider.setAction(Some(sel!(liteCacheSlider:)));
        slider.setTag(TAG_FLEX);
        g.addSubview(&slider);
        let slider_label = label(mtm, "", CARD_CTRL_X + 138.0, y + 4.0);
        slider_label.setFrame(NSRect::new(
            NSPoint::new(CARD_CTRL_X + 138.0, y + 4.0),
            NSSize::new(72.0, 20.0),
        ));
        slider_label.setTag(TAG_RIGHT);
        g.addSubview(&slider_label);
        y += 34.0;

        card_label(mtm, &g, "下载目录", y);
        let download_dir = NSTextField::new(mtm);
        download_dir.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y + 1.0), NSSize::new(130.0, 24.0)));
        // 单行显示：路径过长时从左侧截断，只露出最右端的目录名；
        // 点进输入框后可以移动光标/横向滚动查看左侧完整路径。
        download_dir.setEditable(true);
        download_dir.setSelectable(true);
        if let Some(cell) = download_dir.cell() {
            cell.setWraps(false);
            cell.setUsesSingleLineMode(true);
            cell.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingHead);
        }
        download_dir.setTag(TAG_FLEX);
        g.addSubview(&download_dir);
        let browse = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("浏览…"),
            target,
            Some(sel!(liteChooseDownloadDir:)),
            mtm,
        );
        browse.setFrame(NSRect::new(
            NSPoint::new(CARD_CTRL_X + 138.0, y),
            NSSize::new(72.0, 26.0),
        ));
        browse.setTag(TAG_RIGHT);
        g.addSubview(&browse);
        y += 36.0;

        let ask_dl = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("每次下载前询问保存位置"),
            None,
            None,
            mtm,
        );
        ask_dl.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
        ask_dl.setTag(TAG_WIDE);
        g.addSubview(&ask_dl);
        y += 30.0;
        let h = y + 10.0;
        g.setFrame(NSRect::new(NSPoint::new(CARD_X, outer), NSSize::new(CARD_W, h)));
        form.addSubview(&g);
        outer += h + CARD_GAP;

        // ---- 浏览器标识 ----
        let g = SettingsGroup::new(mtm);
        card_header(mtm, &g, "浏览器标识");
        y = 36.0;
        card_label(mtm, &g, "报给网站的名称", y);
        let ua = NSPopUpButton::new(mtm);
        ua.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y), NSSize::new(CARD_CTRL_W, 26.0)));
        for title in lite_core::ua::preset_titles_now(&installed_browsers()) {
            ua.addItemWithTitle(&NSString::from_str(&title));
        }
        ua.setTarget(target);
        ua.setAction(Some(sel!(liteUaPreset:)));
        ua.setTag(TAG_FILL);
        g.addSubview(&ua);
        let ua_custom = NSTextField::new(mtm);
        ua_custom.setFrame(NSRect::new(
            NSPoint::new(CARD_CTRL_X + CARD_CTRL_W - 52.0, y + 2.0),
            NSSize::new(52.0, 22.0),
        ));
        ua_custom.setPlaceholderString(Some(&NSString::from_str("版本")));
        ua_custom.setHidden(true);
        ua_custom.setTag(TAG_RIGHT);
        g.addSubview(&ua_custom);
        y += 34.0;

        // 兼容站点：小标题单独一行，下面是占满卡片宽度的站点列表（系统标签栏）。
        // 编辑框的高度随条目数变化（见 reflow_vertical），这里按 1 行（24）排基准。
        let ua_label = label_wide(mtm, "兼容站点", CARD_PAD, y, 372.0);
        ua_label.setTag(TAG_WIDE);
        g.addSubview(&ua_label);
        y += 26.0;
        let ua_sites = SiteListEditor::new(mtm);
        ua_sites.setFrame(NSRect::new(
            NSPoint::new(CARD_PAD, y),
            NSSize::new(372.0, 24.0),
        ));
        g.addSubview(&ua_sites);
        y += 24.0 + 8.0;

        let ua_note = label_wide(
            mtm,
            "兼容站点自动使用系统标识（解决 Cloudflare 验证）；其余站点按上方标识",
            CARD_PAD,
            y,
            372.0,
        );
        ua_note.setTextColor(Some(&gray(0.48)));
        // 说明允许换行（两行），窄宽度下也能读完整，不再截断后半句
        if let Some(c) = ua_note.cell() { c.setWraps(true); }
        ua_note.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 34.0)));
        ua_note.setTag(TAG_WIDE);
        g.addSubview(&ua_note);
        y += 38.0;
        let h = y + 10.0;
        g.setFrame(NSRect::new(NSPoint::new(CARD_X, outer), NSSize::new(CARD_W, h)));
        form.addSubview(&g);
        outer += h + CARD_GAP;

        // ---- 广告过滤 ----
        let g = SettingsGroup::new(mtm);
        card_header(mtm, &g, "广告过滤");
        y = 36.0;
        let adblock_enabled = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("启用广告过滤"),
            None,
            None,
            mtm,
        );
        adblock_enabled.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
        adblock_enabled.setTag(TAG_WIDE);
        g.addSubview(&adblock_enabled);
        y += 30.0;

        let sub_label = label(mtm, "规则订阅", CARD_PAD, y + 4.0);
        sub_label.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y + 4.0), NSSize::new(70.0, 20.0)));
        g.addSubview(&sub_label);
        let adblock_subs = NSTextField::new(mtm);
        adblock_subs.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y + 1.0), NSSize::new(CARD_CTRL_W, 24.0)));
        // 单行不自动换行：长地址截头露尾，点进去可移动光标看全（同下载目录）
        if let Some(cell) = adblock_subs.cell() {
            cell.setWraps(false);
            cell.setUsesSingleLineMode(true);
            cell.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingHead);
        }
        adblock_subs.setTag(TAG_FILL);
        g.addSubview(&adblock_subs);
        y += 34.0;

        let adblock_rules = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("编辑自定义规则…"),
            target,
            Some(sel!(liteAdblockRules:)),
            mtm,
        );
        adblock_rules.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(150.0, 28.0)));
        g.addSubview(&adblock_rules);
        let adblock_update = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("更新规则"),
            target,
            Some(sel!(liteAdblockUpdate:)),
            mtm,
        );
        adblock_update.setFrame(NSRect::new(NSPoint::new(CARD_PAD + 158.0, y), NSSize::new(90.0, 28.0)));
        g.addSubview(&adblock_update);
        y += 34.0;

        let adblock_status = NSTextField::new(mtm);
        adblock_status.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
        adblock_status.setEditable(false);
        adblock_status.setBezeled(false);
        adblock_status.setDrawsBackground(false);
        adblock_status.setStringValue(&NSString::from_str(""));
        adblock_status.setTag(TAG_WIDE);
        g.addSubview(&adblock_status);
        y += 22.0;

        let adblock_note = label_wide(mtm, "规则更新后对新打开的标签生效", CARD_PAD, y, 372.0);
        adblock_note.setTextColor(Some(&gray(0.48)));
        adblock_note.setTag(TAG_WIDE);
        g.addSubview(&adblock_note);
        y += 26.0;

        // 过滤类型：不勾选的那一类不过滤；白名单站点整个不过滤
        let types_label = label_wide(mtm, "过滤类型（不勾选的不拦截）", CARD_PAD, y, 372.0);
        types_label.setTag(TAG_WIDE);
        g.addSubview(&types_label);
        y += 24.0;
        let type_checkbox = |title: &str, y: f64| -> Retained<NSButton> {
            let b = NSButton::checkboxWithTitle_target_action(
                &NSString::from_str(title),
                None,
                None,
                mtm,
            );
            b.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
            b.setTag(TAG_WIDE);
            g.addSubview(&b);
            b
        };
        let adblock_type_image = type_checkbox("拦截图片", y);
        y += 24.0;
        let adblock_type_script = type_checkbox("拦截脚本", y);
        y += 24.0;
        let adblock_type_media = type_checkbox("拦截音视频", y);
        y += 24.0;
        let adblock_type_other = type_checkbox("拦截接口与其它请求（XHR、样式、字体等）", y);
        y += 24.0;
        let adblock_type_hide = type_checkbox("隐藏页面元素（广告位）", y);
        y += 30.0;

        let awl_label = label_wide(mtm, "广告过滤白名单", CARD_PAD, y, 372.0);
        awl_label.setTag(TAG_WIDE);
        g.addSubview(&awl_label);
        y += 26.0;
        let adblock_whitelist = SiteListEditor::new(mtm);
        adblock_whitelist.setFrame(NSRect::new(
            NSPoint::new(CARD_PAD, y),
            NSSize::new(372.0, 24.0),
        ));
        g.addSubview(&adblock_whitelist);
        y += 24.0 + 8.0;
        let awl_note = label_wide(
            mtm,
            "这些站点不启用广告过滤（拦截和隐藏都不生效）；写域名即含子域名（如 bilibili.com）",
            CARD_PAD,
            y,
            372.0,
        );
        awl_note.setTextColor(Some(&gray(0.48)));
        if let Some(c) = awl_note.cell() { c.setWraps(true); }
        awl_note.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 34.0)));
        awl_note.setTag(TAG_WIDE);
        g.addSubview(&awl_note);
        y += 38.0;
        let h = y + 10.0;
        g.setFrame(NSRect::new(NSPoint::new(CARD_X, outer), NSSize::new(CARD_W, h)));
        form.addSubview(&g);
        outer += h + CARD_GAP;

        // ---- 隐私与性能 ----
        let g = SettingsGroup::new(mtm);
        card_header(mtm, &g, "隐私与性能");
        y = 36.0;
        card_label(mtm, &g, "后台标签休眠", y);
        let tab_sleep = NSPopUpButton::new(mtm);
        tab_sleep.setFrame(NSRect::new(NSPoint::new(CARD_CTRL_X, y), NSSize::new(CARD_CTRL_W, 26.0)));
        for title in lite_core::tab_sleep::titles() {
            tab_sleep.addItemWithTitle(&NSString::from_str(&title));
        }
        tab_sleep.setTag(TAG_FILL);
        g.addSubview(&tab_sleep);
        y += 36.0;
        let sleep_note = label_wide(
            mtm,
            "超过设定时长没看或内存紧张时释放页面内存，切回时重新加载；播放音视频的标签不会休眠",
            CARD_PAD,
            y,
            372.0,
        );
        sleep_note.setTextColor(Some(&gray(0.48)));
        if let Some(c) = sleep_note.cell() { c.setWraps(true); }
        sleep_note.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 34.0)));
        sleep_note.setTag(TAG_WIDE);
        g.addSubview(&sleep_note);
        y += 38.0;

        let persist_cookies = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("Cookie 持久化保存（重启后保持登录）"),
            None,
            None,
            mtm,
        );
        persist_cookies.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
        persist_cookies.setTag(TAG_WIDE);
        g.addSubview(&persist_cookies);
        y += 30.0;

        let persist_localstorage = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("localStorage 持久化保存（重启后保留站点本地数据）"),
            None,
            None,
            mtm,
        );
        persist_localstorage.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
        persist_localstorage.setTag(TAG_WIDE);
        g.addSubview(&persist_localstorage);
        y += 26.0;

        let persist_note = label_wide(mtm, "白名单域名一律持久化、黑名单域名一律不落盘，不受以上两个开关影响；开关只作用于其它常规域名。", CARD_PAD, y, 372.0);
        persist_note.setFont(Some(&*NSFont::systemFontOfSize(11.0)));
        persist_note.setTextColor(Some(&gray(0.48)));
        if let Some(c) = persist_note.cell() { c.setWraps(true); }
        persist_note.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 30.0)));
        persist_note.setTag(TAG_WIDE);
        g.addSubview(&persist_note);
        y += 36.0;

        let history_enabled = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("记录浏览历史（地址与标题加密存储，可随时清空）"),
            None,
            None,
            mtm,
        );
        history_enabled.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
        history_enabled.setTag(TAG_WIDE);
        g.addSubview(&history_enabled);
        y += 30.0;

        // 清理白名单：小标题单独一行，下面是占满卡片宽度的站点列表（同「兼容站点」）
        let wl_label = label_wide(mtm, "清理白名单", CARD_PAD, y, 372.0);
        wl_label.setTag(TAG_WIDE);
        g.addSubview(&wl_label);
        y += 26.0;
        let whitelist = SiteListEditor::new(mtm);
        whitelist.setFrame(NSRect::new(
            NSPoint::new(CARD_PAD, y),
            NSSize::new(372.0, 24.0),
        ));
        g.addSubview(&whitelist);
        y += 24.0 + 8.0;
        let wl_note = label_wide(
            mtm,
            "清空历史 / 清除 Cookie 与缓存时保留这些域名；*. 开头包含所有子域名",
            CARD_PAD,
            y,
            372.0,
        );
        wl_note.setTextColor(Some(&gray(0.48)));
        if let Some(c) = wl_note.cell() { c.setWraps(true); }
        wl_note.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 34.0)));
        wl_note.setTag(TAG_WIDE);
        g.addSubview(&wl_note);
        y += 38.0;

        // 历史黑名单：其中域名永远不记录/保留历史；Cookie 是否保留可选
        let bl_label = label_wide(mtm, "历史黑名单", CARD_PAD, y, 372.0);
        bl_label.setTag(TAG_WIDE);
        g.addSubview(&bl_label);
        y += 26.0;
        let blacklist = SiteListEditor::new(mtm);
        blacklist.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 24.0)));
        g.addSubview(&blacklist);
        y += 24.0 + 8.0;
        let blacklist_keep = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("保留黑名单域名的 Cookie"), None, None, mtm);
        blacklist_keep.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 20.0)));
        blacklist_keep.setTag(TAG_WIDE);
        g.addSubview(&blacklist_keep);
        y += 26.0;
        let bl_note = label_wide(
            mtm,
            "黑名单域名永远不记录 / 不保留历史；保存时清除其已有历史。勾选则保留其 Cookie",
            CARD_PAD,
            y,
            372.0,
        );
        bl_note.setTextColor(Some(&gray(0.48)));
        if let Some(c) = bl_note.cell() { c.setWraps(true); }
        bl_note.setFrame(NSRect::new(NSPoint::new(CARD_PAD, y), NSSize::new(372.0, 34.0)));
        bl_note.setTag(TAG_WIDE);
        g.addSubview(&bl_note);
        y += 38.0;
        let h = y + 10.0;
        g.setFrame(NSRect::new(NSPoint::new(CARD_X, outer), NSSize::new(CARD_W, h)));
        form.addSubview(&g);
        outer += h + FORM_BOTTOM;

        // 记下纵向重排的基准（此时站点列表编辑框都是 1 行高），并接上高度变化回调
        for card in form.subviews().iter() {
            let group = as_group(&card);
            let iv = group.ivars();
            *iv.base.borrow_mut() = card.subviews().iter().map(|v| v.frame()).collect();
            iv.base_h.set(card.frame().size.height);
        }
        wire_editors(&form);

        form.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, outer)));

        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0 - FOOTER_H)),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setBorderType(objc2_app_kit::NSBorderType::NoBorder);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&NSColor::whiteColor());
        scroll.setDocumentView(Some(&form));

        // 固定底栏：不随表单滚动，按钮靠右
        let footer = SettingsFooter::new(mtm);
        footer.setFrame(NSRect::new(
            NSPoint::new(0.0, 700.0 - FOOTER_H),
            NSSize::new(440.0, FOOTER_H),
        ));
        let save = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("保存"),
            target,
            Some(sel!(liteSaveSettings:)),
            mtm,
        );
        save.setFrame(NSRect::new(NSPoint::new(440.0 - 20.0 - 80.0, 11.0), NSSize::new(80.0, 30.0)));
        save.setKeyEquivalent(&NSString::from_str("\r"));
        footer.addSubview(&save);
        let cancel = NSButton::buttonWithTitle_target_action(
            &NSString::from_str("取消"),
            target,
            Some(sel!(liteCancelSettings:)),
            mtm,
        );
        cancel.setFrame(NSRect::new(
            NSPoint::new(440.0 - 20.0 - 80.0 - 8.0 - 80.0, 11.0),
            NSSize::new(80.0, 30.0),
        ));
        cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        footer.addSubview(&cancel);

        root.addSubview(&scroll);
        root.addSubview(&footer);
        root.layout_children();

        SettingsWindow {
            root: root.into_super(),
            auto_switch,
            new_tab_links,
            bookmark_bar,
            bookmark_auto_hide,
            whitelist,
            blacklist,
            blacklist_keep,
            engine,
            homepage,
            cache,
            slider,
            slider_label,
            download_dir,
            ask_dl,
            adblock_enabled,
            adblock_type_image,
            adblock_type_script,
            adblock_type_media,
            adblock_type_other,
            adblock_type_hide,
            adblock_whitelist,
            tab_sleep,
            persist_cookies,
            persist_localstorage,
            history_enabled,
            adblock_status,
            adblock_subs,
            ua,
            ua_custom,
            ua_sites,
            scroll,
        }
    }
}

/// 保存：读控件 → 更新 Prefs → 写盘 → 关窗
fn save_and_close_impl() {
    with_cur(|slot| {
        let Some(sw) = slot.as_ref() else { return };
        // 按钮动作发生时字段编辑器往往还活着：先提交两个尾段，再读取控件。
        sw.ua_sites.commit_editing();
        sw.whitelist.commit_editing();
        sw.blacklist.commit_editing();
        sw.adblock_whitelist.commit_editing();
        let auto = sw.auto_switch.state() == 1;
        let engine = if sw.engine.indexOfSelectedItem() == 1 { "baidu" } else { "bing" };
        let homepage = sw.homepage.stringValue().to_string();
        let cache = if sw.cache.indexOfSelectedItem() == 1 { "disk" } else { "memory" };
        let dd = sw.download_dir.stringValue().to_string();
        let ask_dl = sw.ask_dl.state() == 1;
        let adblock_enabled = sw.adblock_enabled.state() == 1;
        let adblock_types = lite_core::adblock::FilterTypes {
            image: sw.adblock_type_image.state() == 1,
            script: sw.adblock_type_script.state() == 1,
            media: sw.adblock_type_media.state() == 1,
            other: sw.adblock_type_other.state() == 1,
            hide: sw.adblock_type_hide.state() == 1,
        };
        let adblock_whitelist = lite_core::site_list::parse_input(
            &sw.adblock_whitelist.value().join(" "),
        )
        .join(" ");
        let (was_adblock_enabled, was_adblock_types, was_adblock_whitelist) = with_shell(|sh| {
            let p = sh.prefs.borrow();
            (
                p.adblock_enabled,
                p.adblock_types,
                p.adblock_whitelist.clone(),
            )
        })
        .unwrap_or((false, lite_core::adblock::FilterTypes::all(), String::new()));
        let tab_sleep = lite_core::tab_sleep::minutes_at(
            sw.tab_sleep.indexOfSelectedItem().max(0) as usize,
        );
        let persist_cookies = sw.persist_cookies.state() == 1;
        let persist_localstorage = sw.persist_localstorage.state() == 1;
        let history_enabled = sw.history_enabled.state() == 1;
        let new_tab_links = sw.new_tab_links.state() == 1;
        let bookmark_bar = sw.bookmark_bar.state() == 1;
        // 持久化边界不依赖 AppKit 委托一定先发生：两份列表都重新规范化、去重。
        let ua_sites = lite_core::site_list::parse_input(&sw.ua_sites.value().join(" ")).join(" ");
        let clear_whitelist =
            lite_core::site_list::parse_input(&sw.whitelist.value().join(" ")).join(" ");
        let blacklist =
            lite_core::site_list::parse_input(&sw.blacklist.value().join(" ")).join(" ");
        let blacklist_keep = sw.blacklist_keep.state() == 1;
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
                p.ask_download_path = ask_dl;
                p.adblock_enabled = adblock_enabled;
                p.adblock_types = adblock_types;
                p.adblock_whitelist = adblock_whitelist.clone();
                p.tab_sleep_minutes = tab_sleep;
                p.persist_cookies = persist_cookies;
                p.persist_localstorage = persist_localstorage;
                p.history_enabled = history_enabled;
                p.new_tab_links = new_tab_links;
                p.bookmark_bar_auto_hide = sw.bookmark_auto_hide.state() == 1;
                p.clear_whitelist = clear_whitelist;
                p.blacklist = blacklist.clone();
                p.blacklist_keep_cookies = blacklist_keep;
                let subs = sw.adblock_subs.stringValue().to_string();
                let subs = subs.split_whitespace().collect::<Vec<_>>().join(" ");
                if !subs.is_empty() {
                    p.adblock_subscriptions = subs;
                }
                // 浏览器标识：下拉序号 → 预设；"自定义"时才采用输入框里的版本号
                let preset = Preset::from_index(ua_index.max(0) as usize, p.ua_custom_major);
                p.ua_preset = preset.key().to_string();
                if let (Preset::Custom(_), Some(n)) = (preset, ua_custom) {
                    p.ua_custom_major = n;
                }
                p.ua_system_sites = ua_sites.clone();
                p.save();
            }
            // 黑名单：清除已有历史；不保留 Cookie 时一并清除其 Cookie
            let bl_rules = lite_core::whitelist::parse(&blacklist);
            if !bl_rules.is_empty() {
                if let Some(h) = sh.history.borrow().as_ref() {
                    h.remove_matching(&bl_rules);
                }
                crate::history_panel::invalidate_for(sh.id);
                if !blacklist_keep {
                    crate::cookies::purge_matching(&sh.data_store, &bl_rules);
                }
            }
            // 浏览器标识对已开标签即时生效（后续请求用新标识，不重载页面）
            sh.apply_user_agent_all();
            sh.set_history_enabled(history_enabled);
            // 收藏栏开关即时生效（展开/收起并触发布局）
            sh.set_bookmark_bar_visible(bookmark_bar);
            // 持久化三档策略：白名单一律存、黑名单一律不存、常规域跟开关。
            // Cookie：按策略过滤后立即落盘；没有任何可存域时删掉备份文件
            crate::cookies::start(&sh.data_store);
            crate::cookies::flush_blocking(&sh.data_store);
            if !persist_cookies && sh.prefs.borrow().clear_whitelist.trim().is_empty() {
                crate::cookies::clear_persisted();
            }
            // localStorage 快照：黑名单一律删除；开关关掉时删常规域（白名单保留）
            crate::localstore::remove_matching(&bl_rules);
            if !persist_localstorage {
                let wl_rules = lite_core::whitelist::parse(&sh.prefs.borrow().clear_whitelist);
                crate::localstore::clear_except(&wl_rules);
            }
            // 磁盘模式：按新策略清除不允许持久化的域（启动/退出也会各清一次）
            crate::cookies::enforce_disk_policy(&sh.data_store);
        });
        // 广告过滤的开关 / 类型 / 白名单变了：按新设置重新编译规则（新标签、刷新后生效）
        if was_adblock_enabled != adblock_enabled
            || was_adblock_types != adblock_types
            || was_adblock_whitelist != adblock_whitelist
        {
            crate::adblock::reload();
        }
    });
    crate::drawer::hide_settings();
}

pub fn close() {
    crate::drawer::hide_settings();
}

// ============ 广告过滤 ============

/// 刷新设置窗口里的广告过滤状态（设置窗口没开着时无操作；由 0.3 秒轮询调用）
fn refresh_adblock_status_impl() {
    // 设置抽屉关着就不刷（0.3s 轮询里被调用，别给不可见 UI 做功）
    if drawer_hidden() {
        return;
    }
    with_cur(|slot| {
        let Some(sw) = slot.as_ref() else { return };
        let (count, updated, error, running) = crate::adblock::status();
        let text = if running {
            "正在更新规则…".to_string()
        } else if let Some(e) = error {
            format!("⚠ {e}")
        } else if count > 0 {
            match updated {
                Some(t) => format!("已加载 {count} 条 · {}", fmt_time(t)),
                None => format!("已加载 {count} 条"),
            }
        } else {
            "未加载".to_string()
        };
        if sw.adblock_status.stringValue().to_string() != text {
            sw.adblock_status.setStringValue(&NSString::from_str(&text));
        }
    });
}

/// 当前的订阅地址：优先用设置窗口输入框里尚未保存的值
fn current_subscriptions() -> String {
    let from_ui = with_cur(|slot| {
        slot.as_ref().map(|sw| sw.adblock_subs.stringValue().to_string())
    });
    if let Some(v) = from_ui {
        if !v.trim().is_empty() {
            return v;
        }
    }
    with_shell(|sh| sh.prefs.borrow().adblock_subscriptions.clone()).unwrap_or_default()
}

/// 手动更新规则：订阅地址（输入框/设置）+ 自定义规则文件 → 后台下载并转换
fn update_adblock_impl() {
    let subs = current_subscriptions();
    let custom =
        std::fs::read_to_string(lite_core::paths::config_dir().join("adblock/custom.txt"))
            .unwrap_or_default();
    crate::adblock::update(&subs, &custom);
    refresh_adblock_status_impl();
}

/// 用系统默认编辑器打开自定义规则文件（不存在则创建一个带说明的空文件）
fn edit_custom_rules_impl() {
    let dir = lite_core::paths::config_dir().join("adblock");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("custom.txt");
    if !path.exists() {
        let template = "! 自定义广告过滤规则（Adblock Plus 语法），保存后回到设置点「更新规则」生效。\n! 例：\n! ||ads.example.com^\n! example.com##.ad-banner\n";
        let _ = std::fs::write(&path, template);
    }
    let url =
        objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let _ = objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&url);
}

fn fmt_time(secs: u64) -> String {
    unsafe {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!(
            "{}-{:02}-{:02} {:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_stack_below_each_other_with_their_gaps() {
        let gaps = [CARD_GAP, CARD_GAP, FORM_BOTTOM];
        let (ys, h) = stack_cards(&[100.0, 80.0, 50.0], &[0.0; 3], &gaps);
        assert_eq!(ys, vec![16.0, 128.0, 220.0]);
        assert_eq!(h, 274.0);
    }

    #[test]
    fn taller_cards_push_the_rest_down() {
        let gaps = [CARD_GAP, CARD_GAP, FORM_BOTTOM];
        let (ys, h) = stack_cards(&[100.0, 80.0, 50.0], &[64.0, 0.0, 32.0], &gaps);
        assert_eq!(ys, vec![16.0, 192.0, 284.0]);
        assert_eq!(h, 370.0);
    }

    #[test]
    fn no_cards_leaves_only_the_top_margin() {
        assert_eq!(stack_cards(&[], &[], &[]), (Vec::new(), FORM_TOP));
    }
}

// ============ 多窗口入口：原名作用于活动窗，_for 作用于指定窗 ============
#[allow(dead_code)]
pub fn refresh_values() { set_context(active_win()); refresh_values_impl(); }
#[allow(dead_code)]
pub fn refresh_values_for(win: u64) { set_context(win); refresh_values_impl(); }
#[allow(dead_code)]
pub fn update_slider_label() { set_context(active_win()); update_slider_label_impl(); }
#[allow(dead_code)]
pub fn update_slider_label_for(win: u64) { set_context(win); update_slider_label_impl(); }
#[allow(dead_code)]
pub fn update_ua_fields() { set_context(active_win()); update_ua_fields_impl(); }
#[allow(dead_code)]
pub fn update_ua_fields_for(win: u64) { set_context(win); update_ua_fields_impl(); }
#[allow(dead_code)]
pub fn relayout_form() { set_context(active_win()); relayout_form_impl(); }
#[allow(dead_code)]
pub fn relayout_form_for(win: u64) { set_context(win); relayout_form_impl(); }
#[allow(dead_code)]
pub fn sync_bm_auto_hide_enabled() { set_context(active_win()); sync_bm_auto_hide_enabled_impl(); }
#[allow(dead_code)]
pub fn sync_bm_auto_hide_enabled_for(win: u64) { set_context(win); sync_bm_auto_hide_enabled_impl(); }
#[allow(dead_code)]
pub fn choose_download_dir() { set_context(active_win()); choose_download_dir_impl(); }
#[allow(dead_code)]
pub fn choose_download_dir_for(win: u64) { set_context(win); choose_download_dir_impl(); }
#[allow(dead_code)]
pub fn save_and_close() { set_context(active_win()); save_and_close_impl(); }
#[allow(dead_code)]
pub fn save_and_close_for(win: u64) { set_context(win); save_and_close_impl(); }
#[allow(dead_code)]
pub fn refresh_adblock_status() { set_context(active_win()); refresh_adblock_status_impl(); }
#[allow(dead_code)]
pub fn refresh_adblock_status_for(win: u64) { set_context(win); refresh_adblock_status_impl(); }
#[allow(dead_code)]
pub fn update_adblock() { set_context(active_win()); update_adblock_impl(); }
#[allow(dead_code)]
pub fn update_adblock_for(win: u64) { set_context(win); update_adblock_impl(); }
#[allow(dead_code)]
pub fn edit_custom_rules() { set_context(active_win()); edit_custom_rules_impl(); }
#[allow(dead_code)]
pub fn edit_custom_rules_for(win: u64) { set_context(win); edit_custom_rules_impl(); }
#[allow(dead_code)]
pub fn debug_layout() -> (f64, Vec<f64>, Vec<(&'static str, f64, f64)>) { set_context(active_win()); debug_layout_impl() }
#[allow(dead_code)]
pub fn debug_layout_for(win: u64) -> (f64, Vec<f64>, Vec<(&'static str, f64, f64)>) { set_context(win); debug_layout_impl() }
#[allow(dead_code)]
pub fn debug_select_ua_custom(custom: bool) { set_context(active_win()); debug_select_ua_custom_impl(custom); }
#[allow(dead_code)]
pub fn debug_select_ua_custom_for(win: u64, custom: bool) { set_context(win); debug_select_ua_custom_impl(custom); }
#[allow(dead_code)]
pub fn debug_subs_single_line() -> (bool, bool) { set_context(active_win()); debug_subs_single_line_impl() }
#[allow(dead_code)]
pub fn debug_subs_single_line_for(win: u64) -> (bool, bool) { set_context(win); debug_subs_single_line_impl() }
#[allow(dead_code)]
pub fn debug_bm_checkboxes() -> (NSRect, NSRect) { set_context(active_win()); debug_bm_checkboxes_impl() }
#[allow(dead_code)]
pub fn debug_bm_checkboxes_for(win: u64) -> (NSRect, NSRect) { set_context(win); debug_bm_checkboxes_impl() }
#[allow(dead_code)]
pub fn debug_download_field() -> (bool, bool, usize, bool) { set_context(active_win()); debug_download_field_impl() }
#[allow(dead_code)]
pub fn debug_download_field_for(win: u64) -> (bool, bool, usize, bool) { set_context(win); debug_download_field_impl() }
#[allow(dead_code)]
pub fn debug_form_height() -> f64 { set_context(active_win()); debug_form_height_impl() }
#[allow(dead_code)]
pub fn debug_form_height_for(win: u64) -> f64 { set_context(win); debug_form_height_impl() }
#[allow(dead_code)]
pub fn debug_site_editor(n: usize) -> Option<Retained<SiteListEditor>> { set_context(active_win()); debug_site_editor_impl(n) }
#[allow(dead_code)]
pub fn debug_site_editor_for(win: u64, n: usize) -> Option<Retained<SiteListEditor>> { set_context(win); debug_site_editor_impl(n) }
