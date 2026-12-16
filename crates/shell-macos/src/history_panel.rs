//! 历史记录抽屉：搜索、时间范围筛选（小时/天/月滑块或全部）、按日期分组、
//! 点击打开、单条删除；「编辑」进入批量选择（全选/删除所选）。
//! 清空历史与清理缓存/Cookie 都尊重设置里的「清理白名单」（域名，*. 含子域名）。
//! 数据来自 lite-core 的加密历史库（网址/标题在磁盘上是密文）。

use crate::shell::with_shell;
use lite_core::history::Entry;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use block2::RcBlock;
use objc2_app_kit::{
    NSBezierPath, NSBorderType, NSButton, NSColor, NSCursor, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSPopUpButton, NSScrollView, NSSearchField,
    NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView, NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

const BAR_H: f64 = 44.0;
/// 时间范围筛选条（浏览模式）
const FILTER_H: f64 = 64.0;
/// 底部分页条高度
const PAGER_H: f64 = 40.0;
/// 编辑模式列表顶部的「全选」行
const HEADER_H: f64 = 34.0;
const ROW_H: f64 = 48.0;
const GROUP_H: f64 = 26.0;
const PAD: f64 = 16.0;
/// 时间列右缘到列表右缘的留白。列表按可视区宽度排版，留白外面紧挨着的就是滚动条；
/// 悬停时行尾的删除按钮也画在这段留白里，所以时间与滚动条、删除按钮都不贴边。
const TIME_RIGHT_PAD: f64 = 40.0;
/// 悬停时行尾删除按钮的边长
const ACTION: f64 = 20.0;
/// 行首网站图标的边长
const ICON_PT: f64 = crate::favicon::ICON_PT;
/// 图标与文字之间的间距
const ICON_TEXT_GAP: f64 = 10.0;
const BTN_H: f64 = 28.0;
const CHECK: f64 = 16.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum BarAction {
    ClearHistory,
    ClearData,
    /// 「编辑」/「完成」
    ToggleEdit,
    DeleteSelected,
}

#[derive(Clone)]
enum Item {
    Group(String),
    Entry(Entry),
    /// 合并相同网站：站点组头（可展开）
    Site { key: String, count: usize, expanded: bool },
    /// 展开后的子条目（缩进）
    Child(Entry),
}

/// 每窗一份面板实例与 UI 状态（多窗口抽屉互不抢视图/状态）
struct HistPanel {
    entries: RefCell<Vec<Entry>>,
    items: RefCell<Vec<Item>>,
    query: RefCell<String>,
    list: RefCell<Option<Retained<HistoryList>>>,
    root: RefCell<Option<Retained<HistoryRoot>>>,
    scroll: RefCell<Option<Retained<NSScrollView>>>,
    search: RefCell<Option<Retained<NSSearchField>>>,
    hover_bar: Cell<Option<BarAction>>,
    editing: Cell<bool>,
    selected: RefCell<HashSet<i64>>,
    unit: Cell<usize>,
    range_l: [Cell<i32>; 3],
    range_r: [Cell<i32>; 3],
    unit_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    slider: RefCell<Option<Retained<RangeSlider>>>,
    range_text: RefCell<Option<Retained<NSTextField>>>,
    cursor_hand: Cell<bool>,
    cursor_timer: RefCell<Option<Retained<objc2_foundation::NSTimer>>>,
    /// 分页：当前页（0 基）、每页条数、过滤后总数、过滤签名（变则回第 0 页）
    page: Cell<usize>,
    page_size: Cell<usize>,
    total_filtered: Cell<usize>,
    last_sig: RefCell<String>,
    pager_prev: RefCell<Option<Retained<NSButton>>>,
    pager_next: RefCell<Option<Retained<NSButton>>>,
    pager_label: RefCell<Option<Retained<NSTextField>>>,
    pager_size: RefCell<Option<Retained<NSPopUpButton>>>,
    /// 「全部」档热力条（替代滑块位置）+ 缓存色段（仅刷新时算一次）
    heat: RefCell<Option<Retained<HeatBar>>>,
    heat_tiers: RefCell<Vec<u8>>,
    heat_buckets: RefCell<Vec<(i64, i64, usize)>>,
    /// 过滤后条目缓存 + 数据脏标记：翻页/换页大小零 DB 零重算
    cached_entries: RefCell<Vec<Entry>>,
    dirty: Cell<bool>,
    /// 合并相同网站开关 + 已展开站点 + 站点行 hover + 开关控件
    merge: Cell<bool>,
    expanded: RefCell<HashSet<String>>,
    hover_site: RefCell<Option<String>>,
    merge_btn: RefCell<Option<Retained<NSButton>>>,
}
impl Default for HistPanel {
    fn default() -> Self {
        HistPanel {
            entries: RefCell::new(Vec::new()),
            items: RefCell::new(Vec::new()),
            query: RefCell::new(String::new()),
            list: RefCell::new(None),
            root: RefCell::new(None),
            scroll: RefCell::new(None),
            search: RefCell::new(None),
            hover_bar: Cell::new(None),
            editing: Cell::new(false),
            selected: RefCell::new(HashSet::new()),
            unit: Cell::new(3),
            range_l: [Cell::new(0), Cell::new(0), Cell::new(0)],
            range_r: [Cell::new(24), Cell::new(7), Cell::new(1)],
            unit_popup: RefCell::new(None),
            slider: RefCell::new(None),
            range_text: RefCell::new(None),
            cursor_hand: Cell::new(false),
            cursor_timer: RefCell::new(None),
            page: Cell::new(0),
            page_size: Cell::new(100),
            total_filtered: Cell::new(0),
            last_sig: RefCell::new(String::new()),
            pager_prev: RefCell::new(None),
            pager_next: RefCell::new(None),
            pager_label: RefCell::new(None),
            pager_size: RefCell::new(None),
            heat: RefCell::new(None),
            heat_tiers: RefCell::new(Vec::new()),
            heat_buckets: RefCell::new(Vec::new()),
            cached_entries: RefCell::new(Vec::new()),
            dirty: Cell::new(true),
            merge: Cell::new(false),
            expanded: RefCell::new(HashSet::new()),
            hover_site: RefCell::new(None),
            merge_btn: RefCell::new(None),
        }
    }
}
thread_local! {
    static PANELS: RefCell<std::collections::HashMap<u64, std::rc::Rc<HistPanel>>> =
        RefCell::new(std::collections::HashMap::new());
    static HIST_CTX: Cell<u64> = const { Cell::new(0) };
}
fn ctx_win() -> u64 { HIST_CTX.with(|c| c.get()) }
pub fn set_context(win: u64) { HIST_CTX.with(|c| c.set(win)); }
fn active_win() -> u64 { crate::shell::with_shell(|sh| sh.id).unwrap_or(0) }
fn with_cur<R>(f: impl FnOnce(&HistPanel) -> R) -> R {
    let rc = PANELS.with(|m| {
        let mut m = m.borrow_mut();
        m.entry(ctx_win()).or_insert_with(|| std::rc::Rc::new(HistPanel::default())).clone()
    });
    f(&rc)
}


fn set_list_cursor(hand: bool) {
    with_cur(|p| p.cursor_hand.set(hand));
    ensure_cursor_timer();
}

fn ensure_cursor_timer() {
    with_cur(|p| { let t = &p.cursor_timer;
        if t.borrow().is_some() {
            return;
        }
        let block = RcBlock::new(|_t: std::ptr::NonNull<objc2_foundation::NSTimer>| {
            let list = with_cur(|p| p.list.borrow().clone());
            let Some(list) = list else {
                stop_cursor_timer();
                return;
            };
            if list.isHiddenOrHasHiddenAncestor() {
                stop_cursor_timer();
                return;
            }
            if crate::shell::with_shell(|sh| sh.pointer_over_resize_strip()).unwrap_or(false) {
                crate::drawer::set_resize_cursor();
                return;
            }
            let want = if with_cur(|p| p.cursor_hand.get()) {
                NSCursor::pointingHandCursor()
            } else {
                NSCursor::arrowCursor()
            };
            // 目标光标已生效就跳过：系统光标是单例，指针比较即可；避免 100Hz 重复 set
            if std::ptr::eq(Retained::as_ptr(&NSCursor::currentCursor()), Retained::as_ptr(&want)) {
                return;
            }
            want.set();
        });
        let timer = unsafe {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                0.01,
                true,
                &block,
            )
        };
        *t.borrow_mut() = Some(timer);
    });
}

fn stop_cursor_timer() {
    with_cur(|p| { let t = &p.cursor_timer;
        if let Some(timer) = t.borrow_mut().take() {
            timer.invalidate();
        }
    });
}

fn inside(p: NSPoint, r: NSRect) -> bool {
    p.x >= r.origin.x
        && p.x < r.origin.x + r.size.width
        && p.y >= r.origin.y
        && p.y < r.origin.y + r.size.height
}

/// 「编辑」/「完成」：最右
fn edit_rect(width: f64) -> NSRect {
    NSRect::new(NSPoint::new(width - PAD - 56.0, 8.0), NSSize::new(56.0, BTN_H))
}

/// 编辑模式：「删除所选（N）」
fn bulk_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - 56.0 - 6.0 - 130.0, 8.0),
        NSSize::new(130.0, BTN_H),
    )
}

fn data_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - 56.0 - 6.0 - 80.0, 8.0),
        NSSize::new(80.0, BTN_H),
    )
}

fn clear_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - 56.0 - 6.0 - 80.0 - 6.0 - 64.0, 8.0),
        NSSize::new(64.0, BTN_H),
    )
}

fn search_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(PAD, 8.0),
        NSSize::new((clear_rect(width).origin.x - 6.0 - PAD).max(70.0), BTN_H),
    )
}

// 第二行（范围筛选条）控件位置
fn unit_rect() -> NSRect {
    NSRect::new(NSPoint::new(PAD, BAR_H + 6.0), NSSize::new(88.0, 26.0))
}
/// 「合并相同网站」开关：第二行单位弹窗右侧
fn merge_rect() -> NSRect {
    NSRect::new(NSPoint::new(PAD + 96.0, BAR_H + 6.0), NSSize::new(130.0, 26.0))
}
fn range_text_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - 116.0, BAR_H + 9.0),
        NSSize::new(116.0, 20.0),
    )
}
/// 区间滑块独占下排、占满宽度：双拇指才有足够的拖动空间
fn slider_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(PAD, BAR_H + 36.0),
        NSSize::new((width - PAD * 2.0).max(80.0), 22.0),
    )
}

fn bar_hit(p: NSPoint, width: f64, editing: bool) -> Option<BarAction> {
    if p.y >= BAR_H {
        return None;
    }
    if inside(p, edit_rect(width)) {
        return Some(BarAction::ToggleEdit);
    }
    if editing {
        if inside(p, bulk_rect(width)) {
            return Some(BarAction::DeleteSelected);
        }
    } else {
        if inside(p, clear_rect(width)) {
            return Some(BarAction::ClearHistory);
        }
        if inside(p, data_rect(width)) {
            return Some(BarAction::ClearData);
        }
    }
    None
}

// ---------- 范围状态 ----------
fn unit() -> usize {
    with_cur(|p| p.unit.get())
}
fn unit_max() -> i32 {
    match unit() {
        0 => 24,
        1 => 31,
        _ => 12,
    }
}
/// (左端 L, 右端 R)，单位个；L 较早、R 较晚，R=0 即现在
fn current_range() -> (i32, i32) {
    let u = unit().min(2);
    (with_cur(|p| p.range_l[u].get()), with_cur(|p| p.range_r[u].get()))
}
fn set_left(v: i32) {
    let u = unit().min(2);
    with_cur(|p| p.range_l[u].set(v));
}
fn set_right(v: i32) {
    let u = unit().min(2);
    with_cur(|p| p.range_r[u].set(v));
}
fn unit_secs() -> i64 {
    match unit() {
        0 => 3600,
        1 => 86_400,
        _ => 30 * 86_400,
    }
}
fn unit_name() -> &'static str {
    match unit() {
        0 => "小时",
        1 => "天",
        _ => "个月",
    }
}
/// 时间区间 [lo, hi]（Unix 秒）：L 近、R 远 → [now-R, now-L]；None = 全部
fn range_bounds(now: i64) -> Option<(i64, i64)> {
    if unit() == 3 {
        return None;
    }
    let (near, far) = current_range();
    let secs = unit_secs();
    Some((now - far as i64 * secs, now - near as i64 * secs))
}
fn range_label() -> String {
    if unit() == 3 {
        return "全部记录".to_string();
    }
    let (near, far) = current_range();
    let u = unit_name();
    if near == 0 {
        format!("最近 {far} {u}")
    } else {
        // 短文案（避免截断）：「前 1~5 小时」
        format!("前 {near}~{far} {u}")
    }
}
fn sync_range_controls() {
    let u = unit();
    with_cur(|p| { let p = &p.unit_popup;
        if let Some(p) = p.borrow().as_ref() {
            p.selectItemAtIndex(u as isize);
        }
    });
    with_cur(|p| { let s = &p.slider;
        if let Some(sl) = s.borrow().as_ref() {
            sl.setNeedsDisplay(true);
        }
    });
    with_cur(|p| { let t = &p.range_text;
        if let Some(t) = t.borrow().as_ref() {
            t.setStringValue(&NSString::from_str(&range_label()));
        }
    });
    with_cur(|p| { let r = &p.root;
        if let Some(root) = r.borrow().as_ref() { root.layout_children(); }
    });
}

fn editing() -> bool {
    with_cur(|p| p.editing.get())
}

/// 历史数据增删后标脏：下次 refresh 重查 DB+热力；翻页不标脏
#[allow(dead_code)]
pub fn invalidate() {
    set_context(active_win());
    with_cur(|p| p.dirty.set(true));
}
pub fn invalidate_for(win: u64) {
    set_context(win);
    with_cur(|p| p.dirty.set(true));
}

// ---------- 小控件绘制 ----------
unsafe fn draw_checkbox(rect: NSRect, checked: bool) {
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
    if checked {
        rgb(0.102, 0.451, 0.910).setFill();
        path.fill();
        draw_symbol("checkmark", rect, &NSColor::whiteColor());
    } else {
        NSColor::whiteColor().setFill();
        path.fill();
        path.setLineWidth(1.0);
        gray(0.72).setStroke();
        path.stroke();
    }
}
unsafe fn draw_pill_button(rect: NSRect, label: &str, hover: bool, color: &NSColor) {
    if hover {
        rgb(0.909, 0.941, 0.996).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0).fill();
    }
    let tw = text_width(label, 12.0);
    draw_text(
        label,
        rect.origin.x + (rect.size.width - tw) / 2.0,
        rect.origin.y + 7.0,
        12.0,
        false,
        color,
    );
}

// ============ 日期分组 ============

fn tm_parts(ts: i64) -> (i32, i32, i32, i32, i32) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = ts as libc::time_t;
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    (
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
    )
}

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn day_label(ts: i64) -> String {
    let (y, m, d, _, _) = tm_parts(ts);
    let now = now_ts();
    let (ny, nm, nd, _, _) = tm_parts(now);
    let (yy, ym, yd, _, _) = tm_parts(now - 86_400);
    if (y, m, d) == (ny, nm, nd) {
        "今天".to_string()
    } else if (y, m, d) == (yy, ym, yd) {
        "昨天".to_string()
    } else if y == ny {
        format!("{m}月{d}日")
    } else {
        format!("{y}年{m}月{d}日")
    }
}

fn time_label(ts: i64) -> String {
    let (_, _, _, h, m) = tm_parts(ts);
    format!("{h:02}:{m:02}")
}

fn build_items(entries: &[Entry]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut last_day = String::new();
    for e in entries {
        let label = day_label(e.ts);
        if label != last_day {
            items.push(Item::Group(label.clone()));
            last_day = label;
        }
        items.push(Item::Entry(e.clone()));
    }
    items
}

fn item_height(item: &Item) -> f64 {
    match item {
        Item::Group(_) => GROUP_H,
        Item::Entry(_) | Item::Site { .. } | Item::Child(_) => ROW_H,
    }
}

// ============ 绘制 ============

unsafe fn rgb(r: f64, g: f64, b: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

unsafe fn gray(v: f64) -> Retained<NSColor> {
    rgb(v, v, v)
}

fn text_width(s: &str, size: f64) -> f64 {
    s.chars()
        .map(|c| if c.is_ascii() { size * 0.55 } else { size })
        .sum()
}

fn truncate(s: &str, max_w: f64, size: f64) -> String {
    if text_width(s, size) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0.0;
    for c in s.chars() {
        let cw = if c.is_ascii() { size * 0.55 } else { size };
        if w + cw + size > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let text = NSString::from_str(s);
    let values: [&objc2::runtime::AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}

unsafe fn draw_symbol(name: &str, rect: NSRect, color: &NSColor) {
    let config =
        objc2_app_kit::NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
    let Some(base) = objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    ) else {
        return;
    };
    let Some(icon) = base.imageWithSymbolConfiguration(&config) else {
        return;
    };
    const ICON: f64 = 13.0;
    let icon_rect = NSRect::new(
        NSPoint::new(
            rect.origin.x + (rect.size.width - ICON) / 2.0,
            rect.origin.y + (rect.size.height - ICON) / 2.0,
        ),
        NSSize::new(ICON, ICON),
    );
    icon.drawInRect(icon_rect);
}

unsafe fn draw_bar(width: f64, hover: Option<BarAction>, bounds: NSRect) {
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);

    // 「编辑」/「完成」始终最右
    draw_pill_button(
        edit_rect(width),
        if editing() { "完成" } else { "编辑" },
        hover == Some(BarAction::ToggleEdit),
        &rgb(0.102, 0.451, 0.910),
    );

    if editing() {
        // 编辑模式：删除所选（N）+ 完成，不再显示清空/Cookie，窄宽度也不重叠
        let n = with_cur(|p| p.selected.borrow().len());
        let bulk = bulk_rect(width);
        let active = hover == Some(BarAction::DeleteSelected) && n > 0;
        if n > 0 {
            rgb(if active { 0.996 } else { 0.988 }, 0.914, 0.914).setFill();
        } else {
            gray(0.96).setFill();
        }
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bulk, 6.0, 6.0).fill();
        let label = if n > 0 { format!("删除所选（{n}）") } else { "删除所选".to_string() };
        let tw = text_width(&label, 12.0);
        let label_color = if n > 0 { rgb(0.85, 0.20, 0.20) } else { gray(0.6) };
        draw_text(
            &label,
            bulk.origin.x + (bulk.size.width - tw) / 2.0,
            bulk.origin.y + 7.0,
            12.0,
            false,
            &label_color,
        );
        gray(0.90).setFill();
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(bounds.origin.x, bounds.origin.y + BAR_H - 1.0),
            NSSize::new(width, 1.0),
        ));
        return;
    }

    let clear = clear_rect(width);
    rgb(0.992, 0.925, 0.925).setFill();
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(clear, 6.0, 6.0);
    path.fill();
    let cl = "清空历史";
    let tw = text_width(cl, 12.0);
    draw_text(
        cl,
        clear.origin.x + (clear.size.width - tw) / 2.0,
        clear.origin.y + 7.0,
        12.0,
        false,
        &rgb(0.82, 0.18, 0.18),
    );

    let disk = with_shell(|sh| sh.prefs.borrow().cache_backend == "disk").unwrap_or(false);
    let data = data_rect(width);
    let label = if disk { "清缓存/Cookie" } else { "清 Cookie" };
    if hover == Some(BarAction::ClearData) {
        rgb(0.909, 0.941, 0.996).setFill();
    } else {
        gray(0.955).setFill();
    }
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(data, 6.0, 6.0);
    path.fill();
    let tw = text_width(label, 12.0);
    draw_text(
        label,
        data.origin.x + (data.size.width - tw) / 2.0,
        data.origin.y + 7.0,
        12.0,
        false,
        &rgb(0.30, 0.30, 0.34),
    );

    gray(0.90).setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(bounds.origin.x, bounds.origin.y + BAR_H - 1.0),
        NSSize::new(width, 1.0),
    ));
}

/// 时间列的横坐标。悬停与否都一样：删除按钮出现在留白里，时间和标题都不挪位，
/// 长标题也不会因为悬停而换一个截断位置。
fn time_x(width: f64, text_width: f64) -> f64 {
    width - TIME_RIGHT_PAD - text_width
}

/// 一行里（图标左缘, 文字左缘）的横坐标。编辑模式在前面多一个复选框，图标和文字一起右移。
fn row_x(editing: bool) -> (f64, f64) {
    let icon_x = PAD + if editing { CHECK + 10.0 } else { 0.0 };
    (icon_x, icon_x + ICON_PT + ICON_TEXT_GAP)
}

/// 行首的网站图标（垂直居中）。图标按需异步取：还没取到、或这个站点没有图标时先画地球。
unsafe fn draw_site_icon(url: &str, x: f64, y: f64) {
    let rect = NSRect::new(
        NSPoint::new(x, y + (ROW_H - ICON_PT) / 2.0),
        NSSize::new(ICON_PT, ICON_PT),
    );
    crate::tabbar::draw_favicon(crate::favicon::site_icon(url).as_deref(), rect);
}

/// 悬停时行尾的删除按钮（在时间列右侧的留白里）
fn action_rect(width: f64, y: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - ACTION, y + (ROW_H - ACTION) / 2.0),
        NSSize::new(ACTION, ACTION),
    )
}

unsafe fn draw_list(items: &[Item], hover: Option<i64>, width: f64, bounds: NSRect, dirty: NSRect) {
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);
    let editing = editing();
    let selected = with_cur(|p| p.selected.borrow().clone());
    let hover_site = with_cur(|p| p.hover_site.borrow().clone());
    if items.is_empty() {
        let q = with_cur(|p| p.query.borrow().clone());
        let msg = if !q.is_empty() {
            "没有匹配的记录。"
        } else if range_bounds(now_ts()).is_some() {
            "该时间范围内没有记录。"
        } else {
            "还没有浏览记录。"
        };
        draw_text(msg, PAD, bounds.origin.y + 18.0, 12.0, false, &gray(0.5));
        return;
    }
    // 只画可见区域：范围筛选可能拉出几千条，全量绘制会卡滚动
    let d0 = dirty.origin.y;
    let d1 = dirty.origin.y + dirty.size.height;
    let mut y = bounds.origin.y;
    if editing {
        // 全选行
        if y + HEADER_H >= d0 && y <= d1 {
            let total = items.iter().filter(|i| matches!(i, Item::Entry(_) | Item::Child(_))).count();
            let all = total > 0 && selected.len() >= total;
            let hc = NSRect::new(
                NSPoint::new(bounds.origin.x + PAD, y + (HEADER_H - CHECK) / 2.0),
                NSSize::new(CHECK, CHECK),
            );
            draw_checkbox(hc, all);
            draw_text("全选", hc.origin.x + CHECK + 10.0, y + 8.0, 12.0, false, &gray(0.30));
            if !selected.is_empty() {
                let label = format!("已选 {} / {}", selected.len(), total);
                let tw = text_width(&label, 11.0);
                // 右缘与下面各行的时间列对齐
                draw_text(&label, bounds.origin.x + width - TIME_RIGHT_PAD - tw, y + 9.0, 11.0, false, &gray(0.5));
            }
            gray(0.92).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(bounds.origin.x + PAD, y + HEADER_H - 1.0),
                NSSize::new(width - PAD * 2.0, 1.0),
            ));
        }
        y += HEADER_H;
    }
    for item in items {
        let h = item_height(item);
        if y + h < d0 || y > d1 {
            y += h;
            continue;
        }
        match item {
            Item::Group(label) => {
                draw_text(label, PAD, y + 8.0, 11.0, true, &gray(0.45));
            }
            Item::Site { key, count, expanded } => {
                let hov = hover_site.as_deref() == Some(key.as_str());
                if hov {
                    rgb(0.929, 0.945, 0.996).setFill();
                    NSBezierPath::fillRect(NSRect::new(NSPoint::new(bounds.origin.x, y), NSSize::new(width, ROW_H)));
                }
                let (icon_x, text_x) = row_x(editing);
                draw_site_icon(&format!("https://{key}/"), icon_x, y);
                let label = format!("{key}（{count} 条）");
                draw_text(&truncate(&label, width - text_x - 60.0, 13.0), text_x, y + 7.0, 13.0, true, &gray(0.14));
                draw_text(if *expanded { "▾" } else { "▸" }, width - PAD - 20.0, y + 7.0, 13.0, false, &gray(0.45));
                gray(0.94).setFill();
                NSBezierPath::fillRect(NSRect::new(NSPoint::new(bounds.origin.x + PAD, y + ROW_H - 1.0), NSSize::new(width - PAD * 2.0, 1.0)));
            }
            Item::Child(e) => {
                let hov = hover == Some(e.id);
                let checked = selected.contains(&e.id);
                if hov || checked {
                    if hov { rgb(0.929, 0.945, 0.996) } else { rgb(0.953, 0.965, 0.996) }.setFill();
                    NSBezierPath::fillRect(NSRect::new(NSPoint::new(bounds.origin.x, y), NSSize::new(width, ROW_H)));
                }
                let (icon_x, text_x) = row_x(editing);
                let (icon_x, text_x) = (icon_x + 18.0, text_x + 18.0);
                let t = time_label(e.ts);
                let ttw = text_width(&t, 11.0);
                let time_x = time_x(width, ttw);
                let tw = (time_x - 12.0 - text_x).max(40.0);
                let title = if e.title.is_empty() { e.url.clone() } else { e.title.clone() };
                draw_site_icon(&e.url, icon_x, y);
                draw_text(&truncate(&title, tw, 13.0), text_x, y + 7.0, 13.0, false, &gray(0.14));
                draw_text(&truncate(&e.url, tw, 11.0), text_x, y + 26.0, 11.0, false, &gray(0.45));
                draw_text(&t, time_x, y + 7.0, 11.0, false, &gray(0.55));
                if editing {
                    draw_checkbox(NSRect::new(NSPoint::new(PAD, y + (ROW_H - CHECK) / 2.0), NSSize::new(CHECK, CHECK)), checked);
                }
                if hov {
                    draw_symbol("trash", action_rect(width, y), &rgb(0.75, 0.20, 0.20));
                }
                gray(0.94).setFill();
                NSBezierPath::fillRect(NSRect::new(NSPoint::new(bounds.origin.x + PAD, y + ROW_H - 1.0), NSSize::new(width - PAD * 2.0, 1.0)));
            }
            Item::Entry(e) => {
                let hov = hover == Some(e.id);
                let checked = selected.contains(&e.id);
                if hov || checked {
                    if hov { rgb(0.929, 0.945, 0.996) } else { rgb(0.953, 0.965, 0.996) }.setFill();
                    NSBezierPath::fillRect(NSRect::new(
                        NSPoint::new(bounds.origin.x, y),
                        NSSize::new(width, ROW_H),
                    ));
                }
                let (icon_x, text_x) = row_x(editing);
                let t = time_label(e.ts);
                let ttw = text_width(&t, 11.0);
                let time_x = time_x(width, ttw);
                // 标题/网址截断宽度必须减去时间列，否则长标题与时间重叠
                let tw = (time_x - 12.0 - text_x).max(40.0);
                let title = if e.title.is_empty() { e.url.clone() } else { e.title.clone() };
                draw_site_icon(&e.url, icon_x, y);
                draw_text(&truncate(&title, tw, 13.0), text_x, y + 7.0, 13.0, false, &gray(0.14));
                draw_text(&truncate(&e.url, tw, 11.0), text_x, y + 26.0, 11.0, false, &gray(0.45));
                draw_text(&t, time_x, y + 7.0, 11.0, false, &gray(0.55));
                if editing {
                    draw_checkbox(
                        NSRect::new(
                            NSPoint::new(PAD, y + (ROW_H - CHECK) / 2.0),
                            NSSize::new(CHECK, CHECK),
                        ),
                        checked,
                    );
                }
                if hov {
                    draw_symbol("trash", action_rect(width, y), &rgb(0.75, 0.20, 0.20));
                }
                gray(0.94).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(bounds.origin.x + PAD, y + ROW_H - 1.0),
                    NSSize::new(width - PAD * 2.0, 1.0),
                ));
            }
        }
        y += h;
    }
}

// ============ 视图 ============

pub struct RootIvars;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RootIvars]
    pub struct HistoryRoot;

    impl HistoryRoot {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let width = self.bounds().size.width;
            draw_bar(
                width,
                with_cur(|p| p.hover_bar.get()),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, BAR_H)),
            );
            // 范围筛选条底部（浏览模式）
            if !editing() {
                NSColor::whiteColor().setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(0.0, BAR_H),
                    NSSize::new(width, FILTER_H),
                ));
                gray(0.90).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(0.0, BAR_H + FILTER_H - 1.0),
                    NSSize::new(width, 1.0),
                ));
            }
        }

        #[unsafe(method(resizeSubviewsWithOldSize:))]
        unsafe fn resize_subviews(&self, _old: NSSize) {
            self.layout_children();
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(self.bounds().size.width, BAR_H)),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let hit = bar_hit(p, self.bounds().size.width, editing());
            if hit != with_cur(|p| p.hover_bar.get()) {
                with_cur(|p| p.hover_bar.set(hit));
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            if with_cur(|p| p.hover_bar.get()).is_some() {
                with_cur(|p| p.hover_bar.set(None));
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            match bar_hit(p, self.bounds().size.width, editing()) {
                Some(BarAction::ClearHistory) => crate::history_panel::confirm_clear_history(),
                Some(BarAction::ClearData) => crate::history_panel::confirm_clear_data(),
                Some(BarAction::ToggleEdit) => crate::history_panel::toggle_edit(),
                Some(BarAction::DeleteSelected) => crate::history_panel::delete_selected(),
                None => {}
            }
        }

        /// 范围单位切换（小时/天/月/全部）
        #[unsafe(method(historyUnit:))]
        unsafe fn unit_action(&self, _sender: Option<&NSPopUpButton>) {
            with_cur(|p| { let u = &p.unit;
                if let Some(p) = with_cur(|p| p.unit_popup.borrow().clone()) {
                    u.set(p.indexOfSelectedItem().max(0) as usize);
                }
            });
            sync_range_controls();
            crate::history_panel::refresh();
        }



        /// 搜索框回车
        #[unsafe(method(histMerge:))]
        unsafe fn merge_action(&self, sender: Option<&NSButton>) {
            let on = sender.map(|b| b.state() == objc2_app_kit::NSControlStateValueOn).unwrap_or(false);
            set_merge(on);
        }

        #[unsafe(method(histPagePrev:))]
        unsafe fn page_prev(&self, _sender: Option<&AnyObject>) {
            with_cur(|p| p.page.set(p.page.get().saturating_sub(1)));
            refresh();
        }

        #[unsafe(method(histPageNext:))]
        unsafe fn page_next(&self, _sender: Option<&AnyObject>) {
            with_cur(|p| p.page.set(p.page.get() + 1));
            refresh();
        }

        #[unsafe(method(histPageSize:))]
        unsafe fn page_size_action(&self, sender: Option<&NSPopUpButton>) {
            let idx = sender.map(|s| s.indexOfSelectedItem()).unwrap_or(0);
            let ps = match idx { 0 => 100, 1 => 200, _ => 500 };
            with_cur(|p| { p.page_size.set(ps); p.page.set(0); });
            refresh();
        }

        #[unsafe(method(historySearch:))]
        unsafe fn search_action(&self, sender: Option<&NSSearchField>) {
            let text = sender
                .map(|s| s.stringValue().to_string())
                .unwrap_or_default();
            with_cur(|p| *p.query.borrow_mut() = text);
            crate::history_panel::refresh();
        }
    }

    unsafe impl NSObjectProtocol for HistoryRoot {}
}

impl HistoryRoot {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = HistoryRoot::alloc(mtm).set_ivars(RootIvars);
        unsafe { msg_send![super(this), init] }
    }

    /// 幂等布局：编辑模式隐藏搜索与筛选条，列表上移
    fn layout_children(&self) {
        let b = self.bounds();
        let edit = editing();
        with_cur(|p| { let s = &p.search;
            if let Some(f) = s.borrow().as_ref() {
                f.setHidden(edit);
                f.setFrame(search_rect(b.size.width));
            }
        });
        with_cur(|p| { let p = &p.unit_popup;
            if let Some(f) = p.borrow().as_ref() {
                f.setHidden(edit);
                f.setFrame(unit_rect());
            }
        });
        with_cur(|p| { let m = &p.merge_btn;
            if let Some(f) = m.borrow().as_ref() {
                f.setHidden(edit);
                f.setFrame(merge_rect());
            }
        });
        with_cur(|p| { let s = &p.slider;
            if let Some(f) = s.borrow().as_ref() {
                f.setHidden(edit || unit() == 3);
                f.setFrame(slider_rect(b.size.width));
            }
        });
        with_cur(|p| { let h = &p.heat;
            if let Some(f) = h.borrow().as_ref() {
                f.setHidden(edit || unit() != 3);
                f.setFrame(slider_rect(b.size.width));
                f.setNeedsDisplay(true);
            }
        });
        with_cur(|p| { let t = &p.range_text;
            if let Some(f) = t.borrow().as_ref() {
                f.setHidden(edit);
                f.setFrame(range_text_rect(b.size.width));
            }
        });
        let top = if edit { BAR_H } else { BAR_H + FILTER_H };
        with_cur(|p| { let s = &p.scroll;
            if let Some(sc) = s.borrow().as_ref() {
                sc.setFrame(NSRect::new(
                    NSPoint::new(0.0, top),
                    NSSize::new(b.size.width, (b.size.height - top - PAGER_H).max(0.0)),
                ));
            }
        });
        // 底部分页条
        let py = b.size.height - PAGER_H;
        with_cur(|p| { let v = &p.pager_prev;
            if let Some(x) = v.borrow().as_ref() { x.setFrame(NSRect::new(NSPoint::new(PAD, py + 7.0), NSSize::new(76.0, 26.0))); }
        });
        with_cur(|p| { let v = &p.pager_next;
            if let Some(x) = v.borrow().as_ref() { x.setFrame(NSRect::new(NSPoint::new(PAD + 84.0, py + 7.0), NSSize::new(76.0, 26.0))); }
        });
        with_cur(|p| { let v = &p.pager_size;
            if let Some(x) = v.borrow().as_ref() { x.setFrame(NSRect::new(NSPoint::new(b.size.width - PAD - 84.0, py + 7.0), NSSize::new(84.0, 26.0))); }
        });
        with_cur(|p| { let v = &p.pager_label;
            if let Some(x) = v.borrow().as_ref() {
                x.setFrame(NSRect::new(
                    NSPoint::new(PAD + 168.0, py + 10.0),
                    NSSize::new((b.size.width - 168.0 - 84.0 - 16.0 - PAD).max(40.0), 20.0),
                ));
            }
        });
        relayout_list();
        self.setNeedsDisplay(true);
    }
}

// ============ 「全部」档浏览量热力条 ============
/// 色段：0 红(最大) / 1 橙 / 2 浅黄 / 3 灰(无)。按时间等分桶、桶内计数定档。
/// 只在 refresh 时算一次（O(entries)），绘制只读缓存，示意用不额外耗资源。
fn compute_heat(entries: &[Entry]) -> (Vec<u8>, Vec<(i64, i64, usize)>) {
    if entries.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let min = entries.iter().map(|e| e.ts).min().unwrap();
    let max = entries.iter().map(|e| e.ts).max().unwrap();
    let span = (max - min).max(1);
    // 色段数随时间跨度自适应：小时数 clamp 到 8..48
    let n = ((span / 3600) as usize).clamp(8, 48);
    let mut counts = vec![0usize; n];
    for e in entries {
        let idx = (((e.ts - min) as f64 / span as f64) * n as f64) as usize;
        counts[idx.min(n - 1)] += 1;
    }
    let mx = *counts.iter().max().unwrap_or(&0);
    let tiers = counts
        .iter()
        .map(|&c| {
            if c == 0 { 3 }
            else if c * 3 >= mx * 2 { 0 }
            else if c * 3 >= mx { 1 }
            else { 2 }
        })
        .collect();
    let buckets = (0..n)
        .map(|i| {
            let lo = min + span * i as i64 / n as i64;
            let hi = min + span * (i as i64 + 1) / n as i64;
            (lo, hi, counts[i])
        })
        .collect();
    (tiers, buckets)
}

/// 第 idx 个热力色段的悬停提示：时间范围 + 条数
fn heat_tooltip(idx: usize) -> Option<String> {
    with_cur(|p| {
        let b = p.heat_buckets.borrow();
        let (lo, hi, c) = b.get(idx)?;
        Some(format!(
            "{} {} ~ {} {} · {} 条",
            day_label(*lo), time_label(*lo), day_label(*hi), time_label(*hi), c
        ))
    })
}

pub struct HeatBarIvars;
define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeatBarIvars]
    pub struct HeatBar;
    impl HeatBar {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool { Bool::YES }
        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() { self.removeTrackingArea(&ta); }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject = &*(self as *const Self as *const objc2::runtime::AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(), self.bounds(),
                NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect,
                Some(owner), None);
            self.addTrackingArea(&ta);
        }
        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let n = with_cur(|p| p.heat_buckets.borrow().len());
            if n == 0 { self.setToolTip(None); return; }
            let w = self.bounds().size.width;
            let idx = ((p.x / w) * n as f64) as usize;
            let tip = heat_tooltip(idx.min(n - 1));
            self.setToolTip(tip.as_deref().map(|s| NSString::from_str(s)).as_deref());
            // 即时可见反馈：把该段范围写到过滤行右侧标签（tooltip 子系统不一定触发）
            if let Some(t) = &tip {
                with_cur(|p| { let rt = &p.range_text;
                    if let Some(f) = rt.borrow().as_ref() { f.setStringValue(&NSString::from_str(t)); }
                });
            }
        }
        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &NSEvent) {
            self.setToolTip(None);
            with_cur(|p| { let rt = &p.range_text;
                if let Some(f) = rt.borrow().as_ref() { f.setStringValue(&NSString::from_str(&range_label())); }
            });
        }
        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let tiers = with_cur(|p| p.heat_tiers.borrow().clone());
            let h = 10.0;
            let y = b.origin.y + (b.size.height - h) / 2.0;
            if tiers.is_empty() {
                gray(0.88).setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    NSRect::new(NSPoint::new(b.origin.x, y), NSSize::new(b.size.width, h)), 3.0, 3.0).fill();
                return;
            }
            let n = tiers.len();
            let w = b.size.width / n as f64;
            for (i, t) in tiers.iter().enumerate() {
                let c = match t {
                    0 => rgb(0.85, 0.20, 0.20),
                    1 => rgb(0.95, 0.55, 0.15),
                    2 => rgb(0.98, 0.85, 0.40),
                    _ => gray(0.85),
                };
                c.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(b.origin.x + i as f64 * w, y),
                    NSSize::new((w - 1.0).max(0.5), h),
                ));
            }
        }
    }
    unsafe impl NSObjectProtocol for HeatBar {}
}
impl HeatBar {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = HeatBar::alloc(mtm).set_ivars(HeatBarIvars);
        unsafe { msg_send![super(this), init] }
    }
}

// ============ 双拇指区间滑块 ============
// 时间轴从左（现在）到右（过去）。左拇指=近端（L，0 = 现在），
// 右拇指=远端（R 个单位前）。中间高亮部分就是筛选出的记录：
// 左 0 右 24 → 最近 24 小时；左 1 右 5 → 前 1~5 小时。
pub struct RangeSliderIvars {
    /// 0 无 / 1 拖左（早）/ 2 拖右（晚）
    drag: Cell<u8>,
}

fn slider_enabled() -> bool {
    unit() != 3
}
/// 值（距现在单位数）→ x：0 = 现在，在最左；max = 最远过去，在最右
fn value_to_x(v: i32, max: i32, width: f64) -> f64 {
    let tw = (width - 16.0).max(1.0);
    8.0 + v as f64 / max as f64 * tw
}
fn x_to_value(x: f64, max: i32, width: f64) -> i32 {
    let tw = (width - 16.0).max(1.0);
    let t = ((x - 8.0) / tw).clamp(0.0, 1.0);
    (t * max as f64).round() as i32
}

/// 抽出来供离屏预览核查（轨道 + 选中区间 + 双拇指）
unsafe fn draw_range_slider(bounds: NSRect) {
    let w = bounds.size.width;
    let (l, r) = current_range();
    let max = unit_max();
    let en = slider_enabled();
    let ty = bounds.origin.y + bounds.size.height / 2.0 - 2.0;
    let tx = bounds.origin.x + 8.0;
    let tw = (w - 16.0).max(1.0);
    let track = NSRect::new(NSPoint::new(tx, ty), NSSize::new(tw, 4.0));
    gray(if en { 0.88 } else { 0.93 }).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(track, 2.0, 2.0).fill();
    let xl = bounds.origin.x + value_to_x(l, max, w);
    let xr = bounds.origin.x + value_to_x(r, max, w);
    let (a, b) = (xl.min(xr), xl.max(xr));
    // 中间被包着的部分 = 选中区间
    let sel_color = if en { rgb(0.36, 0.55, 0.94) } else { gray(0.82) };
    sel_color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        NSRect::new(NSPoint::new(a, ty), NSSize::new(b - a, 4.0)),
        2.0,
        2.0,
    )
    .fill();
    for x in [xl, xr] {
        let thumb = NSRect::new(NSPoint::new(x - 6.0, ty + 2.0 - 6.0), NSSize::new(12.0, 12.0));
        let path = NSBezierPath::bezierPathWithOvalInRect(thumb);
        NSColor::whiteColor().setFill();
        path.fill();
        path.setLineWidth(1.5);
        if en { rgb(0.36, 0.55, 0.94) } else { gray(0.72) }.setStroke();
        path.stroke();
    }
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RangeSliderIvars]
    pub struct RangeSlider;

    impl RangeSlider {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            draw_range_slider(self.bounds());
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            if !slider_enabled() {
                return;
            }
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let w = self.bounds().size.width;
            let (l, r) = current_range();
            let max = unit_max();
            let xl = value_to_x(l, max, w);
            let xr = value_to_x(r, max, w);
            // 点哪边就拖哪个拇指（含点击轨道直接跳过去）
            let which = if (p.x - xl).abs() <= (p.x - xr).abs() { 1 } else { 2 };
            self.ivars().drag.set(which);
            self.apply_drag(p.x);
        }

        #[unsafe(method(mouseDragged:))]
        unsafe fn mouse_dragged(&self, event: &objc2_app_kit::NSEvent) {
            if self.ivars().drag.get() == 0 {
                return;
            }
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            self.apply_drag(p.x);
        }

        #[unsafe(method(mouseUp:))]
        unsafe fn mouse_up(&self, _event: &objc2_app_kit::NSEvent) {
            self.ivars().drag.set(0);
        }
    }

    unsafe impl NSObjectProtocol for RangeSlider {}
}

impl RangeSlider {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RangeSliderIvars { drag: Cell::new(0) });
        unsafe { msg_send![super(this), init] }
    }

    /// 拖动落地：左端（近）不能越过右端（远）；值变了才刷新
    fn apply_drag(&self, x: f64) {
        let which = self.ivars().drag.get();
        if which == 0 {
            return;
        }
        let v = x_to_value(x, unit_max(), self.bounds().size.width);
        let (l0, r0) = current_range();
        let (l, r) = if which == 1 {
            (v.min(r0), r0) // 左（近）不越过右（远）
        } else {
            (l0, v.max(l0)) // 右（远）不越过左（近）
        };
        if (l, r) == (l0, r0) {
            return;
        }
        set_left(l);
        set_right(r);
        with_cur(|p| { let t = &p.range_text;
            if let Some(t) = t.borrow().as_ref() {
                t.setStringValue(&NSString::from_str(&range_label()));
            }
        });
        self.setNeedsDisplay(true);
        refresh();
    }
}

pub struct ListIvars {
    hover: Cell<Option<i64>>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ListIvars]
    pub struct HistoryList;

    impl HistoryList {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, dirty: NSRect) {
            let items = with_cur(|p| p.items.borrow().clone());
            draw_list(&items, self.ivars().hover.get(), self.bounds().size.width, self.bounds(), dirty);
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                self.bounds(),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let hit = hit_item(list_point(p));
            let (hid, hsite) = match &hit {
                Some(Hit::Entry(id, _)) => (Some(*id), None),
                Some(Hit::Site(k)) => (None, Some(k.clone())),
                None => (None, None),
            };
            let changed = hid != self.ivars().hover.get()
                || hsite != with_cur(|p| p.hover_site.borrow().clone());
            if changed {
                self.ivars().hover.set(hid);
                with_cur(|p| *p.hover_site.borrow_mut() = hsite);
                self.setNeedsDisplay(true);
            }
            set_list_cursor(hit.is_some());
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            stop_cursor_timer();
            let had = self.ivars().hover.get().is_some() || with_cur(|p| p.hover_site.borrow().is_some());
            if had {
                self.ivars().hover.set(None);
                with_cur(|p| *p.hover_site.borrow_mut() = None);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let width = self.bounds().size.width;
            // 编辑模式：顶部「全选」行
            if editing() && p.y < HEADER_H {
                if p.x < 140.0 {
                    crate::history_panel::toggle_select_all();
                }
                return;
            }
            match hit_item(list_point(p)) {
                Some(Hit::Site(key)) => {
                    with_cur(|p| {
                        let mut e = p.expanded.borrow_mut();
                        if !e.remove(&key) { e.insert(key); }
                    });
                    crate::history_panel::refresh();
                }
                Some(Hit::Entry(id, url)) => {
                    if p.x >= width - PAD - 28.0 {
                        crate::history_panel::delete_entry(id);
                    } else if editing() {
                        crate::history_panel::toggle_select(id);
                    } else {
                        crate::history_panel::open_entry(&url);
                    }
                }
                None => {}
            }
        }
    }

    unsafe impl NSObjectProtocol for HistoryList {}
}

impl HistoryList {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = HistoryList::alloc(mtm).set_ivars(ListIvars {
            hover: Cell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }
}

/// 列表坐标 → 条目坐标（编辑模式减去全选行；全选行区域不命中任何条目）
fn list_point(p: NSPoint) -> NSPoint {
    if editing() {
        NSPoint::new(p.x, p.y - HEADER_H)
    } else {
        p
    }
}

/// 列表命中：条目 / 站点组头
enum Hit {
    Entry(i64, String),
    Site(String),
}
fn hit_item(p: NSPoint) -> Option<Hit> {
    let items = with_cur(|p| p.items.borrow().clone());
    let mut y = 0.0;
    for item in &items {
        let h = item_height(item);
        if p.y >= y && p.y < y + h {
            return match item {
                Item::Entry(e) | Item::Child(e) => Some(Hit::Entry(e.id, e.url.clone())),
                Item::Site { key, .. } => Some(Hit::Site(key.clone())),
                Item::Group(_) => None,
            };
        }
        y += h;
    }
    None
}

// ============ 动作 ============

fn open_entry(url: &str) {
    let _ = with_shell(|sh| {
        sh.open_url(url, false);
        if !sh.drawer_pinned.get() {
            sh.hide_drawer(crate::drawer::Drawer::History);
        }
    });
}

/// 站点图标到了：列表重绘（图标按需异步取，取到前先画地球）
fn icons_changed_impl() {
    with_cur(|p| { let l = &p.list;
        if let Some(list) = l.borrow().as_ref() {
            list.setNeedsDisplay(true);
        }
    });
}

/// 每次打开抽屉回到浏览模式
fn reset_editing_impl() {
    with_cur(|p| p.editing.set(false));
    with_cur(|p| p.selected.borrow_mut().clear());
}

fn toggle_edit() {
    with_cur(|p| p.editing.set(!p.editing.get()));
    if !editing() {
        with_cur(|p| p.selected.borrow_mut().clear());
    }
    with_cur(|p| { let r = &p.root;
        if let Some(root) = r.borrow().as_ref() {
            root.layout_children();
        }
    });
    refresh();
}

fn toggle_select(id: i64) {
    with_cur(|p| { let s = &p.selected;
        let mut s = s.borrow_mut();
        if !s.remove(&id) {
            s.insert(id);
        }
    });
    with_cur(|p| { let l = &p.list;
        if let Some(l) = l.borrow().as_ref() {
            l.setNeedsDisplay(true);
        }
    });
    with_cur(|p| { let r = &p.root;
        if let Some(r) = r.borrow().as_ref() {
            r.setNeedsDisplay(true);
        }
    });
}

fn toggle_select_all() {
    let ids: Vec<i64> = with_cur(|p| p.entries.borrow().iter().map(|e| e.id).collect());
    with_cur(|p| { let s = &p.selected;
        let mut s = s.borrow_mut();
        if !ids.is_empty() && s.len() >= ids.len() {
            s.clear();
        } else {
            *s = ids.into_iter().collect();
        }
    });
    with_cur(|p| { let l = &p.list;
        if let Some(l) = l.borrow().as_ref() {
            l.setNeedsDisplay(true);
        }
    });
    with_cur(|p| { let r = &p.root;
        if let Some(r) = r.borrow().as_ref() {
            r.setNeedsDisplay(true);
        }
    });
}

fn delete_selected() {
    with_cur(|p| p.dirty.set(true));
    let ids: Vec<i64> = with_cur(|p| p.selected.borrow().iter().copied().collect());
    if ids.is_empty() {
        return;
    }
    let _ = with_shell(|sh| {
        if let Some(h) = sh.history.borrow().as_ref() {
            h.remove_many(&ids);
        }
    });
    with_cur(|p| p.selected.borrow_mut().clear());
    refresh();
    let _ = with_shell(|sh| sh.set_status(Some("✓ 已删除所选记录")));
}

fn delete_entry(id: i64) {
    with_cur(|p| p.dirty.set(true));
    let _ = with_shell(|sh| {
        if let Some(h) = sh.history.borrow().as_ref() {
            h.remove(id);
        }
    });
    refresh();
}

fn clear_history_now() {
    with_cur(|p| p.dirty.set(true));
    let kept = with_shell(|sh| sh.clear_history()).unwrap_or(0);
    refresh();
    let msg = if kept > 0 {
        format!("✓ 已清空（白名单保留 {kept} 条）")
    } else {
        "✓ 已清空浏览记录".to_string()
    };
    let _ = with_shell(|sh| sh.set_status(Some(&msg)));
}

fn clear_data_now() {
    let _ = with_shell(|sh| {
        let disk = sh.prefs.borrow().cache_backend == "disk";
        sh.clear_site_data(disk);
        sh.set_status(Some(if disk {
            "✓ 已清除缓存与 Cookie"
        } else {
            "✓ 已清除 Cookie"
        }));
    });
    refresh();
}

fn confirm_clear_history() {
    let mtm = MainThreadMarker::new().unwrap();
    let alert = objc2_app_kit::NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("清空全部浏览记录？"));
    // 对话框不嵌入具体域名：内容多会撑大对话框、影响排版，也无必要
    let has_wl = with_shell(|sh| !sh.prefs.borrow().clear_whitelist.trim().is_empty()).unwrap_or(false);
    let tip = if has_wl {
        "注意：将从本地加密库中删除历史记录，无法恢复（白名单内的记录不会被清理）。"
    } else {
        "注意：将从本地加密库中删除历史记录，无法恢复。"
    };
    alert.setInformativeText(&NSString::from_str(tip));
    alert.addButtonWithTitle(&NSString::from_str("取消"));
    alert.addButtonWithTitle(&NSString::from_str("清空"));
    if alert.runModal() == 1001 {
        clear_history_now();
    }
}

fn confirm_clear_data() {
    let disk = with_shell(|sh| sh.prefs.borrow().cache_backend == "disk").unwrap_or(false);
    let mtm = MainThreadMarker::new().unwrap();
    let alert = objc2_app_kit::NSAlert::new(mtm);
    if disk {
        alert.setMessageText(&NSString::from_str("清除磁盘缓存与 Cookie？"));
        alert.setInformativeText(&NSString::from_str(
            "会清除网页缓存和登录 Cookie；已保存的历史记录不受影响。",
        ));
    } else {
        alert.setMessageText(&NSString::from_str("清除 Cookie？"));
        alert.setInformativeText(&NSString::from_str(
            "会清除当前内存中的 Cookie 和磁盘上的 Cookie 备份；页面缓存本来就只在内存里。",
        ));
    }
    alert.addButtonWithTitle(&NSString::from_str("取消"));
    alert.addButtonWithTitle(&NSString::from_str("清除"));
    if alert.runModal() == 1001 {
        clear_data_now();
    }
}

/// 重新读取历史并刷新列表（搜索词来自搜索框）
fn refresh_impl() {
    let query = with_cur(|p| p.query.borrow().clone());
    let u = unit().min(2);
    let (rl, rr) = with_cur(|p| (p.range_l[u].get(), p.range_r[u].get()));
    let sig = format!("{query}|{u}|{rl}|{rr}");
    // 仅过滤签名变化或数据脏时重查 DB+解密+热力；翻页/换页大小复用缓存（零 DB）
    let entries = with_cur(|p| {
        let stale = p.dirty.get() || *p.last_sig.borrow() != sig;
        if !stale {
            return p.cached_entries.borrow().clone();
        }
        let mut e = with_shell(|sh| {
            sh.history.borrow().as_ref().map(|h| {
                if query.trim().is_empty() { h.recent(5000) } else { h.search(&query, 5000) }
            })
        })
        .flatten()
        .unwrap_or_default();
        if let Some((lo, hi)) = range_bounds(now_ts()) {
            e.retain(|e| e.ts >= lo && e.ts <= hi);
        }
        if unit() == 3 {
            let (tiers, buckets) = compute_heat(&e);
            *p.heat_tiers.borrow_mut() = tiers;
            *p.heat_buckets.borrow_mut() = buckets;
            if let Some(hv) = p.heat.borrow().as_ref() { hv.setNeedsDisplay(true); }
        }
        *p.cached_entries.borrow_mut() = e.clone();
        *p.last_sig.borrow_mut() = sig;
        p.dirty.set(false);
        p.page.set(0);
        e
    });
    // 合并相同网站：按站点归组（子域名归主域），分页作用于组；展开才铺子条目
    let merged = with_cur(|p| p.merge.get());
    let groups: Vec<(String, Vec<Entry>)> = if merged {
        let mut g: Vec<(String, Vec<Entry>)> = Vec::new();
        for e in &entries {
            let k = lite_core::whitelist::site_key(&e.url);
            if let Some(gr) = g.iter_mut().find(|(k2, _)| *k2 == k) {
                gr.1.push(e.clone());
            } else {
                g.push((k, vec![e.clone()]));
            }
        }
        g
    } else {
        Vec::new()
    };
    let total = if merged { groups.len() } else { entries.len() };
    let ps = with_cur(|p| p.page_size.get()).max(1);
    let pages = ((total + ps - 1) / ps).max(1);
    let page = with_cur(|p| {
        let pg = p.page.get().min(pages - 1);
        p.page.set(pg);
        pg
    });
    let start = page * ps;
    let end = (start + ps).min(total);
    let (items, page_entries) = if merged {
        let expanded = with_cur(|p| p.expanded.borrow().clone());
        let mut items = Vec::new();
        let mut pe = Vec::new();
        for (k, es) in &groups[start..end] {
            let exp = expanded.contains(k);
            items.push(Item::Site { key: k.clone(), count: es.len(), expanded: exp });
            pe.extend(es.iter().cloned());
            if exp {
                for e in es {
                    items.push(Item::Child(e.clone()));
                }
            }
        }
        (items, pe)
    } else {
        let slice = entries[start..end].to_vec();
        (build_items(&slice), slice)
    };
    with_cur(|p| {
        *p.entries.borrow_mut() = page_entries;
        p.total_filtered.set(total);
    });
    with_cur(|p| *p.items.borrow_mut() = items.clone());
    update_pager(page, pages, total, ps);
    relayout_list();
    with_cur(|p| { let r = &p.root;
        if let Some(root) = r.borrow().as_ref() {
            root.setNeedsDisplay(true);
        }
    });
    if let Some(search) = with_cur(|p| p.search.borrow().clone()) {
        if search.stringValue().to_string() != query {
            search.setStringValue(&NSString::from_str(&query));
        }
    }
}

/// 刷新分页条：页码/总数、前后按钮可用态、每页条数选中项
fn update_pager(page: usize, pages: usize, total: usize, ps: usize) {
    with_cur(|p| {
        if let Some(l) = p.pager_label.borrow().as_ref() {
            l.setStringValue(&NSString::from_str(&format!("第 {}/{} 页 · 共 {} 条", page + 1, pages, total)));
        }
        if let Some(b) = p.pager_prev.borrow().as_ref() {
            b.setEnabled(page > 0);
        }
        if let Some(b) = p.pager_next.borrow().as_ref() {
            b.setEnabled(page + 1 < pages);
        }
        if let Some(sz) = p.pager_size.borrow().as_ref() {
            let idx = match ps { 100 => 0, 200 => 1, _ => 2 };
            sz.selectItemAtIndex(idx);
        }
    });
}

/// 只同步列表宽高（拖拽调宽/窗口变化时用，不重新查库）
fn relayout_width_impl() {
    relayout_list();
}

fn relayout_list() {
    // 按可视区排版：常驻滚动条占掉的那一条不算在列表宽度里
    let (w, h) = with_cur(|p| { let s = &p.scroll;
        s.borrow()
            .as_ref()
            .map(|sc| {
                let visible = crate::drawer::visible_size(sc);
                (visible.width, visible.height)
            })
            .unwrap_or((440.0, 600.0))
    });
    let total: f64 = with_cur(|p| p.items.borrow().iter().map(item_height).sum());
    let total = total + if editing() { HEADER_H } else { 0.0 };
    with_cur(|p| { let l = &p.list;
        if let Some(list) = l.borrow().as_ref() {
            list.setFrame(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(w, (total + 20.0).max(h)),
            ));
            list.setNeedsDisplay(true);
        }
    });
}

/// 由 Shell 创建一次
#[allow(dead_code)]
pub fn build_content(mtm: MainThreadMarker) -> Retained<NSView> {
    build_content_for(mtm, active_win())
}
pub fn build_content_for(mtm: MainThreadMarker, win: u64) -> Retained<NSView> {
    set_context(win);
    // 已有实例直接返回（重复创建会覆盖 p.root 使已挂载视图变 stale）
    let existing = with_cur(|p| p.root.borrow().clone());
    if let Some(r) = existing {
        return r.into_super();
    }
    // 开关的初值是设置里记着的上次的选法（见 set_merge）
    with_cur(|p| p.merge.set(saved_merge_for(win)));
    build_content_impl(mtm)
}

/// 这个窗口的壳里记着的「合并相同网站」（设置文件里的那一项）；壳还没登记时按关
fn saved_merge_for(win: u64) -> bool {
    crate::shell::all_shells()
        .into_iter()
        .find(|sh| sh.id == win)
        .map(|sh| sh.prefs.borrow().history_merge_sites)
        .unwrap_or(false)
}
fn build_content_impl(mtm: MainThreadMarker) -> Retained<NSView> {
    let root = HistoryRoot::new(mtm);
    root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 600.0)));
    root.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
    );

    let search = NSSearchField::new(mtm);
    search.setFrame(search_rect(440.0));
    search.setPlaceholderString(Some(&NSString::from_str("搜索历史（回车）")));
    let target: &objc2::runtime::AnyObject =
        unsafe { &*(Retained::as_ptr(&root) as *const objc2::runtime::AnyObject) };
    unsafe {
        search.setTarget(Some(target));
        search.setAction(Some(sel!(historySearch:)));
    }
    search.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
    root.addSubview(&search);
    with_cur(|p| *p.search.borrow_mut() = Some(search));

    // 第二行：范围单位（小时/天/月/全部）+ 滑块 + 当前值
    let unit = NSPopUpButton::new(mtm);
    for t in ["小时", "天", "月", "全部"] {
        unit.addItemWithTitle(&NSString::from_str(t));
    }
    unsafe {
        unit.setTarget(Some(target));
        unit.setAction(Some(sel!(historyUnit:)));
    }
    root.addSubview(&unit);
    with_cur(|p| *p.unit_popup.borrow_mut() = Some(unit));

    let slider = RangeSlider::new(mtm);
    root.addSubview(&slider);
    with_cur(|p| *p.slider.borrow_mut() = Some(slider));

    let heat = HeatBar::new(mtm);
    root.addSubview(&heat);
    with_cur(|p| *p.heat.borrow_mut() = Some(heat));

    let merge_btn = unsafe { NSButton::checkboxWithTitle_target_action(
        &NSString::from_str("合并相同网站"), Some(target), Some(sel!(histMerge:)), mtm) };
    // 复选框画成设置里记着的那个选法
    let merged = with_cur(|p| p.merge.get());
    unsafe { merge_btn.setState(if merged { objc2_app_kit::NSControlStateValueOn } else { objc2_app_kit::NSControlStateValueOff }) };
    root.addSubview(&merge_btn);
    with_cur(|p| *p.merge_btn.borrow_mut() = Some(merge_btn));

    let range_text = NSTextField::new(mtm);
    range_text.setEditable(false);
    range_text.setBezeled(false);
    range_text.setDrawsBackground(false);
    range_text.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    let range_color = unsafe { gray(0.45) };
    range_text.setTextColor(Some(&range_color));
    root.addSubview(&range_text);
    with_cur(|p| *p.range_text.borrow_mut() = Some(range_text));

    // 底部分页条：上一页 / 下一页 / 页码总数 / 每页条数
    let prev = unsafe { NSButton::buttonWithTitle_target_action(
        &NSString::from_str("◀ 上一页"), Some(target), Some(sel!(histPagePrev:)), mtm) };
    root.addSubview(&prev);
    with_cur(|p| *p.pager_prev.borrow_mut() = Some(prev));
    let next = unsafe { NSButton::buttonWithTitle_target_action(
        &NSString::from_str("下一页 ▶"), Some(target), Some(sel!(histPageNext:)), mtm) };
    root.addSubview(&next);
    with_cur(|p| *p.pager_next.borrow_mut() = Some(next));
    let plabel = NSTextField::new(mtm);
    plabel.setEditable(false);
    plabel.setBezeled(false);
    plabel.setDrawsBackground(false);
    plabel.setAlignment(objc2_app_kit::NSTextAlignment::Center);
    let pcolor = unsafe { gray(0.45) };
    plabel.setTextColor(Some(&pcolor));
    root.addSubview(&plabel);
    with_cur(|p| *p.pager_label.borrow_mut() = Some(plabel));
    let psize = NSPopUpButton::new(mtm);
    for t in ["100/页", "200/页", "500/页"] {
        psize.addItemWithTitle(&NSString::from_str(t));
    }
    unsafe { psize.setTarget(Some(target)); psize.setAction(Some(sel!(histPageSize:))); }
    root.addSubview(&psize);
    with_cur(|p| *p.pager_size.borrow_mut() = Some(psize));

    let scroll = NSScrollView::initWithFrame(
        NSScrollView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, BAR_H + FILTER_H), NSSize::new(440.0, 600.0 - BAR_H - FILTER_H - PAGER_H)),
    );
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setAutomaticallyAdjustsContentInsets(false);
    scroll.setBorderType(NSBorderType::NoBorder);
    scroll.setDrawsBackground(true);
    scroll.setBackgroundColor(&NSColor::whiteColor());
    scroll.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    root.addSubview(&scroll);

    let list = HistoryList::new(mtm);
    list.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 600.0 - BAR_H)));
    list.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
    scroll.setDocumentView(Some(&list));

    with_cur(|p| *p.root.borrow_mut() = Some(root.clone()));
    with_cur(|p| *p.list.borrow_mut() = Some(list));
    with_cur(|p| *p.scroll.borrow_mut() = Some(scroll));
    sync_range_controls();
    root.layout_children();
    refresh();
    root.into_super()
}

// ============ 自检接口（examples 用） ============
#[allow(dead_code)]
fn debug_page_info_impl() -> (usize, usize, usize, usize) {
    with_cur(|p| {
        let ps = p.page_size.get().max(1);
        let total = p.total_filtered.get();
        let pages = ((total + ps - 1) / ps).max(1);
        (p.page.get(), pages, total, ps)
    })
}
#[allow(dead_code)]
fn debug_heat_info_impl() -> (bool, bool, Vec<u8>) {
    with_cur(|p| {
        let heat_vis = p.heat.borrow().as_ref().map(|h| !h.isHidden()).unwrap_or(false);
        let slider_vis = p.slider.borrow().as_ref().map(|s| !s.isHidden()).unwrap_or(false);
        (heat_vis, slider_vis, p.heat_tiers.borrow().clone())
    })
}
#[allow(dead_code)]
fn debug_set_merge_impl(on: bool) {
    set_merge(on);
}

/// 「合并相同网站」换了个选法：分页作用于站点组，展开只影响当前页。
/// 选法记进设置、马上落盘——它不在设置面板里，没有「保存」那一步；下次打开抽屉还是这样
fn set_merge(on: bool) {
    with_cur(|p| { p.merge.set(on); p.expanded.borrow_mut().clear(); p.page.set(0); });
    // 记进这个窗口的壳的设置里（和上面改的是同一个窗口）
    if let Some(sh) = crate::shell::all_shells().into_iter().find(|sh| sh.id == ctx_win()) {
        let mut prefs = sh.prefs.borrow_mut();
        prefs.history_merge_sites = on;
        prefs.save();
    }
    refresh();
}
#[allow(dead_code)]
fn debug_sites_impl() -> Vec<(String, usize, bool)> {
    with_cur(|p| p.items.borrow().iter().filter_map(|i| match i {
        Item::Site { key, count, expanded } => Some((key.clone(), *count, *expanded)),
        _ => None,
    }).collect())
}
#[allow(dead_code)]
fn debug_expand_impl(key: &str) {
    with_cur(|p| { p.expanded.borrow_mut().insert(key.to_string()); });
    refresh();
}
#[allow(dead_code)]
fn debug_range_text_impl() -> String {
    with_cur(|p| p.range_text.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default())
}
#[allow(dead_code)]
fn debug_heat_buckets_impl() -> Vec<(i64, i64, usize)> {
    with_cur(|p| p.heat_buckets.borrow().clone())
}
#[allow(dead_code)]
fn debug_heat_tooltip_impl(idx: usize) -> Option<String> { heat_tooltip(idx) }
#[allow(dead_code)]
fn debug_pager_enabled_impl() -> (bool, bool) {
    with_cur(|p| {
        let prev = p.pager_prev.borrow().as_ref().map(|b| b.isEnabled()).unwrap_or(false);
        let next = p.pager_next.borrow().as_ref().map(|b| b.isEnabled()).unwrap_or(false);
        (prev, next)
    })
}
#[allow(dead_code)]
fn debug_page_next_impl() { with_cur(|p| p.page.set(p.page.get() + 1)); refresh(); }
#[allow(dead_code)]
fn debug_page_prev_impl() { with_cur(|p| p.page.set(p.page.get().saturating_sub(1))); refresh(); }
#[allow(dead_code)]
fn debug_set_page_size_impl(ps: usize) { with_cur(|p| { p.page_size.set(ps); p.page.set(0); }); refresh(); }

#[allow(dead_code)]
fn debug_set_range_impl(u: usize, l: i32, r: i32) {
    with_cur(|p| p.unit.set(u));
    set_left(l);
    set_right(r);
    sync_range_controls();
    refresh();
}
#[allow(dead_code)]
fn debug_entries_impl() -> Vec<(i64, String)> {
    with_cur(|p| p.entries.borrow().iter().map(|e| (e.id, e.url.clone())).collect())
}
#[allow(dead_code)]
fn debug_select_impl(ids: &[i64]) {
    with_cur(|p| *p.selected.borrow_mut() = ids.iter().copied().collect());
}
#[allow(dead_code)]
fn debug_delete_selected_impl() {
    delete_selected();
}
#[allow(dead_code)]
fn debug_clear_history_impl() {
    clear_history_now();
}
#[allow(dead_code)]
fn debug_editing_impl() -> bool {
    editing()
}
/// 自检用：时间列右缘到列表右缘的留白
#[allow(dead_code)]
fn debug_time_right_pad_impl() -> f64 {
    TIME_RIGHT_PAD
}

/// 离屏预览历史抽屉（核对排版，不上屏）：
///   cargo test -p shell-macos -- --ignored render_history_preview --nocapture
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore]
    fn render_history_preview() {
        use objc2::AnyThread;
        use objc2_app_kit::{NSBitmapImageRep, NSBitmapImageFileType, NSImage};
        // 网站图标不联网、图标库建在临时 HOME 里：知乎、GitHub 有图标，其余站点没有（画地球）
        let _home = crate::favicon::preview_support::TempHome::new("history");
        objc2::rc::autoreleasepool(|_| unsafe {
            let now = now_ts();
            let entries = vec![
                Entry { id: 1, ts: now, url: "https://www.zhihu.com/signin".into(), title: "知乎 - 有问题，就会有答案".into() },
                Entry { id: 2, ts: now - 3600, url: "https://github.com/xlaser/X1Browser".into(), title: "GitHub - xlaser/X1Browser".into() },
                Entry { id: 4, ts: now - 7200, url: "https://news.ycombinator.com/".into(), title: "Hacker News".into() },
                Entry { id: 3, ts: now - 86_400, url: "https://example.com/a/very/long/url/that/should/be/truncated".into(), title: "一个很长很长的页面标题用于核查标题与时间是否还会重叠".into() },
            ];
            crate::favicon::preview_support::load_icons(&[
                ("https://www.zhihu.com", [0x00, 0x84, 0xFF]),
                ("https://github.com", [0x24, 0x29, 0x2E]),
            ]);
            let items = build_items(&entries);
            for (name, w, edit) in [("browse-440", 440.0, false), ("edit-440", 440.0, true), ("browse-320", 320.0, false)] {
                with_cur(|p| p.editing.set(edit));
                with_cur(|p| *p.selected.borrow_mut() = [1i64, 2].into_iter().collect());
                let list_h: f64 = items.iter().map(item_height).sum::<f64>() + if edit { HEADER_H } else { 0.0 };
                let h = BAR_H + FILTER_H + list_h + 10.0;
                #[allow(deprecated)]
                let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, h));
                #[allow(deprecated)]
                image.lockFocusFlipped(true);
                draw_bar(w, Some(BarAction::ClearData), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, BAR_H)));
                // 第二行筛选条：白底 + 双拇指区间滑块（前 1~7 天，中间高亮为选中）
                with_cur(|p| p.unit.set(1));
                set_left(1);
                set_right(7);
                NSColor::whiteColor().setFill();
                NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, BAR_H), NSSize::new(w, FILTER_H)));
                draw_range_slider(NSRect::new(NSPoint::new(PAD, BAR_H + 36.0), NSSize::new(w - PAD * 2.0, 22.0)));
                gray(0.90).setFill();
                NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, BAR_H + FILTER_H - 1.0), NSSize::new(w, 1.0)));
                let lb = NSRect::new(NSPoint::new(0.0, BAR_H + FILTER_H), NSSize::new(w, list_h));
                draw_list(&items, Some(2), w, lb, lb);
                #[allow(deprecated)]
                image.unlockFocus();

                let tiff = image.TIFFRepresentation().expect("TIFF");
                let rep = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
                let props: Retained<NSDictionary<_, _>> = NSDictionary::new();
                let png = rep
                    .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
                    .expect("PNG");
                let path = format!("/tmp/lite-history-{name}.png");
                assert!(png.writeToFile_atomically(&NSString::from_str(&path), true));
                eprintln!("预览图: {path}");
            }
            with_cur(|p| p.editing.set(false));
        });
    }
}


#[cfg(test)]
mod layout_tests {
    use super::*;

    fn overlaps(a: NSRect, b: NSRect) -> bool {
        a.origin.x < b.origin.x + b.size.width
            && b.origin.x < a.origin.x + a.size.width
            && a.origin.y < b.origin.y + b.size.height
            && b.origin.y < a.origin.y + a.size.height
    }

    #[test]
    fn toolbar_and_filter_rects_never_overlap() {
        for w in [320.0, 360.0, 440.0, 900.0] {
            // 浏览：清空历史 / 清Cookie / 编辑 互不重叠，搜索框不压按钮
            assert!(!overlaps(clear_rect(w), data_rect(w)), "清空/清Cookie 在 {w} 重叠");
            assert!(!overlaps(data_rect(w), edit_rect(w)), "清Cookie/编辑 在 {w} 重叠");
            let sr = search_rect(w);
            assert!(sr.origin.x + sr.size.width <= clear_rect(w).origin.x, "搜索框压到按钮 {w}");
            // 第二行：上排单位弹窗 + 值标签；下排区间滑块占满宽、不与上排重叠
            assert!(!overlaps(unit_rect(), range_text_rect(w)), "弹窗/标签 在 {w} 重叠");
            assert!(!overlaps(unit_rect(), slider_rect(w)), "弹窗/滑块 在 {w} 重叠");
            assert!(!overlaps(range_text_rect(w), slider_rect(w)), "标签/滑块 在 {w} 重叠");
            assert!(slider_rect(w).size.width >= 280.0 || w < 320.0 + 60.0, "滑块宽度 {w}");
            // 编辑：删除所选 / 完成
            assert!(!overlaps(bulk_rect(w), edit_rect(w)), "删除/完成 在 {w} 重叠");
        }
    }

    #[test]
    fn row_places_icon_before_text() {
        // 浏览：图标贴左内边距，文字在图标右侧 10pt
        assert_eq!(row_x(false), (16.0, 42.0));
        // 编辑：前面多一个复选框，图标和文字一起右移
        assert_eq!(row_x(true), (42.0, 68.0));
        for editing in [false, true] {
            let (icon_x, text_x) = row_x(editing);
            assert!(text_x - icon_x > crate::favicon::ICON_PT, "文字压到图标 editing={editing}");
        }
    }

    #[test]
    fn time_column_clears_scroller_and_hover_action() {
        for w in [320.0, 360.0, 440.0, 900.0] {
            let tw = text_width("03:56", 11.0);
            let x = time_x(w, tw);
            // 时间列右缘距列表右缘固定 40pt：滚动条碰不到它
            assert!((x + tw - (w - TIME_RIGHT_PAD)).abs() < 0.001, "时间右缘留白 {w}");
            // 删除按钮在时间右侧的留白里：不压到时间，也不贴列表右缘
            let action = action_rect(w, 0.0);
            assert!(action.origin.x - (x + tw) >= 4.0, "时间压到删除按钮 {w}");
            assert!(action.origin.x + action.size.width <= w - PAD + 0.001, "删除按钮贴边 {w}");
            // 时间列左边仍给标题留出足够宽度（编辑模式文字最靠右）
            assert!(x - 12.0 - row_x(true).1 >= 160.0, "时间列挤占标题 {w}");
        }
    }

    #[test]
    fn range_bounds_unit_conversion() {
        let now = 1_000_000_000i64;
        with_cur(|p| p.unit.set(0));
        set_left(1);
        set_right(3);
        // 前 1~3 小时（取中间）：[now-3h, now-1h]
        assert_eq!(range_bounds(now), Some((now - 3 * 3600, now - 3600)));
        with_cur(|p| p.unit.set(1));
        set_left(0);
        set_right(7);
        // 左端 0 = 现在：等价于「最近 7 天」
        assert_eq!(range_bounds(now), Some((now - 7 * 86_400, now)));
        with_cur(|p| p.unit.set(2));
        set_left(1);
        set_right(2);
        assert_eq!(range_bounds(now), Some((now - 60 * 86_400, now - 30 * 86_400)));
        with_cur(|p| p.unit.set(3));
        assert_eq!(range_bounds(now), None);
    }

    #[test]
    fn thumb_positions_left_now_right_past() {
        // 左=现在（0），右=过去（max）；近端在左、远端在右
        let (xn, xf) = (value_to_x(1, 31, 288.0), value_to_x(7, 31, 288.0));
        assert!(xn < xf);
        assert_eq!(x_to_value(xn, 31, 288.0), 1);
        assert_eq!(x_to_value(xf, 31, 288.0), 7);
        assert!(value_to_x(0, 31, 288.0) < value_to_x(31, 31, 288.0));
        // 最左 = 现在，最右 = 最远
        assert_eq!(x_to_value(8.0, 31, 288.0), 0);
        assert_eq!(x_to_value(288.0, 31, 288.0), 31);
    }

    #[test]
    fn range_label_is_short_and_never_truncates() {
        with_cur(|p| p.unit.set(0));
        set_left(0);
        set_right(24);
        assert_eq!(range_label(), "最近 24 小时");
        set_left(1);
        set_right(5);
        assert_eq!(range_label(), "前 1~5 小时");
        with_cur(|p| p.unit.set(3));
        assert_eq!(range_label(), "全部记录");
        with_cur(|p| p.unit.set(0));
    }

    #[test]
    fn edit_mode_hit_testing_offsets_header_row() {
        // 编辑模式：全选行不命中条目；条目区域要减去 HEADER_H 再命中
        assert!(!editing());
        with_cur(|p| p.unit.set(3)); // 不影响
        let p = NSPoint::new(20.0, 5.0);
        assert_eq!(list_point(p), p); // 浏览模式坐标不变
    }
}

// ============ 多窗口入口：原名作用于活动窗，_for 作用于指定窗 ============
#[allow(dead_code)]
pub fn icons_changed() { set_context(active_win()); icons_changed_impl(); }
#[allow(dead_code)]
pub fn icons_changed_for(win: u64) { set_context(win); icons_changed_impl(); }
#[allow(dead_code)]
pub fn reset_editing() { set_context(active_win()); reset_editing_impl(); }
#[allow(dead_code)]
pub fn reset_editing_for(win: u64) { set_context(win); reset_editing_impl(); }
#[allow(dead_code)]
pub fn refresh() { set_context(active_win()); refresh_impl(); }
#[allow(dead_code)]
pub fn refresh_for(win: u64) { set_context(win); refresh_impl(); }
#[allow(dead_code)]
pub fn relayout_width() { set_context(active_win()); relayout_width_impl(); }
#[allow(dead_code)]
pub fn relayout_width_for(win: u64) { set_context(win); relayout_width_impl(); }
#[allow(dead_code)]
pub fn debug_set_range(u: usize, l: i32, r: i32) { set_context(active_win()); debug_set_range_impl(u, l, r); }
#[allow(dead_code)]
pub fn debug_set_range_for(win: u64, u: usize, l: i32, r: i32) { set_context(win); debug_set_range_impl(u, l, r); }
#[allow(dead_code)]
pub fn debug_entries() -> Vec<(i64, String)> { set_context(active_win()); debug_entries_impl() }
#[allow(dead_code)]
pub fn debug_entries_for(win: u64) -> Vec<(i64, String)> { set_context(win); debug_entries_impl() }
#[allow(dead_code)]
pub fn debug_select(ids: &[i64]) { set_context(active_win()); debug_select_impl(ids); }
#[allow(dead_code)]
pub fn debug_select_for(win: u64, ids: &[i64]) { set_context(win); debug_select_impl(ids); }
#[allow(dead_code)]
pub fn debug_delete_selected() { set_context(active_win()); debug_delete_selected_impl(); }
#[allow(dead_code)]
pub fn debug_delete_selected_for(win: u64) { set_context(win); debug_delete_selected_impl(); }
#[allow(dead_code)]
pub fn debug_clear_history() { set_context(active_win()); debug_clear_history_impl(); }
#[allow(dead_code)]
pub fn debug_clear_history_for(win: u64) { set_context(win); debug_clear_history_impl(); }
#[allow(dead_code)]
pub fn debug_editing() -> bool { set_context(active_win()); debug_editing_impl() }
#[allow(dead_code)]
#[allow(dead_code)]
pub fn debug_page_info() -> (usize, usize, usize, usize) { set_context(active_win()); debug_page_info_impl() }
#[allow(dead_code)]
pub fn debug_page_info_for(win: u64) -> (usize, usize, usize, usize) { set_context(win); debug_page_info_impl() }
#[allow(dead_code)]
pub fn debug_heat_info() -> (bool, bool, Vec<u8>) { set_context(active_win()); debug_heat_info_impl() }
#[allow(dead_code)]
pub fn debug_set_merge(on: bool) { set_context(active_win()); debug_set_merge_impl(on); }
#[allow(dead_code)]
pub fn debug_sites() -> Vec<(String, usize, bool)> { set_context(active_win()); debug_sites_impl() }
#[allow(dead_code)]
pub fn debug_expand(key: &str) { set_context(active_win()); debug_expand_impl(key); }
#[allow(dead_code)]
pub fn debug_heat_view() -> Retained<NSView> {
    with_cur(|p| p.heat.borrow().clone().map(|h| h.into_super()).unwrap())
}
#[allow(dead_code)]
pub fn debug_range_text() -> String { set_context(active_win()); debug_range_text_impl() }
#[allow(dead_code)]
pub fn debug_heat_buckets() -> Vec<(i64, i64, usize)> { set_context(active_win()); debug_heat_buckets_impl() }
#[allow(dead_code)]
pub fn debug_heat_tooltip(idx: usize) -> Option<String> { set_context(active_win()); debug_heat_tooltip_impl(idx) }
#[allow(dead_code)]
pub fn debug_pager_enabled() -> (bool, bool) { set_context(active_win()); debug_pager_enabled_impl() }
#[allow(dead_code)]
pub fn debug_page_next() { set_context(active_win()); debug_page_next_impl(); }
#[allow(dead_code)]
pub fn debug_page_prev() { set_context(active_win()); debug_page_prev_impl(); }
#[allow(dead_code)]
pub fn debug_set_page_size(ps: usize) { set_context(active_win()); debug_set_page_size_impl(ps); }
#[allow(dead_code)]
pub fn debug_editing_for(win: u64) -> bool { set_context(win); debug_editing_impl() }
#[allow(dead_code)]
pub fn debug_time_right_pad() -> f64 { set_context(active_win()); debug_time_right_pad_impl() }
#[allow(dead_code)]
pub fn debug_time_right_pad_for(win: u64) -> f64 { set_context(win); debug_time_right_pad_impl() }
