//! 收藏栏：地址栏下面一排「图标 + 文字」的按钮，点一下打开对应的收藏。
//! 两种显示方式（设置里）：常显——占着布局空间，页面在它下面；自动隐藏（默认）——平时收起，
//! 鼠标移到地址栏上滑出来，离开 0.5 秒后滑回去。放不下的按钮收进右端的「»」，点开是一个菜单。
//!
//! 排版（[`layout`]）是纯函数，和 macOS 版的 bookmark_bar.rs 一致。
//! 显示状态放在这里（线程局部量）；栏画在浮层上（overlay.rs），鼠标消息也由浮层转过来——
//! 常显时也一样走浮层，画和点都只有一套。滑动动画只在动的那 0.18 秒里跑一个 60Hz 的定时器。

use crate::gfx::{self, Canvas, Painter, Rect};
use crate::shell;
use crate::tabbar::{self, TABBAR_H};
use crate::toolbar::TOOLBAR_H;
use crate::win::{self, Scale};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::ClientToScreen;

// ---- 排版（纯函数）----

/// 第一个按钮的左缘
pub const START_X: f32 = 8.0;
/// 按钮之间的间距（「»」与它左边的按钮之间也是它）。比图标到标题的距离大，
/// 图标才明显是跟着右边这个标题的
pub const GAP: f32 = 12.0;
/// 按钮内留白：图标和文字这一串的两边各一半
pub const PAD_X: f32 = 10.0;
/// 单个按钮的最大宽度（更长的标题截断）
pub const MAX_W: f32 = 240.0;
/// 「»」按钮的宽度
pub const OVERFLOW_W: f32 = 28.0;
/// 「»」按钮右缘到收藏栏右缘的距离
pub const OVERFLOW_RIGHT: f32 = 8.0;
/// 能完整放下「»」的最小栏宽；更窄时不显示任何按钮，避免按钮自身越界
const MIN_BAR_W: f32 = OVERFLOW_W;

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// 放得下的按钮：(收藏序号, 左缘)
    pub visible: Vec<(usize, f32)>,
    /// 「»」按钮的左缘；全部放得下或极窄降级为空布局时为 None
    pub overflow_x: Option<f32>,
}

/// 按钮宽度：内容（图标 + 文字）的宽度加留白，最宽 MAX_W
pub fn button_width(content_w: f32) -> f32 {
    (content_w.ceil() + PAD_X).min(MAX_W)
}

/// 「»」按钮的左缘
fn more_x(bar_w: f32) -> f32 {
    (bar_w - OVERFLOW_RIGHT - OVERFLOW_W).max(0.0)
}

/// 从左往右排，右缘不超过 `limit` 的按钮：(收藏序号, 左缘)
fn fit(widths: &[f32], limit: f32) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    let mut x = START_X;
    for (i, w) in widths.iter().enumerate() {
        if x + w > limit + 0.001 {
            break;
        }
        out.push((i, x));
        x += w + GAP;
    }
    out
}

/// 排一排收藏。全部放得下（右缘与左缘对称留白）时没有「»」；
/// 否则先给右端的「»」留出位置，再把放得下的按钮排进去——即使第一个就放不下也保留「»」。
pub fn layout(widths: &[f32], bar_w: f32) -> Layout {
    if widths.is_empty() || bar_w < MIN_BAR_W {
        return Layout { visible: Vec::new(), overflow_x: None };
    }
    let right = bar_w - START_X;
    let total = START_X + widths.iter().sum::<f32>() + GAP * widths.len().saturating_sub(1) as f32;
    if total <= right + 0.001 {
        return Layout { visible: fit(widths, right), overflow_x: None };
    }
    let overflow_x = more_x(bar_w);
    Layout { visible: fit(widths, overflow_x - GAP), overflow_x: Some(overflow_x) }
}

// ---- 状态 ----

/// 收藏栏的高度（逻辑像素）
pub const BAR_H: f32 = 28.0;
/// 收藏栏的顶边（浮层坐标）：地址栏下面
pub const TOP: f32 = TABBAR_H + TOOLBAR_H;
/// 按钮在栏里的位置：上下各留 2，左右贴着按钮自己的宽度
const BTN_Y: f32 = 2.0;
const BTN_H: f32 = BAR_H - BTN_Y * 2.0;
/// 行首网站图标的边长、图标到文字的距离
const ICON: f32 = 16.0;
const ICON_TEXT_GAP: f32 = 6.0;
/// 按钮上的文字的字号（逻辑像素）
const TEXT_PX: f32 = 12.0;
/// 鼠标离开地址栏和收藏栏之后多久收起
const HIDE_DELAY: Duration = Duration::from_millis(500);
/// 滑出 / 收回用多久
const ANIM_SECS: f32 = 0.18;

const BG: gfx::Color = gfx::rgb(0xF7, 0xF8, 0xFA);
const LINE: gfx::Color = tabbar::LINE;
const TEXT: gfx::Color = gfx::rgb(0x33, 0x35, 0x38);
const ACCENT: gfx::Color = tabbar::ACCENT;
const HOVER_BG: gfx::Color = tabbar::TAB_HOVER;

/// 右箭头（「»」画两个）
const CHEVRON: u32 = 0xE76C;

/// 鼠标指着栏上的什么
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// 第几条收藏的按钮
    Bookmark(usize),
    /// 「»」
    More,
}

#[derive(Default)]
struct State {
    /// 容器此刻的高度（0..BAR_H），栏贴着容器的下沿。常显时恒为 BAR_H
    height: f32,
    /// 滑动中：(开始的时刻, 起始高度, 目标高度)
    anim: Option<(Instant, f32, f32)>,
    /// 停下来的位置是展开的
    shown: bool,
    /// 到这个时刻就收起来；None = 不收（鼠标还在地址栏 / 栏上）
    hide_at: Option<Instant>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
}

impl State {
    /// 悬停换了没有
    fn set_hover(&mut self, hit: Option<Hit>) -> bool {
        let changed = self.hover != hit;
        self.hover = hit;
        changed
    }
}

thread_local! {
    pub(crate) static STATE: RefCell<State> = RefCell::new(State::default());
    static STATES: RefCell<HashMap<isize, State>> = RefCell::new(HashMap::new());
    static CURRENT: Cell<isize> = const { Cell::new(0) };
    /// 自检用：把「鼠标此刻在哪」定住。设了之后轮询按这个位置算，不问系统（见 testing::mouse）
    static PINNED_MOUSE: Cell<Option<(f32, f32)>> = const { Cell::new(None) };
}

/// 切到另一个主窗口的收藏栏状态（高度、动画、悬停、按下都按窗口保存）
pub(crate) fn set_context(id: isize) {
    let previous = CURRENT.with(|slot| slot.replace(id));
    if previous == id {
        return;
    }
    STATE.with_borrow_mut(|current| {
        STATES.with_borrow_mut(|states| {
            if previous != 0 {
                states.insert(previous, std::mem::replace(current, State::default()));
            }
            *current = states.remove(&id).unwrap_or_default();
        });
    });
}

fn pref(f: impl FnOnce(&lite_core::prefs::Prefs) -> bool) -> bool {
    shell::with_shell(|sh| f(&sh.prefs.borrow())).unwrap_or(false)
}

/// 设置里显示收藏栏
pub fn enabled() -> bool {
    pref(|p| p.bookmark_bar_visible)
}

/// 自动隐藏：平时收起，鼠标移到地址栏上才滑出来
fn auto_hide() -> bool {
    pref(|p| p.bookmark_bar_auto_hide)
}

/// 常显：占着布局空间，页面在它下面
pub fn pinned() -> bool {
    enabled() && !auto_hide()
}

/// 页面要给收藏栏让出的高度（逻辑像素）：只有常显时才让
pub fn content_extra() -> f32 {
    if pinned() {
        BAR_H
    } else {
        0.0
    }
}

/// 容器此刻的高度
fn height() -> f32 {
    if pinned() {
        BAR_H
    } else {
        STATE.with_borrow(|s| s.height)
    }
}

/// 此刻露出来的那一块（浮层坐标）：从地址栏下沿开始、`height` 这么高。收着的时候是 None。
/// 全屏时界面上只有页面，收藏栏不显示
pub fn visible_rect(width: f32) -> Option<Rect> {
    if crate::window::fullscreen() {
        return None;
    }
    let h = height();
    (h >= 1.0).then_some((0.0, TOP, width, h))
}

/// 栏本身的顶边（浮层坐标）：28 高的栏贴着容器的下沿，滑出一半时它在窗口上更靠下、上面被裁掉
fn bar_top() -> f32 {
    TOP + height() - BAR_H
}

// ---- 按钮 ----

/// 每条收藏在栏上显示的标题：前 20 个字，再长的截断
pub fn shown_title(title: &str) -> String {
    title.chars().take(20).collect()
}

/// 按钮里图标和文字一共多宽（逻辑像素）
fn content_width(title: &str, s: Scale) -> f32 {
    ICON + ICON_TEXT_GAP + gfx::text_width(&shown_title(title), gfx::Font::ui(TEXT_PX * s.0)) / s.0
}

/// 窗口的逻辑宽度和缩放
fn metrics() -> (f32, Scale) {
    let parent = crate::window::window();
    let s = Scale::for_window(parent);
    let (w, _) = win::client_size(parent);
    (s.logical(w), s)
}

/// 各收藏的按钮宽度
fn widths(items: &[lite_core::bookmarks::Bookmark], s: Scale) -> Vec<f32> {
    items.iter().map(|b| button_width(content_width(&b.title, s))).collect()
}

/// (此刻的排版, 各收藏的按钮宽度)
fn plan(width: f32, s: Scale) -> (Layout, Vec<f32>) {
    let widths = widths(&shell::bookmarks(), s);
    let lay = layout(&widths, width);
    (lay, widths)
}

/// (x, y)（相对栏的左上角）落在哪个按钮上
fn hit_at(x: f32, y: f32, lay: &Layout, widths: &[f32]) -> Option<Hit> {
    if y < BTN_Y || y >= BTN_Y + BTN_H {
        return None;
    }
    for &(i, bx) in &lay.visible {
        if x >= bx && x < bx + widths[i] {
            return Some(Hit::Bookmark(i));
        }
    }
    lay.overflow_x.and_then(|mx| (x >= mx && x < mx + OVERFLOW_W).then_some(Hit::More))
}

/// 栏上的 (x, y)（浮层坐标）落在哪个按钮上
pub fn hit_test(x: f32, y: f32) -> Option<Hit> {
    let (width, s) = metrics();
    let (lay, widths) = plan(width, s);
    hit_at(x, y - bar_top(), &lay, &widths)
}

// ---- 展开 / 收起 ----

/// 显示方式可能变了（保存设置、全屏进出）：按设置把状态摆正
pub fn sync() {
    if pinned() {
        STATE.with_borrow_mut(|s| {
            s.hide_at = None;
            s.anim = None;
            s.shown = true;
            s.height = BAR_H;
        });
        crate::window::bar_timer(false);
    } else if !enabled() {
        STATE.with_borrow_mut(|s| {
            s.hide_at = None;
            s.shown = false;
            s.anim = None;
            s.height = 0.0;
            s.hover = None;
            s.pressed = None;
        });
        crate::window::bar_timer(false);
    }
}

/// 收藏增删改、窗口变宽变窄之后：按钮重排，放不下的收进「»」
pub fn refresh() {
    crate::tooltip::set_text(crate::overlay::hwnd(), None);
    sync();
    let n = shell::bookmarks().len();
    // 悬停 / 按着的按钮可能已经不在了
    STATE.with_borrow_mut(|s| {
        let valid = |hit: Option<Hit>| match hit {
            Some(Hit::Bookmark(i)) if i >= n => None,
            other => other,
        };
        s.hover = valid(s.hover);
        s.pressed = valid(s.pressed);
    });
    crate::overlay::update();
}

/// 滑出（show）或收回
fn animate(show: bool) {
    if show && !enabled() {
        return;
    }
    let from = height();
    let to = if show { BAR_H } else { 0.0 };
    STATE.with_borrow_mut(|s| s.anim = Some((Instant::now(), from, to)));
    crate::window::bar_timer(true);
}

/// 动画定时器（60Hz，只在滑动期间跑）：每拍走一步，到了终点就停
pub fn tick() {
    let Some((start, from, to)) = STATE.with_borrow(|s| s.anim) else {
        crate::window::bar_timer(false);
        return;
    };
    let t = (start.elapsed().as_secs_f32() / ANIM_SECS).min(1.0);
    // 先快后慢
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    set_height(from + (to - from) * eased);
    if t >= 1.0 {
        let shown = to > 1.0;
        STATE.with_borrow_mut(|s| {
            s.anim = None;
            s.shown = shown;
            if !shown {
                s.hover = None;
                s.pressed = None;
            }
        });
        crate::window::bar_timer(false);
    }
}

fn set_height(h: f32) {
    STATE.with_borrow_mut(|s| s.height = h.clamp(0.0, BAR_H));
    crate::overlay::update();
}

/// 轮询（0.3 秒一次）：到了收起的时刻就收回
pub fn poll() {
    let due = STATE.with_borrow(|s| s.hide_at.is_some_and(|at| Instant::now() >= at));
    if !due {
        return;
    }
    let showing = STATE.with_borrow(|s| s.shown || s.anim.is_some());
    STATE.with_borrow_mut(|s| s.hide_at = None);
    if showing {
        animate(false);
    }
}

/// 鼠标移到了窗口客户区的 (x, y)（浮层坐标）：决定收藏栏展开 / 保持 / 计划收起。
/// 鼠标在网页上、地址栏的控件里时，主窗口和浮层的窗口过程收不到移动消息——
/// 所以鼠标钩子和轮询也会调它
pub fn note_mouse(x: f32, y: f32, width: f32) {
    if !enabled() || !auto_hide() || crate::window::fullscreen() {
        return;
    }
    // 地址栏左右留一点余量：贴着地址栏的边儿走也算
    let (ax, _, aw, _) = crate::toolbar::address_rect(width);
    let in_address = x >= ax - 6.0 && x < ax + aw + 6.0 && y >= TABBAR_H && y < TABBAR_H + TOOLBAR_H;
    let h = height();
    let in_bar = h > 0.5 && x >= 0.0 && x < width && y >= TOP - 1.0 && y < TOP + h + 1.0;
    if in_address || in_bar {
        STATE.with_borrow_mut(|s| s.hide_at = None);
        let showing = STATE.with_borrow(|s| s.shown || s.anim.is_some_and(|(_, _, to)| to > 1.0));
        if !showing {
            animate(true);
        }
    } else {
        let (showing, scheduled) = STATE.with_borrow(|s| (s.shown || s.anim.is_some(), s.hide_at.is_some()));
        if showing && !scheduled {
            STATE.with_borrow_mut(|s| s.hide_at = Some(Instant::now() + HIDE_DELAY));
        }
    }
}

/// 把鼠标此刻在窗口里的位置报给 [`note_mouse`]。
/// 轮询用：鼠标停在网页上不再动的时候，也要能按计划收起
pub fn poll_mouse() {
    let (width, s) = metrics();
    // 自检定住了鼠标位置：按它算
    if let Some((x, y)) = PINNED_MOUSE.with(Cell::get) {
        note_mouse(x, y, width);
        return;
    }
    let Some(at) = win::cursor_in(crate::window::window()) else { return };
    note_mouse(s.logical(at.0), s.logical(at.1), width);
}

// ---- 鼠标 ----

/// 悬停提示：按钮是「完整标题 + 完整网址」，「»」是「更多收藏」
fn tooltip_for(hit: Option<Hit>) -> Option<String> {
    match hit {
        Some(Hit::Bookmark(i)) => shell::bookmarks().get(i).map(|b| {
            if b.title.is_empty() {
                b.url.clone()
            } else {
                format!("{}\n{}", b.title, b.url)
            }
        }),
        Some(Hit::More) => Some("更多收藏".to_string()),
        None => None,
    }
}

/// 悬停目标（一个按钮）在浮层上的矩形：提示贴着它摆
fn hit_rect(hit: Hit, lay: &Layout, widths: &[f32]) -> Option<Rect> {
    match hit {
        Hit::Bookmark(i) => {
            let (_, x) = lay.visible.iter().copied().find(|(k, _)| *k == i)?;
            Some((x, bar_top() + BTN_Y, widths[i], BTN_H))
        }
        Hit::More => lay.overflow_x.map(|mx| (mx, bar_top() + BTN_Y, OVERFLOW_W, BTN_H)),
    }
}

/// 悬停目标的提示：贴在那个按钮的正下方、左缘对齐。不跟着鼠标——鼠标偏上时跟着鼠标的提示
/// 正好压在按钮上（2026-12-17 用户看到 bilibili 按钮被提示盖住了下半截）
fn show_tip(hit: Option<Hit>) {
    let owner = crate::overlay::hwnd();
    let Some(text) = tooltip_for(hit) else {
        crate::tooltip::set_text(owner, None);
        return;
    };
    let (width, s) = metrics();
    let (lay, widths) = plan(width, s);
    // 悬停目标是刚算出来的，正常都在栏上；万一不在，退回跟着鼠标
    match hit.and_then(|hit| hit_rect(hit, &lay, &widths)) {
        Some(rect) => crate::tooltip::set_text_below(owner, Some(text), rect),
        None => crate::tooltip::set_text(owner, Some(text)),
    }
}

/// 鼠标移到栏上的 (x, y)（浮层坐标）。返回悬停变了没有
pub fn on_move(x: f32, y: f32) -> bool {
    let (width, _) = metrics();
    note_mouse(x, y, width);
    let hit = hit_test(x, y);
    show_tip(hit);
    STATE.with_borrow_mut(|s| s.set_hover(hit))
}

/// 左键按在栏上：记住按的是哪个按钮（捕获鼠标由浮层管）。返回是不是按在按钮上
pub fn on_left_down(x: f32, y: f32) -> bool {
    let hit = hit_test(x, y);
    STATE.with_borrow_mut(|s| s.pressed = hit);
    hit.is_some()
}

/// 左键松开在栏上：按下和抬起在同一个按钮上才是点击，把它交出来（由调用方放开鼠标捕获之后再执行）。
/// 顺带清掉按下的状态
pub fn take_click(x: f32, y: f32) -> Option<Hit> {
    let pressed = STATE.with_borrow_mut(|s| s.pressed.take());
    let hit = hit_test(x, y);
    match (pressed, hit) {
        (Some(pressed), Some(hit)) if pressed == hit => Some(pressed),
        _ => None,
    }
}

/// 失去鼠标捕获：按下的状态作废
pub fn cancel_press() {
    STATE.with_borrow_mut(|s| s.pressed = None);
}

/// 鼠标离开了浮层（走到页面上、或者出了窗口）：悬停清掉。返回有没有东西可清
pub fn clear_hover() -> bool {
    crate::tooltip::set_text(crate::overlay::hwnd(), None);
    STATE.with_borrow_mut(|s| s.set_hover(None))
}

/// 右键按在收藏的按钮上：菜单「在新标签页打开」「编辑…」「删除」。返回是不是按在按钮上
pub fn on_right_down(x: f32, y: f32) -> bool {
    let Some(Hit::Bookmark(i)) = hit_test(x, y) else { return false };
    // 编号从 1 起：0 是「用户没选」
    let items: [win::MenuItem; 3] = [("在新标签页打开", 1), ("编辑…", 2), ("删除", 3)];
    let at = win::cursor_screen().unwrap_or_default();
    if let Some(choice) = win::popup_menu(&items, at, crate::overlay::hwnd()) {
        match choice {
            1 => shell::open_bookmark(i, true),
            2 => shell::rename_bookmark_dialog(i),
            3 => remove(i),
            _ => {}
        }
    }
    true
}

/// 「»」菜单里的项：编号 =（收藏序号 + 1）× 8 + 动作，动作用 1..=4（打开 / 在新标签页打开 / 编辑… / 删除）。
/// 编号最小是 9，不会和「用户没选」的 0 撞上
fn encode(idx: usize, action: u32) -> u32 {
    ((idx + 1) * 8 + action as usize) as u32
}

fn decode(id: u32) -> Option<(usize, u32)> {
    let action = id % 8;
    let idx = usize::try_from(id / 8).ok()?.checked_sub(1)?;
    (action >= 1).then_some((idx, action))
}

fn remove(idx: usize) {
    let url = shell::bookmarks().get(idx).map(|b| b.url.clone()).unwrap_or_default();
    shell::remove_bookmark(&url);
}

/// 点一个按钮：收藏按钮打开那条收藏，「»」弹出放不下的收藏
pub fn activate(hit: Hit) {
    match hit {
        Hit::Bookmark(i) => shell::open_bookmark_by_pref(i),
        Hit::More => popup_overflow(),
    }
}

/// 相当于在「»」菜单里对第 idx 条收藏选了一项（见 [`encode`]）。自检用：不真弹菜单
fn overflow_pick(id: u32) {
    let Some((i, action)) = decode(id) else { return };
    match action {
        1 => shell::open_bookmark_by_pref(i),
        2 => shell::open_bookmark(i, true),
        3 => shell::rename_bookmark_dialog(i),
        4 => remove(i),
        _ => {}
    }
}

/// 「»」菜单项的位图：有站点图标用站点的，没有就画一个和栏上一样的地球
fn menu_icon(url: &str) -> Option<windows::Win32::Graphics::Gdi::HBITMAP> {
    if let Some(icon) = crate::favicon::site_icon(url) {
        return icon.image().hbitmap();
    }
    let screen = unsafe { windows::Win32::Graphics::Gdi::GetDC(None) };
    let canvas = Canvas::new(screen, 16, 16)?;
    unsafe {
        windows::Win32::Graphics::Gdi::ReleaseDC(None, screen);
    }
    canvas.clear(gfx::rgb(0xFF, 0xFF, 0xFF));
    canvas.icon(crate::tabbar::glyph::GLOBE, 8.0, 8.0, 16.0, gfx::rgb(0x80, 0x80, 0x80));
    canvas.hbitmap()
}

/// 「»」：弹出放不下的收藏，每项带子菜单（打开 / 在新标签页打开 / 编辑… / 删除）。
/// 菜单左上角贴着按钮的左下角，往下展开
fn popup_overflow() {
    let (width, s) = metrics();
    let (lay, _) = plan(width, s);
    let Some(mx) = lay.overflow_x else { return };
    let items = shell::bookmarks();
    let nodes: Vec<win::MenuNode> = (lay.visible.len()..items.len())
        .map(|i| {
            let title = if items[i].title.is_empty() { items[i].url.clone() } else { items[i].title.clone() };
            let node = win::MenuNode::menu(
                title,
                vec![
                    win::MenuNode::item("打开", encode(i, 1)),
                    win::MenuNode::item("在新标签页打开", encode(i, 2)),
                    win::MenuNode::item("编辑…", encode(i, 3)),
                    win::MenuNode::item("删除", encode(i, 4)),
                ],
            );
            match menu_icon(&items[i].url) {
                Some(icon) => node.with_icon(icon),
                None => node,
            }
        })
        .collect();
    if nodes.is_empty() {
        return;
    }
    let overlay = crate::overlay::hwnd();
    let mut pt = POINT { x: s.px(mx), y: s.px(bar_top() + BTN_Y + BTN_H) };
    unsafe {
        let _ = ClientToScreen(overlay, &mut pt);
    }
    if let Some(id) = win::popup_menu_tree(&nodes, (pt.x, pt.y), overlay) {
        overflow_pick(id);
    }
}

// ---- 绘制 ----

/// 画收藏栏。`at` 是栏的矩形、`clip` 是此刻露出来的那一块（都是浮层坐标）：
/// 滑出到一半时只看得到栏的下半截
pub fn render(c: &Canvas, s: Scale, at: Rect, clip: Rect, width: f32) {
    render_with(c, s, at, clip, width, &shell::bookmarks());
}

/// 同 [`render`]，收藏由调用方给（离屏预览用）
pub(crate) fn render_with(c: &Canvas, s: Scale, at: Rect, clip: Rect, width: f32, items: &[lite_core::bookmarks::Bookmark]) {
    let p = Painter::new(c, s, (0.0, 0.0));
    c.clip(p.rect(clip));
    p.fill(at, BG);
    p.hline(at.0, at.1 + at.3 - 1.0, at.2, LINE);
    let widths = widths(items, s);
    let lay = layout(&widths, width);
    let hover = STATE.with_borrow(|st| st.hover);
    for &(i, x) in &lay.visible {
        if let Some(b) = items.get(i) {
            draw_button(&p, (x, at.1 + BTN_Y, widths[i], BTN_H), &b.title, &b.url, hover == Some(Hit::Bookmark(i)));
        }
    }
    if let Some(mx) = lay.overflow_x {
        let r = (mx, at.1 + BTN_Y, OVERFLOW_W, BTN_H);
        let hot = hover == Some(Hit::More);
        if hot {
            p.fill_round(r, 4.0, HOVER_BG);
        }
        // 两个小箭头拼成「»」
        let (cy, color) = (r.1 + BTN_H / 2.0, if hot { ACCENT } else { TEXT });
        p.icon(CHEVRON, r.0 + OVERFLOW_W / 2.0 - 3.0, cy, 8.0, color);
        p.icon(CHEVRON, r.0 + OVERFLOW_W / 2.0 + 3.0, cy, 8.0, color);
    }
    c.reset_clip();
}

/// 一个收藏按钮：网站图标 + 标题。悬停时浅色圆角底，图标和文字变蓝
fn draw_button(p: &Painter, r: Rect, title: &str, url: &str, hot: bool) {
    if hot {
        p.fill_round(r, 4.0, HOVER_BG);
    }
    let color = if hot { ACCENT } else { TEXT };
    let left = r.0 + PAD_X / 2.0;
    // 网站图标：还没取到、或者这个站点没有图标时画地球（位置一样占着，图标到了宽度不变）
    let (cx, cy) = p.at(left + ICON / 2.0, r.1 + r.3 / 2.0);
    let icon = crate::favicon::site_icon(url);
    tabbar::draw_site_icon(p.canvas(), icon.as_deref().map(|icon| icon.image()), cx, cy, ICON * p.scale().0);
    let text = p.ellipsis(&shown_title(title), r.2 - PAD_X - ICON - ICON_TEXT_GAP, TEXT_PX);
    p.text_in(&text, (left + ICON + ICON_TEXT_GAP, r.1, r.2 - PAD_X - ICON - ICON_TEXT_GAP, r.3), TEXT_PX, false, color, Canvas::LEFT);
}

// ---- 给自检程序用的入口（examples/bookmarks_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 容器此刻的高度（逻辑像素）
    pub fn height() -> f32 {
        super::height()
    }

    /// 停下来的位置是展开的
    pub fn shown() -> bool {
        STATE.with_borrow(|s| s.shown)
    }

    pub fn animating() -> bool {
        STATE.with_borrow(|s| s.anim.is_some())
    }

    /// 收起的时刻定下了没有（鼠标离开了地址栏和收藏栏）
    pub fn hide_scheduled() -> bool {
        STATE.with_borrow(|s| s.hide_at.is_some())
    }

    /// 此刻露出来的那一块（浮层坐标）；收着的时候是 None
    pub fn visible_rect() -> Option<Rect> {
        let (w, _) = metrics();
        super::visible_rect(w)
    }

    /// 第 i 条收藏的按钮（浮层坐标）；收进「»」里的是 None
    pub fn button(i: usize) -> Option<Rect> {
        let (width, s) = metrics();
        let (lay, widths) = plan(width, s);
        hit_rect(Hit::Bookmark(i), &lay, &widths)
    }

    /// 「»」按钮（浮层坐标）；全部放得下时是 None
    pub fn more_button() -> Option<Rect> {
        let (width, s) = metrics();
        let (lay, widths) = plan(width, s);
        hit_rect(Hit::More, &lay, &widths)
    }

    /// 收进「»」里的收藏的序号
    pub fn overflow_items() -> Vec<usize> {
        let (width, s) = metrics();
        let (lay, _) = plan(width, s);
        (lay.visible.len()..shell::bookmarks().len()).collect()
    }

    /// 鼠标指着栏上的什么
    pub fn hover() -> Option<Hit> {
        STATE.with_borrow(|s| s.hover)
    }

    /// 直接设悬停（离屏预览用）
    pub fn set_hover(hit: Option<Hit>) {
        STATE.with_borrow_mut(|s| s.hover = hit);
    }

    /// 相当于在「»」菜单里对第 idx 条收藏选了一项：1 打开 / 2 在新标签页打开 / 3 编辑… / 4 删除。
    /// 不真弹菜单
    pub fn overflow_pick(idx: usize, action: u32) {
        super::overflow_pick(encode(idx, action));
    }

    /// 改设置里的两个开关，并按新设置重新布局
    pub fn set_prefs(visible: bool, auto_hide: bool) {
        shell::testing::set_pref(|p| {
            p.bookmark_bar_visible = visible;
            p.bookmark_bar_auto_hide = auto_hide;
        });
        super::refresh();
        crate::window::content_changed();
    }

    /// 鼠标移到了窗口客户区的 (x, y)（浮层坐标），不经过消息。之后轮询也按这个位置算——
    /// 窗口不上屏时真的鼠标在哪和自检无关
    pub fn mouse(x: f32, y: f32) {
        PINNED_MOUSE.with(|p| p.set(Some((x, y))));
        let (w, _) = metrics();
        super::note_mouse(x, y, w);
    }

    /// 只把鼠标「定」在 (x, y)，不立刻算：下一次轮询才发现它挪了（鼠标停着不动的那种情况）
    pub fn park_mouse(x: f32, y: f32) {
        PINNED_MOUSE.with(|p| p.set(Some((x, y))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_fit_has_no_overflow() {
        let lay = layout(&[80.0, 100.0, 60.0], 400.0);
        assert_eq!(lay.visible, vec![(0, 8.0), (1, 100.0), (2, 212.0)]);
        assert!(lay.overflow_x.is_none());
        // 没有收藏时也没有「»」
        assert!(layout(&[], 400.0).overflow_x.is_none());
    }

    #[test]
    fn overflow_reserves_the_more_button_and_hides_the_rest() {
        // 400 宽：四个按钮占到 8+80+12+100+12+60+12+160=444，超过 400-8 → 要显示「»」
        let widths = [80.0, 100.0, 60.0, 160.0];
        let lay = layout(&widths, 400.0);
        assert_eq!(lay.overflow_x, Some(400.0 - 8.0 - 28.0));
        // 预留后上限是 400-8-28-12=352：前三个右缘 272 ≤ 352，第四个 444 > 352
        assert_eq!(lay.visible, vec![(0, 8.0), (1, 100.0), (2, 212.0)]);
        // 窗口变窄到 300：上限 252；第三个右缘 272 > 252
        assert_eq!(layout(&widths, 300.0).visible.len(), 2);
        // 再窄到 250：上限 202；第二个右缘 200 ≤ 202
        assert_eq!(layout(&widths, 250.0).visible.len(), 2);
        // 再窄到 180：上限 132；第二个右缘 200 > 132
        assert_eq!(layout(&widths, 180.0).visible.len(), 1);
        // 第一项就放不下：只剩「»」
        let lay = layout(&[900.0, 100.0], 300.0);
        assert!(lay.visible.is_empty() && lay.overflow_x.is_some());
    }

    #[test]
    fn window_widening_brings_buttons_back() {
        let widths = [80.0, 100.0, 60.0, 160.0];
        // 够宽时四个全放下、「»」消失
        let lay = layout(&widths, 600.0);
        assert_eq!(lay.visible.len(), 4);
        assert!(lay.overflow_x.is_none());
        // 刚好放下：右缘与左缘对称留白（8 + 400 + 12×3 = 444 ≤ 452 - 8）
        assert!(layout(&widths, 452.0).overflow_x.is_none());
        assert!(layout(&widths, 451.0).overflow_x.is_some());
    }

    #[test]
    fn visible_buttons_never_touch_the_more_button_or_bar_edge() {
        let widths = [240.0, 240.0, 130.0, 200.0, 55.5];
        for w in [0.0, 50.0, 100.0, 200.0, 333.0, 500.0, 777.0, 1200.0] {
            let lay = layout(&widths, w);
            let right = w - START_X;
            for &(i, x) in &lay.visible {
                let edge = x + widths[i];
                let limit = lay.overflow_x.map_or(right, |ox| ox - GAP);
                assert!(edge <= limit + 0.001, "按钮 {i} 越界 w={w}");
            }
            // 放得下的按钮是前缀：不会跳着显示
            for (k, &(i, _)) in lay.visible.iter().enumerate() {
                assert_eq!(i, k, "不是前缀 w={w}");
            }
        }
    }

    #[test]
    fn narrow_bars_keep_the_more_button_inside_or_degrade_to_no_buttons() {
        assert_eq!(layout(&[], 0.0), Layout { visible: Vec::new(), overflow_x: None });
        for w in [0.0, 20.0] {
            let lay = layout(&[80.0], w);
            assert!(lay.visible.is_empty() && lay.overflow_x.is_none(), "宽度 {w} 应降级为空布局");
        }
        for w in [28.0, 35.0, 36.0] {
            let lay = layout(&[80.0], w);
            let x = lay.overflow_x.expect("第一项即溢出时保留「»」");
            assert!(lay.visible.is_empty());
            assert!(x >= 0.0 && x + OVERFLOW_W <= w + 0.001, "「»」越界：宽度 {w}，x={x}");
        }
        assert_eq!(layout(&[80.0], 36.0).overflow_x, Some(0.0));
    }

    #[test]
    fn button_width_is_content_plus_padding_capped() {
        assert_eq!(button_width(61.3), 72.0);
        assert_eq!(button_width(400.0), 240.0);
    }

    #[test]
    fn hits_follow_the_layout() {
        let widths = [80.0, 100.0, 60.0, 160.0];
        let lay = layout(&widths, 400.0);
        // 第一个按钮：x 8..88，y 2..26
        assert_eq!(hit_at(8.0, 2.0, &lay, &widths), Some(Hit::Bookmark(0)));
        assert_eq!(hit_at(87.9, 25.9, &lay, &widths), Some(Hit::Bookmark(0)));
        assert_eq!(hit_at(88.0, 14.0, &lay, &widths), None, "按钮之间的缝");
        assert_eq!(hit_at(30.0, 1.9, &lay, &widths), None, "栏里按钮上下的留白");
        // 「»」：x 364..392
        assert_eq!(hit_at(364.0, 14.0, &lay, &widths), Some(Hit::More));
        assert_eq!(hit_at(392.0, 14.0, &lay, &widths), None);
        // 全部放得下时没有「»」：同一个位置是第四个按钮（284..444）
        let lay = layout(&widths, 600.0);
        assert_eq!(hit_at(364.0, 14.0, &lay, &widths), Some(Hit::Bookmark(3)));
    }

    #[test]
    fn menu_ids_round_trip() {
        assert_eq!(encode(0, 1), 9);
        assert_eq!(encode(3, 4), 36);
        assert_eq!(decode(9), Some((0, 1)));
        assert_eq!(decode(36), Some((3, 4)));
        // 0 是「用户没选」，1..=8 里也没有哪一项
        for id in [0, 1, 5, 8] {
            assert_eq!(decode(id), None, "编号 {id}");
        }
    }

    #[test]
    fn slide_reaches_its_target_and_stops() {
        // 已经过了动画时长：一步到位，定时器关掉
        STATE.with_borrow_mut(|s| {
            s.height = BAR_H;
            s.shown = true;
            s.anim = Some((Instant::now() - Duration::from_secs(1), BAR_H, 0.0));
        });
        tick();
        assert_eq!(height(), 0.0);
        assert!(!STATE.with_borrow(|s| s.shown || s.anim.is_some()));
        // 往回滑：刚开始，几乎没动，还在滑
        STATE.with_borrow_mut(|s| s.anim = Some((Instant::now(), 0.0, BAR_H)));
        tick();
        assert!(height() < 0.5, "高度 {}", height());
        assert!(STATE.with_borrow(|s| s.anim.is_some()), "还在滑");
        assert!(visible_rect(1000.0).is_none(), "露出不足 1 像素等于没露出来");
        // 没有滑动在跑的时候收到定时器：什么都不做
        let before = height();
        STATE.with_borrow_mut(|s| s.anim = None);
        tick();
        assert_eq!(height(), before);
    }
}
