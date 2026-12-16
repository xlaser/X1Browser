//! 历史记录抽屉的面板：搜索、时间范围筛选（小时 / 天 / 月的区间滑块，或者全部）、按日期分组、
//! 点击打开、单条删除；「编辑」进入批量选择（全选 / 删除所选）。
//! 清空历史与清理缓存 / Cookie 都尊重设置里的「清理白名单」（域名，*. 含子域名）。
//! 数据来自 lite-core 的加密历史库（网址 / 标题在磁盘上是密文）。
//!
//! 和 macOS 版的差别只在控件：搜索框是系统的编辑控件，范围单位用系统弹出菜单选，
//! 要确认的操作用系统消息框（是 = 执行），列表和滑块照旧自绘。

use crate::drawer::{contains, Msg, Panel, Rect};
use crate::fields::{self, Field, Hooks, Key};
use crate::gfx::{self, Canvas, Painter};
use crate::scroll::Scroll;
use crate::shell;
use crate::tabbar;
use crate::win::Scale;
use lite_core::history::Entry;
use lite_core::history_view::{self, Heat};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, POINT, SYSTEMTIME, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, HBRUSH, HDC};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VIRTUAL_KEY};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 顶部一条（搜索框和几个按钮）
const BAR_H: f32 = 44.0;
/// 时间范围筛选条（浏览模式）
const FILTER_H: f32 = 64.0;
/// 编辑模式列表顶部的「全选」行
const HEADER_H: f32 = 34.0;
const ROW_H: f32 = 48.0;
const GROUP_H: f32 = 26.0;
const PAD: f32 = 16.0;
/// 时间列右缘到列表右缘的留白。叠加式滚动条贴着右缘；悬停时行尾的删除按钮也画在这段留白里，
/// 所以时间与滚动条、删除按钮都不贴边
const TIME_RIGHT_PAD: f32 = 40.0;
/// 悬停时行尾删除按钮的边长
const ACTION: f32 = 20.0;
/// 行首网站图标的边长
const ICON: f32 = 16.0;
/// 图标与文字之间的间距
const ICON_TEXT_GAP: f32 = 10.0;
const BTN_H: f32 = 28.0;
const CHECK: f32 = 16.0;
/// 列表内容在最后一条记录下面多留的空白
const LIST_TAIL: f32 = 20.0;
/// 底部分页条高度（固定在可视区底部，不跟着列表滚）
const PAGER_H: f32 = 34.0;
/// 搜索框文字的字号（逻辑像素）
const SEARCH_PX: f32 = 12.0;
const SEARCH_PLACEHOLDER: &str = "搜索历史（回车）";
/// 第二行右侧的范围文字
const RANGE_PX: f32 = 13.0;
/// 范围单位的四个选项（下标就是 unit）
const UNITS: [&str; 4] = ["小时", "天", "月", "全部"];

/// 图标字体的字形
mod glyph {
    /// 放大镜
    pub const SEARCH: u32 = 0xE721;
    /// 垃圾桶
    pub const TRASH: u32 = 0xE74D;
    /// 下拉箭头
    pub const CHEVRON: u32 = 0xE70D;
}

const ACCENT: gfx::Color = gfx::rgb(0x1A, 0x73, 0xE8);
const ACCENT_HOVER: gfx::Color = gfx::rgb(0xE8, 0xF0, 0xFE);
const TITLE: gfx::Color = gfx::rgb(0x24, 0x24, 0x24);
const URL: gfx::Color = gfx::rgb(0x73, 0x73, 0x73);
const TIME: gfx::Color = gfx::rgb(0x8C, 0x8C, 0x8C);
const WHITE: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);
/// 顶部一条、筛选条底部的线
const LINE: gfx::Color = gfx::rgb(0xE6, 0xE6, 0xE6);
/// 「全选」行底部的线
const HEADER_LINE: gfx::Color = gfx::rgb(0xEB, 0xEB, 0xEB);
const ROW_LINE: gfx::Color = gfx::rgb(0xF0, 0xF0, 0xF0);
const ROW_HOVER: gfx::Color = gfx::rgb(0xED, 0xF1, 0xFE);
const ROW_SELECTED: gfx::Color = gfx::rgb(0xF3, 0xF6, 0xFE);
const ROW_SUB: gfx::Color = gfx::rgb(0x4D, 0x4D, 0x4D);
const EMPTY_TEXT: gfx::Color = gfx::rgb(0x80, 0x80, 0x80);
const CHECK_BORDER: gfx::Color = gfx::rgb(0xB8, 0xB8, 0xB8);
const TRASH: gfx::Color = gfx::rgb(0xBF, 0x33, 0x33);
/// 「删除所选」：有选中是红的，没选中是灰的
const BULK_BG: gfx::Color = gfx::rgb(0xFC, 0xE9, 0xE9);
const BULK_TEXT: gfx::Color = gfx::rgb(0xD9, 0x33, 0x33);
const BULK_OFF_BG: gfx::Color = gfx::rgb(0xF5, 0xF5, 0xF5);
const BULK_OFF_TEXT: gfx::Color = gfx::rgb(0x99, 0x99, 0x99);
/// 「清空历史」
const CLEAR_BG: gfx::Color = gfx::rgb(0xFD, 0xEC, 0xEC);
const CLEAR_TEXT: gfx::Color = gfx::rgb(0xD1, 0x2E, 0x2E);
/// 「清缓存/Cookie」
const DATA_BG: gfx::Color = gfx::rgb(0xF4, 0xF4, 0xF4);
const DATA_TEXT: gfx::Color = gfx::rgb(0x4D, 0x4D, 0x57);
/// 区间滑块
const TRACK: gfx::Color = gfx::rgb(0xE0, 0xE0, 0xE0);
const TRACK_ON: gfx::Color = gfx::rgb(0x5C, 0x8C, 0xF0);
/// 范围单位弹出菜单的边框
const POPUP_BORDER: gfx::Color = gfx::rgb(0xC4, 0xC7, 0xCB);

/// 顶部一条上的按钮
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarAction {
    ClearHistory,
    ClearData,
    /// 「编辑」/「完成」
    ToggleEdit,
    DeleteSelected,
}

#[derive(Clone)]
enum Item {
    /// 一天的标签（今天 / 昨天 / 几月几日）
    Group(String),
    /// 合并模式：站点组头（点一下展开 / 收起）
    Site { key: String, count: usize, expanded: bool },
    /// 合并模式：展开的站点组里的子记录
    Child(Entry),
    Entry(Entry),
}

fn item_height(item: &Item) -> f32 {
    match item {
        Item::Group(_) => GROUP_H,
        Item::Site { .. } | Item::Child(_) | Item::Entry(_) => ROW_H,
    }
}

pub struct HistoryPanel {
    /// 当前页里的记录（批量选择用）；filtered 是过滤后的完整缓存，翻页不重新读库
    entries: RefCell<Vec<Entry>>,
    filtered: RefCell<Vec<Entry>>,
    items: RefCell<Vec<Item>>,
    query: RefCell<String>,
    /// 分页：当前页（0 基）、每页条数、过滤后的总数（合并模式是站点组数）
    page: Cell<usize>,
    page_size: Cell<usize>,
    total_filtered: Cell<usize>,
    /// 合并相同网站 + 已展开的站点
    merge: Cell<bool>,
    expanded: RefCell<HashSet<String>>,
    /// 「全部」档热力条与当前悬停桶
    heat: RefCell<Heat>,
    hover_heat: Cell<Option<usize>>,
    /// 顶部一条上悬停的按钮
    hover_bar: Cell<Option<BarAction>>,
    /// 悬停的记录 / 站点组头
    hover_row: Cell<Option<i64>>,
    hover_site: RefCell<Option<String>>,
    /// 批量编辑模式
    editing: Cell<bool>,
    selected: RefCell<HashSet<i64>>,
    /// 范围单位：0 小时 / 1 天 / 2 月 / 3 全部（默认全部，与旧版视图一致）
    unit: Cell<usize>,
    /// 左端 = 近（距现在 L 个单位，0 = 现在），右端 = 远（R 个单位前）。
    /// 时间轴与阅读直觉一致：左 = 现在，右 = 过去；最近访问的记录总在最前。
    /// 默认 L=0、R=24 小时 / 7 天 / 1 个月，即「最近 N」
    range_l: Cell<[i32; 3]>,
    range_r: Cell<[i32; 3]>,
    /// 区间滑块：0 没拖 / 1 拖近端 / 2 拖远端
    drag: Cell<u8>,
    /// 面板自己按住了鼠标（拖滑块、拖滚动条）
    captured: Cell<bool>,
    scroll: RefCell<Scroll>,
    search: Cell<Field>,
    /// 内容区的矩形（浮层坐标）和缩放，摆搜索框用
    geom: Cell<Option<(Rect, Scale)>>,
    /// 搜索框的字体按哪个缩放建的
    font_scale: Cell<f32>,
}

thread_local! {
    static PANELS: RefCell<HashMap<isize, &'static HistoryPanel>> = RefCell::new(HashMap::new());
}

/// 历史面板（每个主窗口一个，实例随进程存在）
pub fn panel() -> &'static HistoryPanel {
    panel_for(crate::window::context_id())
}

fn panel_for(id: isize) -> &'static HistoryPanel {
    PANELS.with(|panels| {
        let mut panels = panels.borrow_mut();
        *panels.entry(id).or_insert_with(|| Box::leak(Box::new(HistoryPanel::new())))
    })
}

impl HistoryPanel {
    fn new() -> Self {
        HistoryPanel {
            entries: RefCell::new(Vec::new()),
            filtered: RefCell::new(Vec::new()),
            items: RefCell::new(Vec::new()),
            query: RefCell::new(String::new()),
            page: Cell::new(0),
            page_size: Cell::new(100),
            total_filtered: Cell::new(0),
            // 上次选的记在设置里（见 lite_core::prefs::Prefs::history_merge_sites）
            merge: Cell::new(shell::history_merge_sites()),
            expanded: RefCell::new(HashSet::new()),
            heat: RefCell::new(Heat::default()),
            hover_heat: Cell::new(None),
            hover_bar: Cell::new(None),
            hover_row: Cell::new(None),
            hover_site: RefCell::new(None),
            editing: Cell::new(false),
            selected: RefCell::new(HashSet::new()),
            unit: Cell::new(3),
            range_l: Cell::new([0, 0, 0]),
            range_r: Cell::new([24, 7, 1]),
            drag: Cell::new(0),
            captured: Cell::new(false),
            scroll: RefCell::new(Scroll::default()),
            search: Cell::new(Field(HWND(std::ptr::null_mut()))),
            geom: Cell::new(None),
            font_scale: Cell::new(0.0),
        }
    }

    /// 列表内容有多高（逻辑像素）
    fn content_h(&self) -> f32 {
        let total: f32 = self.items.borrow().iter().map(item_height).sum();
        total + if self.editing.get() { HEADER_H } else { 0.0 } + LIST_TAIL
    }
}

// ---- 几何（相对内容区左上角的逻辑坐标）----

/// 「编辑」/「完成」：最右
fn edit_rect(w: f32) -> Rect {
    (w - PAD - 56.0, 8.0, 56.0, BTN_H)
}

/// 编辑模式：「删除所选（N）」
fn bulk_rect(w: f32) -> Rect {
    (w - PAD - 56.0 - 6.0 - 130.0, 8.0, 130.0, BTN_H)
}

fn data_rect(w: f32) -> Rect {
    (w - PAD - 56.0 - 6.0 - 80.0, 8.0, 80.0, BTN_H)
}

fn clear_rect(w: f32) -> Rect {
    (w - PAD - 56.0 - 6.0 - 80.0 - 6.0 - 64.0, 8.0, 64.0, BTN_H)
}

/// 搜索框的底板
fn search_rect(w: f32) -> Rect {
    (PAD, 8.0, (clear_rect(w).0 - 6.0 - PAD).max(70.0), BTN_H)
}

/// 搜索框里的输入控件：底板缩进一圈，左边给放大镜留位置
fn search_field_rect(w: f32) -> Rect {
    let r = search_rect(w);
    (r.0 + 30.0, r.1 + 4.0, (r.2 - 38.0).max(20.0), r.3 - 8.0)
}

fn unit_rect() -> Rect {
    (PAD, BAR_H + 6.0, 88.0, 26.0)
}

fn range_text_rect(w: f32) -> Rect {
    (w - PAD - 116.0, BAR_H + 9.0, 116.0, 20.0)
}

/// 「合并相同网站」开关：第二行单位弹窗右侧
fn merge_rect() -> Rect {
    (PAD + 96.0, BAR_H + 6.0, 130.0, 26.0)
}

/// 合并开关右边留一点空：右侧的文字最多画到这里为止，再宽也不许压到开关上
fn merge_right() -> f32 {
    merge_rect().0 + merge_rect().2 + 8.0
}

/// 悬停热力段的读数用的框：合并开关右侧的空当，右对齐到内容区右缘
fn heat_tip_rect(w: f32) -> Rect {
    (merge_right(), BAR_H + 9.0, (w - PAD - merge_right()).max(0.0), 20.0)
}

/// 悬停热力段的读数（起止时间 + 条数）比「最近 N 天」长得多。右侧的空当放得下才画进标签；
/// 窄抽屉里放不下就交给指针旁的 tooltip（见 [`HistoryPanel::sync_heat_tip`]），
/// 不然右对齐的长文字会往左压到合并开关上。估算宽度偏保守：拿不准时宁可走 tooltip
fn heat_tip_fits(w: f32, tip: &str) -> bool {
    text_width(tip, RANGE_PX) <= w - PAD - merge_right()
}

/// 底部分页条上的动作
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PagerAction {
    Prev,
    Next,
    Size,
}

fn pager_prev_rect(h: f32) -> Rect {
    (PAD, h - PAGER_H + 4.0, 28.0, 26.0)
}

fn pager_next_rect(h: f32) -> Rect {
    (PAD + 34.0, h - PAGER_H + 4.0, 28.0, 26.0)
}

fn pager_size_rect(w: f32, h: f32) -> Rect {
    (w - PAD - 78.0, h - PAGER_H + 4.0, 78.0, 26.0)
}

fn pager_hit(x: f32, y: f32, w: f32, h: f32) -> Option<PagerAction> {
    if y < h - PAGER_H {
        return None;
    }
    if contains(pager_prev_rect(h), x, y) {
        Some(PagerAction::Prev)
    } else if contains(pager_next_rect(h), x, y) {
        Some(PagerAction::Next)
    } else if contains(pager_size_rect(w, h), x, y) {
        Some(PagerAction::Size)
    } else {
        None
    }
}

/// 区间滑块独占下排、占满宽度：双拇指才有足够的拖动空间
fn slider_rect(w: f32) -> Rect {
    (PAD, BAR_H + 36.0, (w - PAD * 2.0).max(80.0), 22.0)
}

/// 列表的顶边：编辑模式没有搜索和筛选条，列表上移
fn list_top(editing: bool) -> f32 {
    if editing {
        BAR_H
    } else {
        BAR_H + FILTER_H
    }
}

/// 悬停时行尾的删除按钮（在时间列右侧的留白里）
fn action_rect(w: f32, y: f32) -> Rect {
    (w - PAD - ACTION, y + (ROW_H - ACTION) / 2.0, ACTION, ACTION)
}

/// 一行里（图标左缘, 文字左缘）的横坐标。编辑模式在前面多一个复选框，图标和文字一起右移
fn row_x(editing: bool) -> (f32, f32) {
    let icon_x = PAD + if editing { CHECK + 10.0 } else { 0.0 };
    (icon_x, icon_x + ICON + ICON_TEXT_GAP)
}

/// 文字宽度的估算（手边没有画布、要给文字留位置时用）：ASCII 按 0.55 个字号，其余按 1 个字号
fn text_width(s: &str, size: f32) -> f32 {
    s.chars().map(|c| if c.is_ascii() { size * 0.55 } else { size }).sum()
}

/// 时间列的横坐标。悬停与否都一样：删除按钮出现在留白里，时间和标题都不挪位，
/// 长标题也不会因为悬停而换一个截断位置
fn time_x(w: f32, tw: f32) -> f32 {
    w - TIME_RIGHT_PAD - tw
}

fn bar_hit(x: f32, y: f32, w: f32, editing: bool) -> Option<BarAction> {
    if y >= BAR_H {
        return None;
    }
    if contains(edit_rect(w), x, y) {
        return Some(BarAction::ToggleEdit);
    }
    if editing {
        if contains(bulk_rect(w), x, y) {
            return Some(BarAction::DeleteSelected);
        }
    } else {
        if contains(clear_rect(w), x, y) {
            return Some(BarAction::ClearHistory);
        }
        if contains(data_rect(w), x, y) {
            return Some(BarAction::ClearData);
        }
    }
    None
}

// ---- 时间范围 ----

impl HistoryPanel {
    fn unit_max(&self) -> i32 {
        match self.unit() {
            0 => 24,
            1 => 31,
            _ => 12,
        }
    }

    fn unit_secs(&self) -> i64 {
        match self.unit() {
            0 => 3600,
            1 => 86_400,
            _ => 30 * 86_400,
        }
    }

    fn unit_name(&self) -> &'static str {
        match self.unit() {
            0 => "小时",
            1 => "天",
            _ => "个月",
        }
    }
}

/// 值（距现在单位数）→ 滑块里的 x：0 = 现在，在最左；max = 最远过去，在最右
fn value_to_x(v: i32, max: i32, width: f32) -> f32 {
    let tw = (width - 16.0).max(1.0);
    8.0 + v as f32 / max as f32 * tw
}

fn x_to_value(x: f32, max: i32, width: f32) -> i32 {
    let tw = (width - 16.0).max(1.0);
    let t = ((x - 8.0) / tw).clamp(0.0, 1.0);
    (t * max as f32).round() as i32
}

// ---- 本地时间 ----

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unix 秒 → 本地时间 (年, 月, 日, 时, 分)
fn tm_parts(ts: i64) -> (i32, i32, i32, i32, i32) {
    // FILETIME：1601 年起，100 纳秒一格
    let ticks = (ts + 11_644_473_600) * 10_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&file, &mut utc);
        // 按那一天的时区和夏令时换算，不是按现在的
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    (local.wYear as i32, local.wMonth as i32, local.wDay as i32, local.wHour as i32, local.wMinute as i32)
}

fn day_label(ts: i64) -> String {
    let (y, m, d, _, _) = tm_parts(ts);
    let (ny, nm, nd, _, _) = tm_parts(now_ts());
    let (yy, ym, yd, _, _) = tm_parts(now_ts() - 86_400);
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

// ---- 时间范围的状态 ----

impl HistoryPanel {
    fn unit(&self) -> usize {
        self.unit.get()
    }

    /// (近端 L, 远端 R)，单位个
    fn current_range(&self) -> (i32, i32) {
        let u = self.unit().min(2);
        (self.range_l.get()[u], self.range_r.get()[u])
    }

    fn set_range(&self, near: i32, far: i32) {
        let u = self.unit().min(2);
        self.range_l.set({
            let mut v = self.range_l.get();
            v[u] = near;
            v
        });
        self.range_r.set({
            let mut v = self.range_r.get();
            v[u] = far;
            v
        });
    }

    /// 时间区间 [lo, hi]（Unix 秒）：L 近、R 远 → [now-R, now-L]；None = 全部
    fn range_bounds(&self, now: i64) -> Option<(i64, i64)> {
        if self.unit() == 3 {
            return None;
        }
        let (near, far) = self.current_range();
        let secs = self.unit_secs();
        Some((now - far as i64 * secs, now - near as i64 * secs))
    }

    fn range_label(&self) -> String {
        if self.unit() == 3 {
            return "全部记录".to_string();
        }
        let (near, far) = self.current_range();
        let u = self.unit_name();
        if near == 0 {
            format!("最近 {far} {u}")
        } else {
            // 短文案（避免截断）：「前 1~5 小时」
            format!("前 {near}~{far} {u}")
        }
    }
}

// ---- 绘制 ----

/// 一枚文字按钮（药丸）。`bg`：None = 平时没有底色，悬停时浅蓝
fn draw_pill(p: &Painter, r: Rect, label: &str, hover: bool, bg: Option<gfx::Color>, color: gfx::Color) {
    match bg {
        Some(bg) => p.fill_round(r, 6.0, bg),
        None if hover => p.fill_round(r, 6.0, ACCENT_HOVER),
        None => {}
    }
    let label = p.ellipsis(label, r.2 - 6.0, 12.0);
    p.text_in(&label, r, 12.0, false, color, Canvas::CENTER);
}

fn draw_checkbox(p: &Painter, r: Rect, checked: bool) {
    if checked {
        p.fill_round(r, 3.0, ACCENT);
        p.tick(r.0 + r.2 / 2.0, r.1 + r.3 / 2.0, r.2.min(r.3), WHITE);
    } else {
        p.fill_round(r, 3.0, WHITE);
        p.stroke_round(r, 3.0, CHECK_BORDER);
    }
}

/// 行首的网站图标（垂直居中）。图标按需异步取：还没取到、或这个站点没有图标时先画地球
fn draw_site_icon(p: &Painter, url: &str, x: f32, y: f32) {
    let (cx, cy) = p.at(x + ICON / 2.0, y + ROW_H / 2.0);
    let icon = crate::favicon::site_icon(url);
    tabbar::draw_site_icon(p.canvas(), icon.as_deref().map(|icon| icon.image()), cx, cy, ICON * p.scale().0);
}

impl HistoryPanel {
    fn draw(&self, c: &Canvas, s: Scale, body: Rect) {
        let p = Painter::new(c, s, (body.0, body.1));
        let (w, h) = (body.2, body.3);
        self.draw_bar(&p, w);
        if !self.editing.get() {
            self.draw_filter(&p, w);
        }
        self.draw_list(&p, w, h);
        self.draw_pager(&p, w, h);
    }

    fn draw_bar(&self, p: &Painter, w: f32) {
        p.fill((0.0, 0.0, w, BAR_H), WHITE);
        let hover = self.hover_bar.get();
        // 「编辑」/「完成」始终最右
        draw_pill(p, edit_rect(w), if self.editing.get() { "完成" } else { "编辑" }, hover == Some(BarAction::ToggleEdit), None, ACCENT);
        if self.editing.get() {
            // 编辑模式：删除所选（N）+ 完成，不再显示清空 / Cookie，窄宽度也不重叠
            let n = self.selected.borrow().len();
            let active = hover == Some(BarAction::DeleteSelected) && n > 0;
            let (bg, color) = if n > 0 {
                (if active { gfx::rgb(0xFE, 0xE9, 0xE9) } else { BULK_BG }, BULK_TEXT)
            } else {
                (BULK_OFF_BG, BULK_OFF_TEXT)
            };
            let label = if n > 0 { format!("删除所选（{n}）") } else { "删除所选".to_string() };
            draw_pill(p, bulk_rect(w), &label, false, Some(bg), color);
        } else {
            draw_pill(p, clear_rect(w), "清空历史", false, Some(CLEAR_BG), CLEAR_TEXT);
            let label = if shell::cache_is_disk() { "清缓存/Cookie" } else { "清 Cookie" };
            draw_pill(p, data_rect(w), label, hover == Some(BarAction::ClearData), Some(DATA_BG), DATA_TEXT);
        }
        p.hline(0.0, BAR_H - 1.0, w, LINE);
    }

    /// 筛选条：搜索框、范围单位、区间滑块、当前范围
    fn draw_filter(&self, p: &Painter, w: f32) {
        p.fill((0.0, BAR_H, w, FILTER_H), WHITE);
        // 搜索框：有焦点时白底蓝边，平时浅灰
        let (r, field) = (search_rect(w), search_field_rect(w));
        let focused = self.search.get().focused();
        if focused {
            p.fill_round(r, r.3 / 2.0, WHITE);
            p.stroke_round(r, r.3 / 2.0, ACCENT);
        } else {
            p.fill_round(r, r.3 / 2.0, self.search_bg());
        }
        p.icon(glyph::SEARCH, r.0 + 16.0, r.1 + r.3 / 2.0, 13.0, URL);
        // 没有内容、也没在输入时控件是藏着的：这里画提示。窄的时候提示会被截断，不压到右边的按钮
        if !focused && self.search.get().text().is_empty() {
            let placeholder = (field.0 - 2.0, r.1, r.0 + r.2 - 8.0 - (field.0 - 2.0), r.3);
            let text = p.ellipsis(SEARCH_PLACEHOLDER, placeholder.2, SEARCH_PX);
            p.text_in(&text, placeholder, SEARCH_PX, false, TIME, Canvas::LEFT);
        }
        // 范围单位
        let u = unit_rect();
        p.fill_round(u, 5.0, WHITE);
        p.stroke_round(u, 5.0, POPUP_BORDER);
        p.text_in(UNITS[self.unit()], (u.0 + 10.0, u.1, u.2 - 32.0, u.3), 12.0, false, TITLE, Canvas::LEFT);
        p.icon(glyph::CHEVRON, u.0 + u.2 - 14.0, u.1 + u.3 / 2.0, 10.0, URL);
        // 合并相同网站：第二行单位弹窗右侧
        let m = merge_rect();
        draw_checkbox(p, (m.0, m.1 + 5.0, CHECK, CHECK), self.merge.get());
        p.text_in("合并相同网站", (m.0 + CHECK + 6.0, m.1, m.2 - CHECK - 6.0, m.3), 12.0, false, TITLE, Canvas::LEFT);
        // 「全部」档用热力条替代滑块；其它档仍是双拇指区间滑块
        let sl = slider_rect(w);
        let enabled = self.unit() != 3;
        if enabled {
            let (near, far) = self.current_range();
            let max = self.unit_max();
            let ty = sl.1 + sl.3 / 2.0 - 2.0;
            p.fill_round((sl.0 + 8.0, ty, (sl.2 - 16.0).max(1.0), 4.0), 2.0, TRACK);
            let xl = sl.0 + value_to_x(near, max, sl.2);
            let xr = sl.0 + value_to_x(far, max, sl.2);
            p.fill_round((xl.min(xr), ty, (xr - xl).abs(), 4.0), 2.0, TRACK_ON);
            for x in [xl, xr] {
                p.fill_circle(x, ty + 2.0, 6.0, WHITE);
                p.stroke_circle(x, ty + 2.0, 5.25, 1.5, TRACK_ON);
            }
        } else {
            self.draw_heat(p, sl);
        }
        // 当前范围，右对齐。悬停热力段时换成这一段的读数——只有合并开关右边放得下才画，
        // 放不下时读数在指针旁的 tooltip 里，这里保持原来的范围文字
        if w >= 380.0 {
            let tip = self.heat_tip().filter(|tip| heat_tip_fits(w, tip));
            let label = tip.clone().unwrap_or_else(|| self.range_label());
            let rect = if tip.is_some() { heat_tip_rect(w) } else { range_text_rect(w) };
            p.text_in(&label, rect, RANGE_PX, false, URL, Canvas::RIGHT);
        }
        p.hline(0.0, BAR_H + FILTER_H - 1.0, w, LINE);
    }

    /// 「全部」档热力条：按时间段计数分档着色，规则来自 lite-core::history_view
    fn draw_heat(&self, p: &Painter, sl: Rect) {
        let heat = self.heat.borrow();
        let n = heat.tiers.len();
        if n == 0 {
            return;
        }
        let colors = [
            gfx::rgb(0xFF, 0x3B, 0x30),
            gfx::rgb(0xFF, 0x95, 0x00),
            gfx::rgb(0xFF, 0xE0, 0x80),
            gfx::rgb(0xE5, 0xE5, 0xEA),
        ];
        for (i, tier) in heat.tiers.iter().enumerate() {
            let x0 = sl.0 + sl.2 * i as f32 / n as f32;
            let x1 = sl.0 + sl.2 * (i + 1) as f32 / n as f32;
            p.fill((x0, sl.1 + 4.0, x1 - x0, sl.3 - 8.0), colors[*tier as usize]);
        }
        if let Some(i) = self.hover_heat.get().filter(|i| *i < n) {
            let x0 = sl.0 + sl.2 * i as f32 / n as f32;
            let x1 = sl.0 + sl.2 * (i + 1) as f32 / n as f32;
            p.stroke_round((x0, sl.1 + 3.0, x1 - x0, sl.3 - 6.0), 1.0, ACCENT);
        }
    }

    /// 悬停热力段的即时读数：起止日期时间 + 条数（和 macOS 的过滤行标签一致）
    fn heat_tip(&self) -> Option<String> {
        let heat = self.heat.borrow();
        let bucket = heat.buckets.get(self.hover_heat.get()?)?;
        Some(format!(
            "{} {} ~ {} {} · {} 条",
            day_label(bucket.start),
            time_label(bucket.start),
            day_label(bucket.end),
            time_label(bucket.end),
            bucket.count
        ))
    }

    /// 内容区的宽度（逻辑像素）；还没排过版是 0
    fn body_width(&self) -> f32 {
        self.geom.get().map_or(0.0, |(body, _)| body.2)
    }

    /// 悬停读数放不进右侧标签（窄抽屉）时显示在指针旁的 tooltip 里；放得下、或者没有悬停，tooltip 收掉。
    /// 鼠标移动、抽屉改宽、悬停被清掉之后都要对一次
    fn sync_heat_tip(&self, w: f32) {
        let tip = self.heat_tip().filter(|tip| !heat_tip_fits(w, tip));
        crate::tooltip::set_text(crate::overlay::hwnd(), tip);
    }

    /// 热力段的悬停收掉，它的 tooltip 一起收掉
    fn clear_heat_hover(&self) {
        self.hover_heat.set(None);
        crate::tooltip::set_text(crate::overlay::hwnd(), None);
    }

    fn draw_list(&self, p: &Painter, w: f32, h: f32) {
        let editing = self.editing.get();
        let top = list_top(editing);
        let view_h = (h - top - PAGER_H).max(0.0);
        p.fill((0.0, top, w, view_h), WHITE);
        let items = self.items.borrow();
        if items.is_empty() {
            let msg = if !self.query.borrow().is_empty() {
                "没有匹配的记录。"
            } else if self.range_bounds(now_ts()).is_some() {
                "该时间范围内没有记录。"
            } else {
                "还没有浏览记录。"
            };
            p.text(msg, PAD, top + 18.0, 12.0, false, EMPTY_TEXT);
            return;
        }
        let (selected, hover) = (self.selected.borrow(), self.hover_row.get());
        let offset = self.scroll.borrow().offset();
        // 只画可见的：范围筛选可能拉出几千条，全量画会卡滚动
        p.clip((0.0, top, w, view_h));
        let bottom = top + view_h;
        let mut y = top - offset;
        if editing {
            // 「全选」行是内容的第一行，跟着一起滚
            let total = self.entries.borrow().len();
            let all = total > 0 && selected.len() >= total;
            let hc = (PAD, y + (HEADER_H - CHECK) / 2.0, CHECK, CHECK);
            draw_checkbox(p, hc, all);
            p.text("全选", hc.0 + CHECK + 10.0, y + 8.0, 12.0, false, ROW_SUB);
            if !selected.is_empty() {
                let label = format!("已选 {} / {}", selected.len(), total);
                // 右缘与下面各行的时间列对齐
                p.text_in(&label, (w - TIME_RIGHT_PAD - 120.0, y + 8.0, 120.0, 18.0), 11.0, false, TIME, Canvas::RIGHT);
            }
            p.fill((PAD, y + HEADER_H - 1.0, w - PAD * 2.0, 1.0), HEADER_LINE);
            y += HEADER_H;
        }
        for item in items.iter() {
            let ih = item_height(item);
            if y + ih >= top && y <= bottom {
                match item {
                    Item::Group(label) => {
                        p.text(label, PAD, y + 8.0, 11.0, true, URL);
                    }
                    Item::Site { key, count, expanded } => {
                        if self.hover_site.borrow().as_deref() == Some(key.as_str()) {
                            p.fill((0.0, y, w, ROW_H), ROW_HOVER);
                        }
                        let (icon_x, text_x) = row_x(editing);
                        draw_site_icon(p, &format!("https://{key}/"), icon_x, y);
                        let label = format!("{key}（{count} 条）");
                        p.text(&p.ellipsis(&label, w - text_x - 60.0, 13.0), text_x, y + 7.0, 13.0, true, TITLE);
                        p.text(if *expanded { "▾" } else { "▸" }, w - PAD - 20.0, y + 7.0, 13.0, false, URL);
                        p.fill((PAD, y + ROW_H - 1.0, w - PAD * 2.0, 1.0), ROW_LINE);
                    }
                    Item::Child(e) => {
                        let hov = hover == Some(e.id);
                        self.draw_row(p, e, y, w, hov, selected.contains(&e.id), editing, 18.0);
                    }
                    Item::Entry(e) => {
                        let hov = hover == Some(e.id);
                        self.draw_row(p, e, y, w, hov, selected.contains(&e.id), editing, 0.0);
                    }
                }
            }
            y += ih;
            if y > bottom {
                break;
            }
        }
        p.reset_clip();
        let content_h = self.content_h();
        if let Some(thumb) = Scroll::thumb((0.0, top, w, view_h), content_h, offset) {
            p.fill_round(thumb, 3.0, self.scroll.borrow().thumb_color());
        }
    }

    /// 底部分页条：上一页 / 下一页、页码与总数、每页条数
    fn draw_pager(&self, p: &Painter, w: f32, h: f32) {
        let meta = history_view::Page::new(self.total_filtered.get(), self.page.get(), self.page_size.get());
        let top = h - PAGER_H;
        p.fill((0.0, top, w, PAGER_H), WHITE);
        p.hline(0.0, top, w, LINE);
        draw_pill(p, pager_prev_rect(h), "‹", false, None, if meta.page > 0 { ACCENT } else { TIME });
        draw_pill(p, pager_next_rect(h), "›", false, None, if meta.page + 1 < meta.pages { ACCENT } else { TIME });
        let label = format!("第 {}/{} 页 · 共 {} 条", meta.page + 1, meta.pages, meta.total);
        let right = pager_size_rect(w, h);
        p.text_in(&label, (PAD + 72.0, top + 7.0, (right.0 - PAD - 82.0).max(40.0), 20.0), 11.0, false, URL, Canvas::CENTER);
        p.text_in(&format!("{}/页", meta.page_size), (right.0, right.1, right.2 - 16.0, right.3), 11.0, false, TITLE, Canvas::CENTER);
        p.icon(glyph::CHEVRON, right.0 + right.2 - 12.0, right.1 + right.3 / 2.0, 9.0, URL);
    }

    fn draw_row(&self, p: &Painter, e: &Entry, y: f32, w: f32, hov: bool, checked: bool, editing: bool, indent: f32) {
        if hov || checked {
            p.fill((0.0, y, w, ROW_H), if hov { ROW_HOVER } else { ROW_SELECTED });
        }
        let (icon_x, text_x) = row_x(editing);
        let (icon_x, text_x) = (icon_x + indent, text_x + indent);
        let time = time_label(e.ts);
        let tx = time_x(w, text_width(&time, 11.0));
        // 标题 / 网址的截断宽度要减去时间列，否则长标题和时间重叠
        let tw = (tx - 12.0 - text_x).max(40.0);
        let title = if e.title.is_empty() { &e.url } else { &e.title };
        draw_site_icon(p, &e.url, icon_x, y);
        p.text(&p.ellipsis(title, tw, 13.0), text_x, y + 7.0, 13.0, false, TITLE);
        p.text(&p.ellipsis(&e.url, tw, 11.0), text_x, y + 26.0, 11.0, false, URL);
        p.text(&time, tx, y + 7.0, 11.0, false, TIME);
        if editing {
            draw_checkbox(p, (PAD, y + (ROW_H - CHECK) / 2.0, CHECK, CHECK), checked);
        }
        if hov {
            let a = action_rect(w, y);
            p.icon(glyph::TRASH, a.0 + ACTION / 2.0, a.1 + ACTION / 2.0, 13.0, TRASH);
        }
        p.fill((PAD, y + ROW_H - 1.0, w - PAD * 2.0, 1.0), ROW_LINE);
    }
}

// ---- 鼠标 ----

impl HistoryPanel {
    /// 按住鼠标（拖滑块、拖滚动条）。鼠标消息是浮层的窗口过程转来的，捕获的也是浮层
    fn capture(&self) {
        unsafe {
            SetCapture(crate::overlay::hwnd());
        }
        self.captured.set(true);
    }

    /// 松开鼠标。失去捕获那一下（Cancel）不算松开，只把标记清掉
    fn release(&self, msg: Msg) {
        if self.captured.replace(false) && msg == Msg::Up {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    /// 拖动落地：近端不能越过远端；值变了才刷新
    fn apply_drag(&self, x: f32, w: f32) {
        let which = self.drag.get();
        if which == 0 {
            return;
        }
        let sl = slider_rect(w);
        let v = x_to_value(x - sl.0, self.unit_max(), sl.2);
        let (l0, r0) = self.current_range();
        let (l, r) = if which == 1 {
            (v.min(r0), r0)
        } else {
            (l0, v.max(l0))
        };
        if (l, r) == (l0, r0) {
            return;
        }
        self.set_range(l, r);
        self.refresh();
    }

    /// 列表里这条横线上是哪条记录。`y` 相对内容区的顶边、已经算上滚动；
    /// 分组标签、空白处都算没有
    fn hit_entry(&self, y: f32, view_h: f32) -> Option<Entry> {
        if y < 0.0 || y >= view_h + self.scroll.borrow().offset() {
            return None;
        }
        let mut top = if self.editing.get() { HEADER_H } else { 0.0 };
        for item in self.items.borrow().iter() {
            let h = item_height(item);
            if y >= top && y < top + h {
                return match item {
                    Item::Entry(e) | Item::Child(e) => Some(e.clone()),
                    Item::Group(_) | Item::Site { .. } => None,
                };
            }
            top += h;
        }
        None
    }

    /// 列表可视区的高度（内容区减去顶上的几条）
    fn view_h(&self) -> f32 {
        self.geom.get().map_or(0.0, |(body, _)| (body.3 - list_top(self.editing.get()) - PAGER_H).max(0.0))
    }

    fn clamp_scroll(&self) {
        let view_h = self.view_h();
        self.scroll.borrow_mut().clamp(view_h, self.content_h());
    }

    /// 列表的可视区和内容高度，交给滚动条用
    fn list_view(&self, w: f32, h: f32) -> (Rect, f32) {
        let top = list_top(self.editing.get());
        ((0.0, top, w, (h - top - PAGER_H).max(0.0)), self.content_h())
    }

    fn on_move(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let (view, content_h) = self.list_view(w, h);
        let mut changed = false;
        // 拖滚动条：跟着鼠标走
        changed |= self.scroll.borrow_mut().mouse(Msg::Move, x, y, view, content_h);
        // 拖区间滑块
        if self.drag.get() != 0 {
            self.apply_drag(x, w);
            return true;
        }
        let bar = if y < BAR_H { bar_hit(x, y, w, self.editing.get()) } else { None };
        if bar != self.hover_bar.replace(bar) {
            changed = true;
        }
        let row = if y >= view.1 { self.entry_at(y, view).map(|e| e.id) } else { None };
        if row != self.hover_row.replace(row) {
            changed = true;
        }
        let site = if y >= view.1 { self.site_at(y, view) } else { None };
        let site_changed = { let old = self.hover_site.borrow(); *old != site };
        if site_changed {
            *self.hover_site.borrow_mut() = site;
            changed = true;
        }
        // 「全部」档：指针落在热力条的哪一段，那一段的读数马上显示出来（右侧标签，放不下时是 tooltip）
        let heat = if !self.editing.get() && self.unit() == 3 {
            let sl = slider_rect(w);
            if contains(sl, x, y) {
                let n = self.heat.borrow().buckets.len();
                (n > 0).then(|| (((x - sl.0) / sl.2 * n as f32) as usize).min(n - 1))
            } else {
                None
            }
        } else {
            None
        };
        if heat != self.hover_heat.replace(heat) {
            changed = true;
        }
        self.sync_heat_tip(w);
        changed
    }

    /// 列表上的 (x, y)（相对内容区左上角）落在哪条记录上
    fn entry_at(&self, y: f32, view: Rect) -> Option<Entry> {
        self.hit_entry(y - view.1 + self.scroll.borrow().offset(), view.3)
    }

    /// 合并模式下，这一行是不是站点组头；是的话返回站点名
    fn site_at(&self, y: f32, view: Rect) -> Option<String> {
        let y = y - view.1 + self.scroll.borrow().offset();
        let mut top = if self.editing.get() { HEADER_H } else { 0.0 };
        for item in self.items.borrow().iter() {
            let h = item_height(item);
            if y >= top && y < top + h {
                return match item {
                    Item::Site { key, .. } => Some(key.clone()),
                    _ => None,
                };
            }
            top += h;
        }
        None
    }

    fn on_down(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let editing = self.editing.get();
        if y < BAR_H {
            match bar_hit(x, y, w, editing) {
                Some(BarAction::ClearHistory) => self.confirm_clear_history(),
                Some(BarAction::ClearData) => self.confirm_clear_data(),
                Some(BarAction::ToggleEdit) => self.toggle_edit(),
                Some(BarAction::DeleteSelected) => self.delete_selected(),
                None => {}
            }
            // 顶部一条剩下的地方是搜索框
            if editing || !contains(search_rect(w), x, y) {
                return true;
            }
            self.focus_search();
            return true;
        }
        if !editing {
            if contains(search_rect(w), x, y) {
                self.focus_search();
                return true;
            }
            if contains(unit_rect(), x, y) {
                self.popup_unit();
                return true;
            }
            if contains(merge_rect(), x, y) {
                self.toggle_merge();
                return true;
            }
            let sl = slider_rect(w);
            if contains(sl, x, y) && self.unit() != 3 {
                // 点哪边就拖哪个拇指（含点在轨道上直接跳过去）
                let max = self.unit_max();
                let (near, far) = self.current_range();
                let (xl, xr) = (value_to_x(near, max, sl.2), value_to_x(far, max, sl.2));
                let which = if (x - sl.0 - xl).abs() <= (x - sl.0 - xr).abs() { 1 } else { 2 };
                self.drag.set(which);
                self.capture();
                self.apply_drag(x, w);
                return true;
            }
        }
        // 底部分页条优先于列表滚动：它是固定控件，不跟着列表滚
        if let Some(action) = pager_hit(x, y, w, h) {
            self.pager(action);
            return true;
        }
        let (view, content_h) = self.list_view(w, h);
        if self.scroll.borrow_mut().mouse(Msg::Down, x, y, view, content_h) {
            self.capture();
            return true;
        }
        // 编辑模式：顶上的「全选」行（内容的第一行）不命中记录
        if editing && y - view.1 + self.scroll.borrow().offset() < HEADER_H {
            if x < 140.0 {
                self.toggle_select_all();
            }
            return true;
        }
        if let Some(key) = self.site_at(y, view) {
            self.toggle_site(&key);
            return true;
        }
        if let Some(e) = self.entry_at(y, view) {
            // 行尾是删除
            if x >= w - PAD - 28.0 {
                self.delete_entry(e.id);
            } else if editing {
                self.toggle_select(e.id);
            } else {
                self.open_entry(&e.url);
            }
        }
        true
    }

    fn on_up(&self, msg: Msg, x: f32, y: f32, w: f32, h: f32) -> bool {
        let (view, content_h) = self.list_view(w, h);
        let was_dragging = self.drag.replace(0) != 0;
        let scrolled = self.scroll.borrow_mut().mouse(msg, x, y, view, content_h);
        self.release(msg);
        was_dragging || scrolled
    }
}

// ---- 动作 ----

impl HistoryPanel {
    /// 「合并相同网站」开关：分页作用于站点组，展开只影响当前页。选了就记进设置，下次打开还是这样
    fn toggle_merge(&self) {
        let on = !self.merge.get();
        self.merge.set(on);
        shell::set_history_merge_sites(on);
        self.expanded.borrow_mut().clear();
        self.page.set(0);
        self.repage();
    }

    /// 展开 / 收起一个站点组，不重新读历史库
    fn toggle_site(&self, key: &str) {
        if !self.expanded.borrow_mut().remove(key) {
            self.expanded.borrow_mut().insert(key.to_string());
        }
        self.repage();
    }

    fn pager(&self, action: PagerAction) {
        match action {
            PagerAction::Prev if self.page.get() > 0 => {
                self.page.set(self.page.get() - 1);
                self.repage();
            }
            PagerAction::Next => {
                let meta = history_view::Page::new(self.total_filtered.get(), self.page.get(), self.page_size.get());
                if meta.page + 1 < meta.pages {
                    self.page.set(meta.page + 1);
                    self.repage();
                }
            }
            PagerAction::Size => self.popup_page_size(),
            _ => {}
        }
    }

    /// 每页 100 / 200 / 500：系统弹出菜单，避免自绘下拉
    fn popup_page_size(&self) {
        let Some((body, s)) = self.geom.get() else { return };
        let r = pager_size_rect(body.2, body.3);
        let overlay = crate::overlay::hwnd();
        let mut pt = POINT { x: s.px(body.0 + r.0), y: s.px(body.1 + r.1 + r.3) };
        unsafe {
            let _ = ClientToScreen(overlay, &mut pt);
        }
        let items = [("100 / 页", 100), ("200 / 页", 200), ("500 / 页", 500)];
        if let Some(size) = crate::win::popup_menu(&items, (pt.x, pt.y), overlay) {
            self.page_size.set(size as usize);
            self.page.set(0);
            self.repage();
        }
    }

    /// 每次打开抽屉回到浏览模式
    fn reset_editing(&self) {
        self.editing.set(false);
        self.selected.borrow_mut().clear();
    }

    /// 打开一条记录：在当前标签打开；抽屉没固定的话点一下就收起，让出页面
    fn open_entry(&self, url: &str) {
        shell::open_url(url, false);
        if !shell::drawer_pinned() {
            shell::hide_drawer();
        }
    }

    fn toggle_edit(&self) {
        let editing = !self.editing.get();
        self.editing.set(editing);
        if !editing {
            self.selected.borrow_mut().clear();
        }
        self.hover_bar.set(None);
        self.hover_row.set(None);
        // 编辑模式没有筛选条，热力条的悬停和读数一并收掉
        self.clear_heat_hover();
        self.place_search();
        self.clamp_scroll();
        crate::overlay::invalidate();
    }

    fn toggle_select(&self, id: i64) {
        let mut selected = self.selected.borrow_mut();
        if !selected.remove(&id) {
            selected.insert(id);
        }
        crate::overlay::invalidate();
    }

    fn toggle_select_all(&self) {
        let ids: Vec<i64> = self.entries.borrow().iter().map(|e| e.id).collect();
        let mut selected = self.selected.borrow_mut();
        if !ids.is_empty() && selected.len() >= ids.len() {
            selected.clear();
        } else {
            *selected = ids.into_iter().collect();
        }
        drop(selected);
        crate::overlay::invalidate();
    }

    fn delete_selected(&self) {
        let ids: Vec<i64> = self.selected.borrow().iter().copied().collect();
        if ids.is_empty() {
            return;
        }
        shell::remove_history(&ids);
        self.selected.borrow_mut().clear();
        self.refresh();
        shell::set_status("✓ 已删除所选记录");
    }

    fn delete_entry(&self, id: i64) {
        shell::remove_history(&[id]);
        self.hover_row.set(None);
        self.refresh();
    }

    fn clear_history_now(&self) {
        let kept = shell::clear_history();
        self.refresh();
        let msg = if kept > 0 {
            format!("✓ 已清空（白名单保留 {kept} 条）")
        } else {
            "✓ 已清空浏览记录".to_string()
        };
        shell::set_status(msg);
    }

    fn clear_data_now(&self) {
        let disk = shell::cache_is_disk();
        shell::clear_site_data(disk);
        shell::set_status(if disk { "✓ 已清除缓存与 Cookie" } else { "✓ 已清除 Cookie" });
    }

    /// 「清空历史」：先问一句。清理白名单里有域名的话，说明里带一句
    fn confirm_clear_history(&self) {
        let wl = shell::clear_whitelist();
        let mut text = String::from("地址与标题记录会从本地加密库中删除，无法恢复。");
        if !wl.trim().is_empty() {
            text.push_str(&format!("\n\n清理白名单（{wl}）内的域名会保留。"));
        }
        if crate::window::confirm("清空历史", &format!("清空全部浏览记录？\n\n{text}")) {
            self.clear_history_now();
        }
    }

    /// 「清缓存/Cookie」/「清 Cookie」：先问一句
    fn confirm_clear_data(&self) {
        let (title, text) = if shell::cache_is_disk() {
            ("清除磁盘缓存与 Cookie", "会清除网页缓存和登录 Cookie；已保存的历史记录不受影响。")
        } else {
            ("清除 Cookie", "会清除当前内存中的 Cookie 和磁盘上的 Cookie 备份；页面缓存本来就只在内存里。")
        };
        if crate::window::confirm(title, text) {
            self.clear_data_now();
        }
    }

    /// 切换范围单位（小时 / 天 / 月 / 全部）
    fn select_unit(&self, unit: usize) {
        self.unit.set(unit);
        self.refresh();
    }

    /// 弹出范围单位菜单（系统菜单，贴着按钮的下沿）。选了就切单位
    fn popup_unit(&self) {
        let Some((body, s)) = self.geom.get() else { return };
        let overlay = crate::overlay::hwnd();
        let r = unit_rect();
        // 菜单的左上角贴着按钮的左下角
        let mut pt = POINT { x: s.px(body.0 + r.0), y: s.px(body.1 + r.1 + r.3) };
        unsafe {
            let _ = ClientToScreen(overlay, &mut pt);
        }
        // 编号从 1 起：0 是「用户没选」
        let items: [crate::win::MenuItem; 4] = [("小时", 1), ("天", 2), ("月", 3), ("全部", 4)];
        if let Some(unit) = crate::win::popup_menu(&items, (pt.x, pt.y), overlay) {
            self.select_unit(unit as usize - 1);
        }
    }

    // ---- 搜索框 ----

    /// 搜索框回车
    fn submit_search(&self) {
        *self.query.borrow_mut() = self.search.get().text();
        self.refresh();
    }

    /// 搜索框 Esc：清掉搜索词
    fn clear_search(&self) {
        self.search.get().set_text("");
        self.submit_search();
    }

    /// 点搜索框的底板：焦点进去
    fn focus_search(&self) {
        let search = self.search.get();
        search.show(true);
        search.focus();
    }

    /// 搜索框拿到 / 失去焦点：控件和提示文字换一下
    fn search_focus_changed(&self) {
        self.place_search();
        crate::overlay::invalidate();
    }

    fn search_bg(&self) -> gfx::Color {
        if self.search.get().focused() {
            WHITE
        } else {
            crate::toolbar::FIELD_BG
        }
    }

    /// 搜索框跟着内容区走。浏览模式、而且（有焦点或有内容）时才显示控件；
    /// 没有内容也没在输入时藏起来，底板上画提示（和地址栏一样）
    fn place_search(&self) {
        let Some((body, s)) = self.geom.get() else { return };
        let search = self.search.get();
        if !search.is_valid() {
            return;
        }
        if self.font_scale.get() != s.0 {
            search.apply_scale(s, SEARCH_PX);
            self.font_scale.set(s.0);
        }
        let at = search_field_rect(body.2);
        search.move_to(s, (body.0 + at.0, body.1 + at.1, at.2, at.3));
        search.show(!self.editing.get() && (search.focused() || !search.text().is_empty()));
    }

    /// 重新读历史、重排列表（搜索词来自搜索框）。翻页 / 展开走 repage，不重新读库
    fn refresh(&self) {
        let query = self.query.borrow().clone();
        let mut entries = shell::history_entries(&query).unwrap_or_default();
        // 时间区间过滤：只留下两个拇指之间包着的记录（与搜索叠加）
        if let Some((lo, hi)) = self.range_bounds(now_ts()) {
            entries.retain(|e| e.ts >= lo && e.ts <= hi);
        }
        if self.unit() == 3 {
            *self.heat.borrow_mut() = history_view::compute_heat(&entries);
        }
        *self.filtered.borrow_mut() = entries;
        self.page.set(0);
        self.clear_heat_hover();
        self.repage();
    }

    /// 用过滤后的缓存重排当前页：合并模式先按站点组分页，再铺展开的子记录
    fn repage(&self) {
        let filtered = self.filtered.borrow().clone();
        let (meta, page_entries, items) = if self.merge.get() {
            let groups = history_view::group_by_site(&filtered);
            let (meta, slice) = history_view::page_slice(&groups, self.page.get(), self.page_size.get());
            let expanded = self.expanded.borrow();
            let mut page_entries = Vec::new();
            let mut items = Vec::new();
            for group in slice {
                page_entries.extend(group.children.iter().map(|e| (*e).clone()));
                let expanded = expanded.contains(&group.key);
                items.push(Item::Site { key: group.key.clone(), count: group.count, expanded });
                if expanded {
                    items.extend(group.children.iter().map(|e| Item::Child((*e).clone())));
                }
            }
            (meta, page_entries, items)
        } else {
            let (meta, slice) = history_view::page_slice(&filtered, self.page.get(), self.page_size.get());
            (meta, slice.to_vec(), build_items(slice))
        };
        *self.entries.borrow_mut() = page_entries;
        self.total_filtered.set(meta.total);
        self.page.set(meta.page);
        self.page_size.set(meta.page_size);
        *self.items.borrow_mut() = items;
        // 选中项里可能有已经不在列表里的（换了搜索词、被删了、翻到别的页）
        self.selected.borrow_mut().retain(|id| self.entries.borrow().iter().any(|e| e.id == *id));
        self.clamp_scroll();
        crate::overlay::invalidate();
    }
}

// ---- 接进抽屉 ----

impl Panel for HistoryPanel {
    /// 每次打开抽屉回到浏览模式，列表回到顶部
    fn open(&self) {
        self.reset_editing();
        self.scroll.borrow_mut().to_top();
        self.place_search();
        self.refresh();
    }

    fn close(&self) {
        // 焦点还在搜索框里的话先交还页面：藏起来的控件不能留着焦点
        if self.search.get().focused() {
            crate::window::focus_page();
        }
        self.search.get().show(false);
        self.hover_bar.set(None);
        self.hover_row.set(None);
        self.clear_heat_hover();
        self.drag.set(0);
    }

    fn controls(&self, parent: HWND) {
        let field = Field::create(parent, Scale(1.0), (0.0, 0.0, 0.0, 0.0), SEARCH_PX, false, Hooks {
            key: Some(Rc::new(|key| {
                match key {
                    Key::Enter => panel().submit_search(),
                    Key::Escape => panel().clear_search(),
                }
                true
            })),
            focus: Some(Rc::new(|_| panel().search_focus_changed())),
            ..Hooks::default()
        });
        self.search.set(field);
    }

    fn resize(&self, body: Rect, s: Scale) {
        self.geom.set(Some((body, s)));
        self.place_search();
        self.clamp_scroll();
        // 宽度变了，悬停读数可能从「放得下」变成「放不下」，或者反过来
        self.sync_heat_tip(body.2);
    }

    fn render(&self, c: &Canvas, s: Scale, body: Rect) {
        self.draw(c, s, body);
    }

    /// 鼠标事件。(x, y) 是浮层坐标，面板里用的是相对内容区左上角的
    fn mouse(&self, msg: Msg, x: f32, y: f32, body: Rect) -> bool {
        let (x, y, w, h) = (x - body.0, y - body.1, body.2, body.3);
        match msg {
            Msg::Move => self.on_move(x, y, w, h),
            Msg::Down => self.on_down(x, y, w, h),
            Msg::Up | Msg::Cancel => self.on_up(msg, x, y, w, h),
            // 历史面板没有右键菜单
            Msg::Right => true,
            // 鼠标离开了面板：按钮、记录行、站点行、热力段的悬停都收掉，读数的 tooltip 也收掉
            Msg::Leave => {
                let bar = self.hover_bar.replace(None).is_some();
                let row = self.hover_row.replace(None).is_some();
                let site = self.hover_site.borrow_mut().take().is_some();
                let heat = self.hover_heat.replace(None).is_some();
                crate::tooltip::set_text(crate::overlay::hwnd(), None);
                bar || row || site || heat
            }
            Msg::Wheel(notches) => {
                let (view, content_h) = self.list_view(w, h);
                self.scroll.borrow_mut().wheel(notches, view.3, content_h)
            }
        }
    }

    /// 手形光标：按钮、搜索框、单位菜单、滑块、列表里的记录
    fn hand(&self, x: f32, y: f32, body: Rect) -> bool {
        let (x, y, w, h) = (x - body.0, y - body.1, body.2, body.3);
        let editing = self.editing.get();
        if y < BAR_H {
            let search = !editing && contains(search_rect(w), x, y);
            return search || bar_hit(x, y, w, editing).is_some();
        }
        if !editing {
            let sl = slider_rect(w);
            if contains(unit_rect(), x, y) || contains(sl, x, y) {
                return true;
            }
        }
        let (view, _) = self.list_view(w, h);
        y >= view.1 && self.entry_at(y, view).is_some()
    }

    /// 搜索框问颜色
    fn colors(&self, hdc: HDC, control: HWND) -> Option<HBRUSH> {
        if control == self.search.get().0 {
            fields::colors(hdc, control, self.search_bg())
        } else {
            None
        }
    }
}

// ---- 给自检程序用的入口（examples/history_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 多窗口测试用：直接取指定主窗口的面板，不改变当前上下文
    pub fn for_window(id: isize) -> &'static HistoryPanel {
        panel_for(id)
    }

    /// 设时间范围：单位（0 小时 / 1 天 / 2 月 / 3 全部）、近端、远端
    pub fn set_range(unit: usize, near: i32, far: i32) {
        let p = panel();
        p.unit.set(unit);
        p.set_range(near, far);
        p.refresh();
    }

    /// 列表里的记录：(id, 网址)
    pub fn entries() -> Vec<(i64, String)> {
        panel().entries.borrow().iter().map(|e| (e.id, e.url.clone())).collect()
    }

    /// 直接设选中项
    pub fn select(ids: &[i64]) {
        *panel().selected.borrow_mut() = ids.iter().copied().collect();
    }

    pub fn editing() -> bool {
        panel().editing.get()
    }

    pub fn selected() -> Vec<i64> {
        let mut ids: Vec<i64> = panel().selected.borrow().iter().copied().collect();
        ids.sort();
        ids
    }

    /// 列表卷上去的距离（逻辑像素）
    pub fn scroll_offset() -> f32 {
        panel().scroll.borrow().offset()
    }

    /// 悬停的记录
    pub fn hover_row() -> Option<i64> {
        panel().hover_row.get()
    }

    /// 「编辑」/「完成」
    pub fn toggle_edit() {
        panel().toggle_edit();
    }

    /// 不经过确认框，直接执行
    pub fn delete_selected() {
        panel().delete_selected();
    }

    /// 不经过确认框，直接执行
    pub fn clear_history() {
        panel().clear_history_now();
    }

    /// 不经过确认框，直接执行
    pub fn clear_data() {
        panel().clear_data_now();
    }

    /// 相当于在范围单位菜单里选了一项
    pub fn select_unit(unit: usize) {
        panel().select_unit(unit);
    }

    /// 搜索框里的文字写进去（不触发搜索）
    pub fn set_search(text: &str) {
        panel().search.get().set_text(text);
        panel().place_search();
    }

    /// 往搜索框发一个按键，比如回车
    pub fn search_key(vk: VIRTUAL_KEY) {
        let search = panel().search.get();
        unsafe {
            SendMessageW(search.0, WM_KEYDOWN, Some(WPARAM(vk.0 as usize)), Some(LPARAM(0)));
        }
    }

    /// 搜索框（系统的编辑控件）
    pub fn search_box() -> HWND {
        panel().search.get().0
    }

    /// 搜索框有没有焦点
    pub fn search_focused() -> bool {
        panel().search.get().focused()
    }

    /// 搜索框的输入控件显示着没有（没内容、也没在输入时是藏着的，底板上画提示）
    pub fn search_shown() -> bool {
        panel().search.get().is_shown()
    }

    /// 此刻的范围文字，比如「最近 7 天」
    pub fn range_label() -> String {
        panel().range_label()
    }

    /// 此刻的范围单位（0 小时 / 1 天 / 2 月 / 3 全部）
    pub fn unit() -> usize {
        panel().unit()
    }

    /// 合并 / 分页 / 热力的自检入口（都走面板自己的动作，不另造状态）
    pub fn toggle_merge() {
        panel().toggle_merge();
    }

    pub fn merge() -> bool {
        panel().merge.get()
    }

    pub fn toggle_site(key: &str) {
        panel().toggle_site(key);
    }

    pub fn site_expanded(key: &str) -> bool {
        panel().expanded.borrow().contains(key)
    }

    /// 列表行的可读摘要：group / site / child / entry，方便核对归组和展开
    pub fn item_kinds() -> Vec<String> {
        panel().items.borrow().iter().map(|item| match item {
            Item::Group(label) => format!("group:{label}"),
            Item::Site { key, count, expanded } => format!("site:{key}:{count}:{expanded}"),
            Item::Child(e) => format!("child:{}", e.url),
            Item::Entry(e) => format!("entry:{}", e.url),
        }).collect()
    }

    /// (当前页, 总页数, 过滤后总数, 每页条数)
    pub fn page_info() -> (usize, usize, usize, usize) {
        let p = panel();
        let meta = history_view::Page::new(p.total_filtered.get(), p.page.get(), p.page_size.get());
        (meta.page, meta.pages, meta.total, meta.page_size)
    }

    pub fn page_prev() {
        panel().pager(PagerAction::Prev);
    }

    pub fn page_next() {
        panel().pager(PagerAction::Next);
    }

    pub fn set_page_size(size: usize) {
        panel().page_size.set(size);
        panel().page.set(0);
        panel().repage();
    }

    pub fn heat() -> (Vec<u8>, Vec<(i64, i64, usize)>) {
        let heat = panel().heat.borrow();
        (heat.tiers.clone(), heat.buckets.iter().map(|b| (b.start, b.end, b.count)).collect())
    }

    pub fn hover_heat(index: Option<usize>) {
        panel().hover_heat.set(index);
        panel().sync_heat_tip(panel().body_width());
    }

    pub fn heat_tip() -> Option<String> {
        panel().heat_tip()
    }

    /// 悬停读数此刻画在右侧标签里（true）还是交给指针旁的 tooltip（false）。没有悬停是 false
    pub fn heat_tip_in_label() -> bool {
        let p = panel();
        let w = p.body_width();
        p.heat_tip().is_some_and(|tip| heat_tip_fits(w, &tip))
    }

    /// 热力条第 `index` 段的中心（窗口坐标）：给自检把鼠标放上去用
    pub fn heat_spot(index: usize) -> Option<(f32, f32)> {
        let p = panel();
        let (ox, oy) = origin()?;
        let n = p.heat.borrow().buckets.len();
        if n == 0 {
            return None;
        }
        let sl = slider_rect(p.body_width());
        let i = index.min(n - 1) as f32 + 0.5;
        Some((ox + sl.0 + sl.2 * i / n as f32, oy + sl.1 + sl.3 / 2.0))
    }

    // ---- 坐标（窗口坐标，和主窗口、浮层是同一套），给自检往上面点鼠标用 ----

    /// 内容区的原点；抽屉没开着是 None
    fn origin() -> Option<(f32, f32)> {
        panel().geom.get().map(|(body, _)| (body.0, body.1))
    }

    fn center(r: Rect) -> (f32, f32) {
        (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0)
    }

    /// 列表里第 `index` 条记录（分组标签不算）的矩形；卷出可视区的那条也算
    pub fn row_rect(index: usize) -> Option<Rect> {
        let p = panel();
        let (body, _) = p.geom.get()?;
        let editing = p.editing.get();
        let mut y = list_top(editing) - p.scroll.borrow().offset() + if editing { HEADER_H } else { 0.0 };
        let mut n = 0usize;
        for item in p.items.borrow().iter() {
            let h = item_height(item);
            if let Item::Entry(_) = item {
                if n == index {
                    return Some((body.0, body.1 + y, body.2, ROW_H));
                }
                n += 1;
            }
            y += h;
        }
        None
    }

    /// 第 `index` 条记录的中心
    pub fn row_center(index: usize) -> Option<(f32, f32)> {
        row_rect(index).map(center)
    }

    /// 第 `index` 条记录行尾的删除位置
    pub fn delete_spot(index: usize) -> Option<(f32, f32)> {
        let r = row_rect(index)?;
        Some((r.0 + r.2 - 36.0, r.1 + r.3 / 2.0))
    }

    fn button(r: Rect) -> Option<(f32, f32)> {
        let (ox, oy) = origin()?;
        Some(center((ox + r.0, oy + r.1, r.2, r.3)))
    }

    /// 顶部一条上「编辑 / 完成」的中心
    pub fn edit_button() -> Option<(f32, f32)> {
        button(edit_rect(panel().geom.get()?.0.2))
    }

    /// 编辑模式「删除所选」的中心
    pub fn bulk_button() -> Option<(f32, f32)> {
        button(bulk_rect(panel().geom.get()?.0.2))
    }

    /// 搜索框底板的中心
    pub fn search_pill() -> Option<(f32, f32)> {
        button(search_rect(panel().geom.get()?.0.2))
    }

    /// 编辑模式列表顶上「全选」那一行的中心（左边点了才算）
    pub fn select_all_row() -> Option<(f32, f32)> {
        let (body, _) = panel().geom.get()?;
        let top = list_top(true) - panel().scroll.borrow().offset();
        Some((body.0 + 60.0, body.1 + top + HEADER_H / 2.0))
    }

    /// 区间滑块的拇指拖到某个值（发真实的鼠标消息）。`far`：远端那个拇指
    pub fn drag_thumb(far: bool, to: i32) -> Option<()> {
        let p = panel();
        let (body, _) = p.geom.get()?;
        let sl = slider_rect(body.2);
        let max = p.unit_max();
        let (near, far_value) = p.current_range();
        let x_of = |v: i32| body.0 + sl.0 + value_to_x(v, max, sl.2);
        let y = body.1 + sl.1 + sl.3 / 2.0;
        let from = x_of(if far { far_value } else { near });
        crate::overlay::testing::drag(from, y, x_of(to), y);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawer::Drawer;

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
    }

    #[test]
    fn toolbar_and_filter_rects_never_overlap() {
        for w in [320.0, 360.0, 440.0, 900.0] {
            // 浏览：清空历史 / 清 Cookie / 编辑 互不重叠，搜索框不压按钮
            assert!(!overlaps(clear_rect(w), data_rect(w)), "清空 / 清 Cookie 在 {w} 重叠");
            assert!(!overlaps(data_rect(w), edit_rect(w)), "清 Cookie / 编辑 在 {w} 重叠");
            let sr = search_rect(w);
            assert!(sr.0 + sr.2 <= clear_rect(w).0, "搜索框压到按钮 {w}");
            // 搜索框里的输入控件在底板里
            let f = search_field_rect(w);
            assert!(f.0 >= sr.0 && f.0 + f.2 <= sr.0 + sr.2 && f.1 + f.3 <= sr.1 + sr.3, "{w}");
            // 第二行：上排单位菜单 + 范围文字；下排区间滑块占满宽、不与上排重叠
            assert!(!overlaps(unit_rect(), range_text_rect(w)), "菜单 / 范围文字 在 {w} 重叠");
            assert!(!overlaps(unit_rect(), slider_rect(w)), "菜单 / 滑块 在 {w} 重叠");
            assert!(!overlaps(range_text_rect(w), slider_rect(w)), "范围文字 / 滑块 在 {w} 重叠");
            assert!(slider_rect(w).2 >= 280.0 || w < 380.0, "滑块宽度 {w}");
            // 编辑：删除所选 / 完成
            assert!(!overlaps(bulk_rect(w), edit_rect(w)), "删除 / 完成 在 {w} 重叠");
        }
    }

    #[test]
    fn bar_buttons_hit_where_they_are_drawn() {
        let hit = |x: f32, y: f32, editing: bool| bar_hit(x, y, 440.0, editing);
        // 顶部一条以下不算
        assert_eq!(hit(edit_rect(440.0).0 + 10.0, BAR_H + 2.0, false), None);
        assert_eq!(hit(edit_rect(440.0).0 + 10.0, 20.0, false), Some(BarAction::ToggleEdit));
        assert_eq!(hit(clear_rect(440.0).0 + 10.0, 20.0, false), Some(BarAction::ClearHistory));
        assert_eq!(hit(data_rect(440.0).0 + 10.0, 20.0, false), Some(BarAction::ClearData));
        // 编辑模式：同一个位置换成「删除所选」，清空 / 清 Cookie 不在
        assert_eq!(hit(bulk_rect(440.0).0 + 10.0, 20.0, true), Some(BarAction::DeleteSelected));
        assert_eq!(hit(clear_rect(440.0).0 + 10.0, 20.0, true), None);
    }

    #[test]
    fn row_places_icon_before_text() {
        // 浏览：图标贴左内边距，文字在图标右侧 10
        assert_eq!(row_x(false), (16.0, 42.0));
        // 编辑：前面多一个复选框，图标和文字一起右移
        assert_eq!(row_x(true), (42.0, 68.0));
        for editing in [false, true] {
            let (icon_x, text_x) = row_x(editing);
            assert!(text_x - icon_x > ICON, "文字压到图标 editing={editing}");
        }
    }

    #[test]
    fn time_column_clears_scroller_and_hover_action() {
        for w in [320.0, 360.0, 440.0, 900.0] {
            let tw = text_width("03:56", 11.0);
            let x = time_x(w, tw);
            // 时间列右缘距列表右缘固定 40：滚动条碰不到它
            assert!((x + tw - (w - TIME_RIGHT_PAD)).abs() < 0.001, "时间右缘留白 {w}");
            // 删除按钮在时间右侧的留白里：不压到时间，也不贴列表右缘
            let action = action_rect(w, 0.0);
            assert!(action.0 - (x + tw) >= 4.0, "时间压到删除按钮 {w}");
            assert!(action.0 + action.2 <= w - PAD + 0.001, "删除按钮贴边 {w}");
            // 时间列左边仍给标题留出足够宽度（编辑模式文字最靠右）
            assert!(x - 12.0 - row_x(true).1 >= 160.0, "时间列挤占标题 {w}");
        }
    }

    #[test]
    fn range_bounds_unit_conversion() {
        let p = HistoryPanel::new();
        let now = 1_000_000_000i64;
        p.unit.set(0);
        p.set_range(1, 3);
        // 前 1~3 小时（取中间）：[now-3h, now-1h]
        assert_eq!(p.range_bounds(now), Some((now - 3 * 3600, now - 3600)));
        p.unit.set(1);
        p.set_range(0, 7);
        // 左端 0 = 现在：等价于「最近 7 天」
        assert_eq!(p.range_bounds(now), Some((now - 7 * 86_400, now)));
        p.unit.set(2);
        p.set_range(1, 2);
        assert_eq!(p.range_bounds(now), Some((now - 60 * 86_400, now - 30 * 86_400)));
        p.unit.set(3);
        assert_eq!(p.range_bounds(now), None);
        // 每个单位记着自己的区间：切回去还是原来的
        p.unit.set(0);
        assert_eq!(p.current_range(), (1, 3));
    }

    #[test]
    fn thumb_positions_left_now_right_past() {
        // 左 = 现在（0），右 = 过去（max）；近端在左、远端在右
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
        let p = HistoryPanel::new();
        p.unit.set(0);
        p.set_range(0, 24);
        assert_eq!(p.range_label(), "最近 24 小时");
        p.set_range(1, 5);
        assert_eq!(p.range_label(), "前 1~5 小时");
        p.unit.set(3);
        assert_eq!(p.range_label(), "全部记录");
    }

    #[test]
    fn heat_readout_yields_to_the_merge_switch_unless_it_fits() {
        let tip = "12月12日 22:48 ~ 12月13日 00:20 · 0 条";
        // 默认宽度（440）和更窄：读数比合并开关右边的空当宽，不画进标签
        assert!(!heat_tip_fits(440.0, tip));
        assert!(!heat_tip_fits(320.0, tip));
        assert!(heat_tip_fits(760.0, tip));
        // 放得下的时候：框从合并开关右边开始、贴着内容区右缘，读数整个在框里
        let r = heat_tip_rect(760.0);
        assert!(r.0 > merge_rect().0 + merge_rect().2);
        assert!((r.0 + r.2 - (760.0 - PAD)).abs() < 0.001);
        assert!(text_width(tip, RANGE_PX) <= r.2);
        // 很窄的时候框也不是负宽
        assert!(heat_tip_rect(320.0).2 >= 0.0);
        // 平时的范围文字短，一直是放得下的
        for label in ["最近 24 小时", "前 1~5 小时", "全部记录"] {
            assert!(heat_tip_fits(380.0, label), "{label}");
        }
    }

    #[test]
    fn local_time_conversion_matches_the_date() {
        // 2026-12-09 00:00:00 UTC。东边的时区已经是 9 日白天，西边的还在 8 日
        let (y, m, d, h, min) = tm_parts(1_796_774_400);
        assert_eq!(y, 2026);
        assert_eq!(m, 12);
        assert!(d == 8 || d == 9, "日期 {d}");
        assert!((0..24).contains(&h));
        assert_eq!(min, 0);
        assert_eq!(time_label(1_796_774_400).len(), 5);
    }

    /// 离屏预览历史抽屉（核对排版，不上屏）：浏览 440、编辑 440、全部档 320、全部档 760 四个场景并排。
    /// 全部档的两个都悬停在第 2 段热力上：窄的读数放不进右侧标签（走 tooltip），宽的画进标签。
    /// 网站图标用纯色方块代替（不联网、不读盘）：取到的画图标，没有的画地球
    ///   cargo test -p shell-windows -- --ignored render_history_preview --nocapture
    #[test]
    #[ignore]
    fn render_history_preview() {
        use crate::drawer;
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        crate::gfx::startup();
        crate::favicon::testing::preview_icons(&[
            ("https://www.zhihu.com", [0x00, 0x66, 0xFF]),
            ("https://github.com", [0x24, 0x29, 0x2E]),
            ("https://news.ycombinator.com", [0xFF, 0x66, 0x00]),
        ]);
        let p = HistoryPanel::new();
        let now = now_ts();
        let entries = vec![
            Entry { id: 1, ts: now, url: "https://www.zhihu.com/signin".into(), title: "知乎 - 有问题，就会有答案".into() },
            Entry { id: 2, ts: now - 3600, url: "https://github.com/xlaser/X1Browser".into(), title: "GitHub - xlaser/X1Browser".into() },
            Entry { id: 4, ts: now - 7200, url: "https://news.ycombinator.com/".into(), title: "Hacker News".into() },
            Entry {
                id: 3,
                ts: now - 86_400,
                url: "https://example.com/a/very/long/url/that/should/be/truncated".into(),
                title: "一个很长很长的页面标题用于核查标题与时间是否还会重叠".into(),
            },
        ];
        *p.entries.borrow_mut() = entries.clone();
        *p.items.borrow_mut() = build_items(&entries);
        p.unit.set(1);
        p.set_range(1, 7);
        *p.selected.borrow_mut() = [1, 2].into_iter().collect();

        let (w, h) = (2040, 400);
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, h).expect("离屏画布");
        unsafe {
            ReleaseDC(None, screen);
        }
        c.clear(gfx::rgb(0xE8, 0xEA, 0xED));
        // (左边, 宽, 编辑模式, 悬停的记录, 合并 + 全部档热力条)
        for (x, width, editing, hover, merged) in [
            (8, 440, false, Some(2), false),
            (464, 440, true, Some(4), false),
            (920, 320, false, None, true),
            (1272, 760, false, None, true),
        ] {
            p.editing.set(editing);
            p.hover_row.set(hover);
            p.hover_bar.set(if hover.is_some() { Some(BarAction::ClearData) } else { None });
            p.merge.set(merged);
            p.total_filtered.set(entries.len());
            if merged {
                p.unit.set(3);
                *p.filtered.borrow_mut() = entries.clone();
                *p.heat.borrow_mut() = history_view::compute_heat(&entries);
                *p.expanded.borrow_mut() = ["github.com".to_string()].into_iter().collect();
                p.hover_heat.set(Some(1));
                p.repage();
            } else {
                p.unit.set(1);
                *p.entries.borrow_mut() = entries.clone();
                *p.items.borrow_mut() = build_items(&entries);
            }
            let (x, width) = (x as f32, width as f32);
            let top = 8.0;
            c.fill_at(x as i32, top as i32, width as i32, h - 16, WHITE);
            drawer::render_header(&c, Scale(1.0), x, top, width, Drawer::History.title(), false, None, false);
            p.draw(&c, Scale(1.0), (x, top + drawer::HEADER_H, width, h as f32 - 16.0 - drawer::HEADER_H));
        }
        let path = std::env::temp_dir().join("lite-history-preview.png");
        let saved = c.save_png(&path.to_string_lossy());
        eprintln!("预览图: {}", path.display());
        assert!(saved);
    }
}
