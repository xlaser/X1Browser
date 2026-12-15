//! 收藏抽屉的面板：两行一项（标题 / 网址）。
//! 默认是浏览模式——没有复选框和行内操作按钮，点击整行打开网页（hover 高亮），右键有菜单；
//! 点右上「编辑」进入编辑模式，才出现勾选、重命名、上移/下移、删除与批量删除。
//! 工具条只保留「添加当前页 / 编辑」；「新标签打开」「显示收藏栏」是全局偏好，放在设置里。
//!
//! 和 macOS 版的差别只在控件：右键菜单用系统弹出菜单，编辑收藏用 dialog.rs 的小对话框，
//! 站点图标没取到时画地球。收藏数据在壳里（lite-core 的 Bookmarks），这里每次都现读。

use crate::drawer::{contains, Msg, Panel, Rect};
use crate::gfx::{self, Canvas, Painter};
use crate::scroll::Scroll;
use crate::shell;
use crate::tabbar;
use crate::win::Scale;
use lite_core::bookmarks::Bookmark;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};

/// 顶部一条（「添加当前页」「编辑」）
const BAR_H: f32 = 44.0;
pub const ROW_H: f32 = 56.0;
/// 编辑模式下列表顶部的「全选」行
const HEADER_H: f32 = 34.0;
const PAD: f32 = 16.0;
const CHECK: f32 = 16.0;
/// 编辑模式下行尾操作按钮的边长
const ACTION: f32 = 22.0;
const ACTION_GAP: f32 = 6.0;
const BTN_H: f32 = 28.0;
const BTN_W: f32 = 64.0;
const BTN_GAP: f32 = 6.0;
/// 行首网站图标的边长
const ICON: f32 = 16.0;
const ICON_TEXT_GAP: f32 = 10.0;
/// 列表内容在最后一条收藏下面多留的空白
const LIST_TAIL: f32 = 10.0;

/// 图标字体的字形
mod glyph {
    /// 铅笔（编辑）
    pub const EDIT: u32 = 0xE70F;
    pub const UP: u32 = 0xE74A;
    pub const DOWN: u32 = 0xE74B;
    /// 垃圾桶
    pub const TRASH: u32 = 0xE74D;
}

const ACCENT: gfx::Color = gfx::rgb(0x1A, 0x73, 0xE8);
const TITLE: gfx::Color = gfx::rgb(0x24, 0x24, 0x24);
const URL: gfx::Color = gfx::rgb(0x73, 0x73, 0x73);
const NOTE: gfx::Color = gfx::rgb(0x80, 0x80, 0x80);
const WHITE: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);
const ROW_SUB: gfx::Color = gfx::rgb(0x4D, 0x4D, 0x4D);
/// 顶部一条底部的线
const LINE: gfx::Color = gfx::rgb(0xE6, 0xE6, 0xE6);
/// 「全选」行底部的线
const HEADER_LINE: gfx::Color = gfx::rgb(0xEB, 0xEB, 0xEB);
const ROW_LINE: gfx::Color = gfx::rgb(0xF0, 0xF0, 0xF0);
/// 浏览模式：整行可点，悬停淡蓝底
const ROW_HOVER: gfx::Color = gfx::rgb(0xED, 0xF1, 0xFE);
/// 编辑模式：悬停浅灰底
const ROW_HOVER_EDIT: gfx::Color = gfx::rgb(0xF3, 0xF4, 0xF6);
/// 行内操作按钮悬停时的底色、「编辑」悬停时的底色
const HOVER_BG: gfx::Color = gfx::rgb(0xE8, 0xF0, 0xFE);
const CHECK_BORDER: gfx::Color = gfx::rgb(0xB8, 0xB8, 0xB8);
const ACTION_COLOR: gfx::Color = gfx::rgb(0x47, 0x47, 0x52);
const TRASH: gfx::Color = gfx::rgb(0xBF, 0x33, 0x33);
/// 「+ 添加当前页」
const ADD_BG: gfx::Color = gfx::rgb(0xE8, 0xF0, 0xFD);
const ADD_HOVER: gfx::Color = gfx::rgb(0xD2, 0xE2, 0xFD);
/// 「删除所选」：有选中是红的，没选中是灰的
const BULK_BG: gfx::Color = gfx::rgb(0xFC, 0xE9, 0xE9);
const BULK_HOVER: gfx::Color = gfx::rgb(0xFE, 0xE9, 0xE9);
const BULK_TEXT: gfx::Color = gfx::rgb(0xD9, 0x33, 0x33);
const BULK_OFF_BG: gfx::Color = gfx::rgb(0xF5, 0xF5, 0xF5);
const BULK_OFF_TEXT: gfx::Color = gfx::rgb(0x99, 0x99, 0x99);

/// 点在列表的一行上是什么意思
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowAction {
    /// 浏览模式：点击整行打开（开在哪由「新标签打开」的设置决定）
    Open,
    /// 右键菜单：在新标签页打开
    OpenNewTab,
    Check,
    Edit,
    Up,
    Down,
    Delete,
}

/// 编辑模式下行尾的操作按钮，从左往右
const ROW_BUTTONS: [RowAction; 4] = [RowAction::Edit, RowAction::Up, RowAction::Down, RowAction::Delete];

/// 顶部一条上的按钮
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarAction {
    AddCurrent,
    DeleteSelected,
    /// 「编辑」/「完成」
    ToggleEdit,
}

pub struct BookmarksPanel {
    /// 顶部一条上悬停的按钮
    hover_bar: Cell<Option<BarAction>>,
    /// 悬停的行，和悬停在它上面的操作按钮（浏览模式下整行都是「打开」）
    hover_row: Cell<Option<usize>>,
    hover_action: Cell<Option<RowAction>>,
    /// 编辑模式（默认关闭：单纯浏览、点击打开）
    editing: Cell<bool>,
    /// 编辑模式里勾选的收藏（按网址）
    selected: RefCell<HashSet<String>>,
    /// 面板自己按住了鼠标（拖滚动条）
    captured: Cell<bool>,
    scroll: RefCell<Scroll>,
    /// 内容区的矩形（浮层坐标）和缩放
    geom: Cell<Option<(Rect, Scale)>>,
}

thread_local! {
    static PANELS: RefCell<HashMap<isize, &'static BookmarksPanel>> = RefCell::new(HashMap::new());
}

/// 收藏面板（每个主窗口一个，实例随进程存在）
pub fn panel() -> &'static BookmarksPanel {
    panel_for(crate::window::context_id())
}

fn panel_for(id: isize) -> &'static BookmarksPanel {
    PANELS.with(|panels| {
        let mut panels = panels.borrow_mut();
        *panels.entry(id).or_insert_with(|| Box::leak(Box::new(BookmarksPanel::new())))
    })
}

impl BookmarksPanel {
    fn new() -> Self {
        BookmarksPanel {
            hover_bar: Cell::new(None),
            hover_row: Cell::new(None),
            hover_action: Cell::new(None),
            editing: Cell::new(false),
            selected: RefCell::new(HashSet::new()),
            captured: Cell::new(false),
            scroll: RefCell::new(Scroll::default()),
            geom: Cell::new(None),
        }
    }

    /// 列表内容有多高（逻辑像素）：各行 + 编辑模式的「全选」行 + 末尾的空白
    fn content_h(&self, rows: usize) -> f32 {
        rows as f32 * ROW_H + if self.editing.get() { HEADER_H } else { 0.0 } + LIST_TAIL
    }
}

// ---- 几何（相对内容区左上角的逻辑坐标）----

/// 「+ 添加当前页」：浏览模式才有
fn add_rect() -> Rect {
    (PAD, 8.0, 118.0, BTN_H)
}

/// 「编辑」/「完成」：最右
fn edit_rect(w: f32) -> Rect {
    (w - PAD - BTN_W, 8.0, BTN_W, BTN_H)
}

/// 编辑模式：「删除所选（N）」，在「完成」左边
fn bulk_rect(w: f32) -> Rect {
    (w - PAD - BTN_W - BTN_GAP - 130.0, 8.0, 130.0, BTN_H)
}

/// (x, y) 落在顶部一条的哪个按钮上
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
    } else if contains(add_rect(), x, y) {
        return Some(BarAction::AddCurrent);
    }
    None
}

/// 行首网站图标的横坐标。编辑模式在前面多一个复选框，图标和文字一起右移
fn icon_x(editing: bool) -> f32 {
    PAD + if editing { CHECK + 10.0 } else { 0.0 }
}

/// 标题、网址的横坐标：图标右侧
fn text_x(editing: bool) -> f32 {
    icon_x(editing) + ICON + ICON_TEXT_GAP
}

/// 行尾四个操作按钮一共占多宽
fn action_area_w() -> f32 {
    4.0 * ACTION + 3.0 * ACTION_GAP
}

/// 标题、网址最多画多宽：右边要给行尾的操作按钮留位置
fn text_max_width(w: f32, editing: bool) -> f32 {
    (w - text_x(editing) - if editing { action_area_w() } else { 0.0 } - PAD).max(40.0)
}

/// 「全选」行里的复选框（相对那一行的顶边）
fn header_check_rect() -> Rect {
    (PAD, (HEADER_H - CHECK) / 2.0, CHECK, CHECK)
}

fn check_rect(row: usize) -> Rect {
    (PAD, row as f32 * ROW_H + (ROW_H - CHECK) / 2.0, CHECK, CHECK)
}

/// 第 row 行行尾第 i 个操作按钮（见 [`ROW_BUTTONS`]）
fn action_rect(row: usize, i: usize, w: f32) -> Rect {
    (w - PAD - action_area_w() + i as f32 * (ACTION + ACTION_GAP), row as f32 * ROW_H + (ROW_H - ACTION) / 2.0, ACTION, ACTION)
}

/// 列表可视区（内容区去掉顶部一条）
fn list_view(w: f32, h: f32) -> Rect {
    (0.0, BAR_H, w, (h - BAR_H).max(0.0))
}

impl BookmarksPanel {
    /// 列表可视区的高度
    fn view_h(&self) -> f32 {
        self.geom.get().map_or(0.0, |(body, _)| (body.3 - BAR_H).max(0.0))
    }

    /// 内容区里的 (x, y) 落在第几行上、是什么意思；空白处、「全选」行上是 None。
    /// `offset` 是列表卷上去的距离：「全选」行跟着内容一起滚
    fn row_hit(&self, x: f32, y: f32, w: f32, rows: usize) -> Option<(usize, RowAction)> {
        let y = y - BAR_H + self.scroll.borrow().offset();
        let editing = self.editing.get();
        let y = y - if editing { HEADER_H } else { 0.0 };
        if y < 0.0 {
            return None;
        }
        let row = (y / ROW_H).floor() as usize;
        if row >= rows {
            return None;
        }
        if !editing {
            return Some((row, RowAction::Open));
        }
        if contains(check_rect(row), x, y) {
            return Some((row, RowAction::Check));
        }
        for (i, action) in ROW_BUTTONS.iter().enumerate() {
            if contains(action_rect(row, i, w), x, y) {
                return Some((row, *action));
            }
        }
        // 点行内空白也算勾选（不用非得点中小方框）
        Some((row, RowAction::Check))
    }

    fn clamp_scroll(&self, rows: usize) {
        self.scroll.borrow_mut().clamp(self.view_h(), self.content_h(rows));
    }

    /// 内容变了、模式换了之后：滚动收回来，重画
    fn refresh(&self) {
        self.clamp_scroll(shell::bookmarks().len());
        crate::overlay::invalidate();
    }
}

// ---- 绘制 ----

const EMPTY_TEXT: &str = "还没有收藏。点上方「添加当前页」，或在网页上按 Ctrl+D。";

/// 一枚文字按钮（药丸）。`bg`：None = 平时没有底色，悬停时浅蓝
fn draw_pill(p: &Painter, r: Rect, label: &str, hover: bool, bg: Option<gfx::Color>, color: gfx::Color) {
    match bg {
        Some(bg) => p.fill_round(r, 6.0, bg),
        None if hover => p.fill_round(r, 6.0, HOVER_BG),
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

/// 行尾操作按钮的图标和颜色
fn row_glyph(action: RowAction) -> (u32, gfx::Color) {
    match action {
        RowAction::Edit => (glyph::EDIT, ACTION_COLOR),
        RowAction::Up => (glyph::UP, ACTION_COLOR),
        RowAction::Down => (glyph::DOWN, ACTION_COLOR),
        _ => (glyph::TRASH, TRASH),
    }
}

impl BookmarksPanel {
    fn draw(&self, c: &Canvas, s: Scale, body: Rect) {
        self.draw_with(c, s, body, &shell::bookmarks());
    }

    /// 画面板。`rows` 是此刻的收藏（离屏预览时由调用方给）
    fn draw_with(&self, c: &Canvas, s: Scale, body: Rect, rows: &[Bookmark]) {
        let p = Painter::new(c, s, (body.0, body.1));
        self.draw_bar(&p, body.2);
        self.draw_list(&p, body.2, body.3, rows);
    }

    fn draw_bar(&self, p: &Painter, w: f32) {
        p.fill((0.0, 0.0, w, BAR_H), WHITE);
        let hover = self.hover_bar.get();
        let editing = self.editing.get();
        // 「+ 添加当前页」只在浏览模式显示（编辑模式下让位给「删除所选」，窄宽度也不重叠）
        if !editing {
            let hot = hover == Some(BarAction::AddCurrent);
            draw_pill(p, add_rect(), "+ 添加当前页", false, Some(if hot { ADD_HOVER } else { ADD_BG }), ACCENT);
        }
        // 「编辑」/「完成」始终最右
        draw_pill(p, edit_rect(w), if editing { "完成" } else { "编辑" }, hover == Some(BarAction::ToggleEdit), None, ACCENT);
        if editing {
            let n = self.selected.borrow().len();
            let active = hover == Some(BarAction::DeleteSelected) && n > 0;
            let (bg, color) = if n > 0 {
                (if active { BULK_HOVER } else { BULK_BG }, BULK_TEXT)
            } else {
                (BULK_OFF_BG, BULK_OFF_TEXT)
            };
            let label = if n > 0 { format!("删除所选（{n}）") } else { "删除所选".to_string() };
            draw_pill(p, bulk_rect(w), &label, false, Some(bg), color);
        }
        p.hline(0.0, BAR_H - 1.0, w, LINE);
    }

    fn draw_list(&self, p: &Painter, w: f32, h: f32, rows: &[Bookmark]) {
        let view = list_view(w, h);
        p.fill(view, WHITE);
        if rows.is_empty() {
            // 窄的时候提示会被截断，不出抽屉
            let text = p.ellipsis(EMPTY_TEXT, w - PAD * 2.0, 12.0);
            p.text(&text, PAD, BAR_H + 18.0, 12.0, false, NOTE);
            return;
        }
        let editing = self.editing.get();
        let offset = self.scroll.borrow().offset();
        let (hover_row, hover_action) = (self.hover_row.get(), self.hover_action.get());
        let selected = self.selected.borrow();
        // 只画看得见的行
        p.clip(view);
        let bottom = view.1 + view.3;
        let mut y = view.1 - offset;
        if editing {
            // 「全选」行是内容的第一行，跟着一起滚
            let hc = header_check_rect();
            let hc = (hc.0, y + hc.1, hc.2, hc.3);
            draw_checkbox(p, hc, rows.iter().all(|b| selected.contains(&b.url)));
            p.text("全选", hc.0 + CHECK + 10.0, y + 8.0, 12.0, false, ROW_SUB);
            if !selected.is_empty() {
                let label = format!("已选 {} / {}", selected.len(), rows.len());
                p.text_in(&label, (0.0, y + 8.0, w - PAD, 18.0), 11.0, false, NOTE, Canvas::RIGHT);
            }
            p.fill((PAD, y + HEADER_H - 1.0, w - PAD * 2.0, 1.0), HEADER_LINE);
            y += HEADER_H;
        }
        for (i, b) in rows.iter().enumerate() {
            if y + ROW_H >= view.1 && y <= bottom {
                let hov = hover_row == Some(i);
                self.draw_row(p, b, i, y, w, editing, hov, if hov { hover_action } else { None }, selected.contains(&b.url));
            }
            y += ROW_H;
            if y > bottom {
                break;
            }
        }
        p.reset_clip();
        if let Some(thumb) = Scroll::thumb(view, self.content_h(rows.len()), offset) {
            p.fill_round(thumb, 3.0, self.scroll.borrow().thumb_color());
        }
    }

    fn draw_row(
        &self,
        p: &Painter,
        b: &Bookmark,
        row: usize,
        y: f32,
        w: f32,
        editing: bool,
        hov: bool,
        hover_action: Option<RowAction>,
        checked: bool,
    ) {
        if hov {
            p.fill((0.0, y, w, ROW_H), if editing { ROW_HOVER_EDIT } else { ROW_HOVER });
        }
        let inset = (ROW_H - CHECK) / 2.0;
        if editing {
            draw_checkbox(p, (PAD, y + inset, CHECK, CHECK), checked);
        }
        // 网站图标：还没取到、或者这个站点没有图标时画地球
        let (cx, cy) = p.at(icon_x(editing) + ICON / 2.0, y + ROW_H / 2.0);
        let icon = crate::favicon::site_icon(&b.url);
        tabbar::draw_site_icon(p.canvas(), icon.as_deref().map(|icon| icon.image()), cx, cy, ICON * p.scale().0);
        let tx = text_x(editing);
        let tw = text_max_width(w, editing);
        let title = if b.title.is_empty() { &b.url } else { &b.title };
        p.text(&p.ellipsis(title, tw, 13.0), tx, y + 9.0, 13.0, false, TITLE);
        p.text(&p.ellipsis(&b.url, tw, 11.0), tx, y + 31.0, 11.0, false, URL);
        if editing {
            // 编辑模式下操作按钮常驻，避免悬停时才冒出来造成闪烁
            let top = y + (ROW_H - ACTION) / 2.0;
            for (i, action) in ROW_BUTTONS.iter().enumerate() {
                let r = action_rect(row, i, w);
                let active = hov && hover_action == Some(*action);
                if active {
                    p.fill_round((r.0, top, r.2, r.3), 4.0, HOVER_BG);
                }
                let (glyph, color) = row_glyph(*action);
                p.icon(glyph, r.0 + ACTION / 2.0, top + ACTION / 2.0, 13.0, if active { ACCENT } else { color });
            }
        }
        p.fill((PAD, y + ROW_H - 1.0, w - PAD * 2.0, 1.0), ROW_LINE);
    }
}

// ---- 鼠标 ----

impl BookmarksPanel {
    /// 按住鼠标（拖滚动条）。鼠标消息是浮层的窗口过程转来的，捕获的也是浮层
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

    fn on_move(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let view = list_view(w, h);
        let content_h = self.content_h(shell::bookmarks().len());
        let mut changed = false;
        // 拖滚动条：跟着鼠标走
        changed |= self.scroll.borrow_mut().mouse(Msg::Move, x, y, view, content_h);
        let bar = if y < BAR_H { bar_hit(x, y, w, self.editing.get()) } else { None };
        if bar != self.hover_bar.replace(bar) {
            changed = true;
        }
        let hit = if y >= view.1 { self.row_hit(x, y, w, shell::bookmarks().len()) } else { None };
        let (row, action) = hit.unzip();
        let row_changed = row != self.hover_row.replace(row);
        let action_changed = action != self.hover_action.replace(action);
        changed |= row_changed || action_changed;
        changed
    }

    /// 点在内容区的 (x, y)
    fn on_down(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let editing = self.editing.get();
        if y < BAR_H {
            match bar_hit(x, y, w, editing) {
                Some(BarAction::AddCurrent) => self.add_current(),
                Some(BarAction::DeleteSelected) => self.delete_selected(),
                Some(BarAction::ToggleEdit) => self.toggle_edit(),
                None => {}
            }
            return true;
        }
        let rows = shell::bookmarks();
        let view = list_view(w, h);
        if self.scroll.borrow_mut().mouse(Msg::Down, x, y, view, self.content_h(rows.len())) {
            self.capture();
            return true;
        }
        // 编辑模式：「全选」行（内容的第一行）点了整个选中、再点整个取消
        let in_content = y - BAR_H + self.scroll.borrow().offset();
        if editing && !rows.is_empty() && in_content >= 0.0 && in_content < HEADER_H {
            self.toggle_all(&rows);
            return true;
        }
        if let Some((row, action)) = self.row_hit(x, y, w, rows.len()) {
            if let Some(b) = rows.get(row) {
                self.row_action(&b.url, action);
            }
        }
        true
    }

    fn on_up(&self, msg: Msg, x: f32, y: f32, w: f32, h: f32) -> bool {
        let scrolled =
            self.scroll.borrow_mut().mouse(msg, x, y, list_view(w, h), self.content_h(shell::bookmarks().len()));
        self.release(msg);
        scrolled
    }

    /// 右键点在一行上：菜单里选「在新标签页打开」「在当前标签页打开」「编辑收藏…」
    fn context_menu(&self, x: f32, y: f32, w: f32) {
        let rows = shell::bookmarks();
        let Some(row) = self.row_hit(x, y, w, rows.len()).map(|(row, _)| row) else { return };
        let Some(b) = rows.get(row) else { return };        // 菜单的左上角贴着鼠标。编号从 1 起：0 是「用户没选」
        let items: [crate::win::MenuItem; 3] = [("在新标签页打开", 1), ("在当前标签页打开", 2), ("编辑收藏…", 3)];
        let at = crate::win::cursor_screen().unwrap_or_default();
        if let Some(choice) = crate::win::popup_menu(&items, at, crate::overlay::hwnd()) {
            self.context_pick(&b.url, choice);
        }
    }

    /// 右键菜单里的第 `choice` 项
    fn context_pick(&self, url: &str, choice: u32) {
        match choice {
            1 => self.row_action(url, RowAction::OpenNewTab),
            2 => {
                shell::open_url(url, false);
                if !shell::drawer_pinned() {
                    shell::hide_drawer();
                }
            }
            3 => {
                if let Some(idx) = shell::bookmarks().iter().position(|b| b.url == url) {
                    shell::rename_bookmark_dialog(idx);
                }
            }
            _ => {}
        }
        self.refresh();
    }
}

// ---- 动作 ----

impl BookmarksPanel {
    /// 每次打开抽屉回到浏览模式
    fn reset_editing(&self) {
        self.editing.set(false);
        self.selected.borrow_mut().clear();
    }

    /// 点在一行上
    fn row_action(&self, url: &str, action: RowAction) {
        let idx = shell::bookmarks().iter().position(|b| b.url == url);
        match action {
            // 浮动抽屉挡住页面：打开后收起；固定时保持展开
            RowAction::Open => {
                if let Some(idx) = idx {
                    shell::open_bookmark_by_pref(idx);
                    if !shell::drawer_pinned() {
                        shell::hide_drawer();
                    }
                }
            }
            RowAction::OpenNewTab => {
                shell::open_url(url, true);
                if !shell::drawer_pinned() {
                    shell::hide_drawer();
                }
            }
            RowAction::Check => {
                let mut selected = self.selected.borrow_mut();
                if !selected.remove(url) {
                    selected.insert(url.to_string());
                }
            }
            RowAction::Edit => {
                if let Some(idx) = idx {
                    shell::rename_bookmark_dialog(idx);
                }
            }
            RowAction::Up => shell::move_bookmark(url, true),
            RowAction::Down => shell::move_bookmark(url, false),
            RowAction::Delete => {
                shell::remove_bookmark(url);
                self.selected.borrow_mut().remove(url);
                self.hover_row.set(None);
            }
        }
        self.refresh();
    }

    fn add_current(&self) {
        shell::add_bookmark_current();
        self.refresh();
    }

    fn delete_selected(&self) {
        let urls: Vec<String> = self.selected.borrow().iter().cloned().collect();
        if urls.is_empty() {
            return;
        }
        shell::remove_bookmarks(&urls);
        self.selected.borrow_mut().clear();
        self.hover_row.set(None);
        self.refresh();
        shell::set_status("✓ 已删除所选收藏");
    }

    /// 「全选」行：没全选就全选，全选了就清空
    fn toggle_all(&self, rows: &[Bookmark]) {
        {
            let mut selected = self.selected.borrow_mut();
            if rows.iter().all(|b| selected.contains(&b.url)) {
                selected.clear();
            } else {
                *selected = rows.iter().map(|b| b.url.clone()).collect();
            }
        }
        crate::overlay::invalidate();
    }

    fn toggle_edit(&self) {
        let editing = !self.editing.get();
        self.editing.set(editing);
        // 退出编辑模式：勾选清掉
        if !editing {
            self.selected.borrow_mut().clear();
        }
        self.hover_bar.set(None);
        self.hover_row.set(None);
        self.hover_action.set(None);
        self.refresh();
    }
}

// ---- 接进抽屉 ----

impl Panel for BookmarksPanel {
    /// 每次打开抽屉回到浏览模式，列表回到顶部
    fn open(&self) {
        self.reset_editing();
        self.scroll.borrow_mut().to_top();
        self.hover_bar.set(None);
        self.hover_row.set(None);
        self.hover_action.set(None);
        crate::overlay::invalidate();
    }

    fn close(&self) {
        self.hover_bar.set(None);
        self.hover_row.set(None);
        self.hover_action.set(None);
    }

    fn resize(&self, body: Rect, s: Scale) {
        self.geom.set(Some((body, s)));
        self.clamp_scroll(shell::bookmarks().len());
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
            Msg::Right => {
                self.context_menu(x, y, w);
                true
            }
            Msg::Up | Msg::Cancel => self.on_up(msg, x, y, w, h),
            Msg::Leave => {
                let bar = self.hover_bar.replace(None).is_some();
                let row = self.hover_row.replace(None).is_some();
                self.hover_action.set(None);
                bar || row
            }
            Msg::Wheel(notches) => {
                self.scroll.borrow_mut().wheel(notches, list_view(w, h).3, self.content_h(shell::bookmarks().len()))
            }
        }
    }

    /// 手形光标：顶部一条上的按钮、列表里的每一行（编辑模式下复选框和行尾按钮也在行里）
    fn hand(&self, x: f32, y: f32, body: Rect) -> bool {
        let (x, y, w, _) = (x - body.0, y - body.1, body.2, body.3);
        if y < BAR_H {
            return bar_hit(x, y, w, self.editing.get()).is_some();
        }
        self.row_hit(x, y, w, shell::bookmarks().len()).is_some()
    }
}

// ---- 给自检程序用的入口（examples/bookmarks_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 多窗口测试用：直接取指定主窗口的面板，不改变当前上下文
    pub fn for_window(id: isize) -> &'static BookmarksPanel {
        panel_for(id)
    }

    pub fn editing() -> bool {
        panel().editing.get()
    }

    /// 「编辑」/「完成」
    pub fn toggle_edit() {
        panel().toggle_edit();
    }

    /// 勾选的收藏（网址，排好序）
    pub fn selected() -> Vec<String> {
        let mut urls: Vec<String> = panel().selected.borrow().iter().cloned().collect();
        urls.sort();
        urls
    }

    /// 直接设勾选
    pub fn select(urls: &[&str]) {
        *panel().selected.borrow_mut() = urls.iter().map(|u| u.to_string()).collect();
        crate::overlay::invalidate();
    }

    /// 列表卷上去的距离（逻辑像素）
    pub fn scroll_offset() -> f32 {
        panel().scroll.borrow().offset()
    }

    /// 悬停的行
    pub fn hover_row() -> Option<usize> {
        panel().hover_row.get()
    }

    /// 顶部一条上的按钮（浮层坐标）。编辑模式下没有「添加当前页」，浏览模式下没有「删除所选」：那种时候是 None
    pub fn bar_button(which: BarAction) -> Option<Rect> {
        let (body, _) = panel().geom.get()?;
        let editing = panel().editing.get();
        let r = match (which, editing) {
            (BarAction::AddCurrent, false) => add_rect(),
            (BarAction::DeleteSelected, true) => bulk_rect(body.2),
            (BarAction::ToggleEdit, _) => edit_rect(body.2),
            _ => return None,
        };
        Some((body.0 + r.0, body.1 + r.1, r.2, r.3))
    }

    /// 第 row 行（浮层坐标）。卷出可视区的行照样给得出位置
    pub fn row_rect(row: usize) -> Option<Rect> {
        let (body, _) = panel().geom.get()?;
        let top = if panel().editing.get() { HEADER_H } else { 0.0 };
        let y = BAR_H + top + row as f32 * ROW_H - panel().scroll.borrow().offset();
        Some((body.0, body.1 + y, body.2, ROW_H))
    }

    /// 编辑模式下行尾的操作按钮（浮层坐标）：0 编辑 / 1 上移 / 2 下移 / 3 删除
    pub fn row_button(row: usize, which: usize) -> Option<Rect> {
        let (body, _) = panel().geom.get()?;
        let r = action_rect(row, which, body.2);
        let top = if panel().editing.get() { HEADER_H } else { 0.0 };
        let y = BAR_H + top + r.1 - panel().scroll.borrow().offset();
        Some((body.0 + r.0, body.1 + y, r.2, r.3))
    }

    /// 编辑模式下第 row 行的复选框（浮层坐标）
    pub fn check_box(row: usize) -> Option<Rect> {
        let row = row_rect(row)?;
        Some((row.0 + PAD, row.1 + (ROW_H - CHECK) / 2.0, CHECK, CHECK))
    }

    /// 编辑模式下「全选」行上的复选框（浮层坐标）
    pub fn header_check() -> Option<Rect> {
        let row = row_rect(0)?;
        let y = row.1 - (if panel().editing.get() { HEADER_H } else { 0.0 });
        Some((row.0 + PAD, y + (HEADER_H - CHECK) / 2.0, CHECK, CHECK))
    }

    /// 在 (x, y)（浮层坐标）点右键会作用到哪一条收藏。只算位置，不真弹菜单
    pub fn context_url(x: f32, y: f32) -> Option<String> {
        let (body, _) = panel().geom.get()?;
        let (row, _) = panel().row_hit(x - body.0, y - body.1, body.2, shell::bookmarks().len())?;
        shell::bookmarks().get(row).map(|b| b.url.clone())
    }

    /// 相当于在右键菜单里选了第 choice 项：1 新标签页打开 / 2 当前标签页打开 / 3 编辑收藏
    pub fn context_pick(url: &str, choice: u32) {
        panel().context_pick(url, choice);
    }

    pub fn add_current() {
        panel().add_current();
    }

    pub fn delete_selected() {
        panel().delete_selected();
    }

    /// 「全选」行
    pub fn toggle_all() {
        panel().toggle_all(&shell::bookmarks());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
    }

    #[test]
    fn browse_row_hits_open() {
        let p = panel();
        p.editing.set(false);
        // y 是相对内容区的：列表在顶部一条（44）下面
        let (x, y) = (200.0, BAR_H + ROW_H / 2.0);
        assert_eq!(p.row_hit(x, y, 440.0, 1), Some((0, RowAction::Open)));
        // 只有一条时第二行是空白
        assert_eq!(p.row_hit(x, y + ROW_H, 440.0, 1), None);
        // 顶部一条不算列表
        assert_eq!(p.row_hit(x, BAR_H - 1.0, 440.0, 1), None);
    }

    #[test]
    fn row_places_icon_before_text() {
        // 浏览：图标贴左内边距，文字在图标右侧
        assert_eq!((icon_x(false), text_x(false)), (16.0, 42.0));
        // 编辑：前面多一个复选框，图标和文字一起右移
        assert_eq!((icon_x(true), text_x(true)), (42.0, 68.0));
        assert_eq!(action_area_w(), 106.0);
        // 文字宽度按右移后的位置算，编辑模式下不会伸到操作按钮下面
        for w in [320.0, 440.0] {
            let right_edge = text_x(true) + text_max_width(w, true);
            assert!(right_edge <= w - PAD - action_area_w() + 0.001, "文字伸到操作按钮下面 {w}");
            assert!(text_max_width(w, false) >= 40.0 && text_max_width(w, true) >= 40.0);
        }
    }

    #[test]
    fn toolbar_never_overlaps_at_min_width() {
        // 浏览模式：添加 + 编辑
        for w in [320.0, 360.0, 440.0, 900.0] {
            assert!(!overlaps(add_rect(), edit_rect(w)), "浏览模式 {w} 添加/编辑重叠");
        }
        // 编辑模式：删除所选 + 完成（添加按钮已隐藏）
        for w in [320.0, 360.0, 440.0, 900.0] {
            assert!(!overlaps(bulk_rect(w), edit_rect(w)), "编辑模式 {w} 删除/完成重叠");
        }
        // 浏览模式点「添加」位置不会落到别的按钮上
        let p = (add_rect().0 + 10.0, add_rect().1 + 10.0);
        assert_eq!(bar_hit(p.0, p.1, 320.0, false), Some(BarAction::AddCurrent));
        // 编辑模式同一位置不再响应「添加」
        assert_eq!(bar_hit(p.0, p.1, 320.0, true), None);
        assert_eq!(bar_hit(p.0, p.1 + BTN_H, 320.0, false), None, "顶部一条以下不算");
    }

    #[test]
    fn edit_mode_action_buttons_hit_their_actions() {
        let p = panel();
        p.editing.set(true);
        p.scroll.borrow_mut().to_top();
        let w = 440.0;
        // 第一行的删除按钮（第 4 个操作），点击位置要加上全选行的偏移
        let r = action_rect(0, 3, w);
        let at = (r.0 + r.2 / 2.0, BAR_H + HEADER_H + r.1 + r.3 / 2.0);
        assert_eq!(p.row_hit(at.0, at.1, w, 1), Some((0, RowAction::Delete)));
        // 第一个操作是重命名
        let r = action_rect(0, 0, w);
        assert_eq!(p.row_hit(r.0 + r.2 / 2.0, BAR_H + HEADER_H + r.1 + r.3 / 2.0, w, 1), Some((0, RowAction::Edit)));
        // 复选框
        let r = check_rect(0);
        assert_eq!(p.row_hit(r.0 + r.2 / 2.0, BAR_H + HEADER_H + r.1 + r.3 / 2.0, w, 1), Some((0, RowAction::Check)));
        // 行内空白也是勾选
        assert_eq!(p.row_hit(300.0, BAR_H + HEADER_H + 5.0, w, 1), Some((0, RowAction::Check)));
    }

    #[test]
    fn edit_mode_top_row_is_header_not_bookmark() {
        let p = panel();
        p.editing.set(true);
        p.scroll.borrow_mut().to_top();
        assert_eq!(p.row_hit(20.0, BAR_H + 8.0, 440.0, 1), None);
        // 编辑模式下第一行从全选行下方开始
        assert_eq!(p.row_hit(20.0, BAR_H + HEADER_H + ROW_H / 2.0, 440.0, 1), Some((0, RowAction::Check)));
        // 卷上去之后「全选」行看不见了：同一个位置换成第一行的开头
        p.scroll.borrow_mut().jump(HEADER_H, 100.0, HEADER_H + ROW_H * 3.0 + LIST_TAIL);
        assert_eq!(p.row_hit(20.0, BAR_H + 8.0, 440.0, 1), Some((0, RowAction::Check)));
        // 没有收藏时哪里都是空白
        assert_eq!(p.row_hit(20.0, BAR_H + 8.0, 440.0, 0), None);
    }

    #[test]
    fn content_height_and_scrolling() {
        let p = panel();
        p.editing.set(false);
        assert_eq!(p.content_h(0), LIST_TAIL);
        assert_eq!(p.content_h(3), 3.0 * ROW_H + LIST_TAIL);
        p.editing.set(true);
        assert_eq!(p.content_h(3), 3.0 * ROW_H + HEADER_H + LIST_TAIL);
        // 内容放得下：滚轮不动；放不下才卷，一格 60
        assert!(!p.scroll.borrow_mut().wheel(-1.0, 600.0, p.content_h(3)));
        assert!(p.scroll.borrow_mut().wheel(-1.0, 100.0, p.content_h(3)));
        assert_eq!(p.scroll.borrow().offset(), 60.0);
    }

    /// 离屏预览收藏抽屉（核对排版，不上屏）：浏览 / 编辑两种模式，各用默认宽度和最窄宽度。
    /// 网站图标用纯色方块代替（不联网、不读盘）：取到的画图标，没有的画地球
    ///   cargo test -p shell-windows -- --ignored render_bookmarks_preview --nocapture
    #[test]
    #[ignore]
    fn render_bookmarks_preview() {
        use crate::drawer;
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        crate::gfx::startup();
        crate::favicon::testing::preview_icons(&[
            ("https://kaisery.github.io", [0xDE, 0x4A, 0x1F]),
            ("https://github.com", [0x24, 0x29, 0x2E]),
        ]);
        let p = BookmarksPanel::new();
        let rows = vec![
            Bookmark { title: "Rust 程序设计语言（中文版）".into(), url: "https://kaisery.github.io/trpl-zh-cn/".into() },
            Bookmark { title: "GitHub · Where software is built".into(), url: "https://github.com/".into() },
            Bookmark {
                title: "一个标题特别特别特别长以至于必须截断的网页".into(),
                url: "https://example.com/a/very/long/path/that/should/be/truncated/with/ellipsis".into(),
            },
        ];
        *p.selected.borrow_mut() = [rows[0].url.clone(), rows[2].url.clone()].into_iter().collect();

        let (w, h) = (1248, 400);
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, h).expect("离屏画布");
        unsafe {
            ReleaseDC(None, screen);
        }
        c.clear(gfx::rgb(0xE8, 0xEA, 0xED));
        // 上面：收藏栏。先画一条模拟的地址栏那一行，下面是展开的栏，再下面是滑出到一半、只露出下半截的样子
        c.fill_at(0, 8, w, 40, WHITE);
        c.fill_round(120, 14, w - 316, 28, 14, crate::toolbar::FIELD_BG);
        let long: Vec<Bookmark> = (0..8)
            .map(|i| Bookmark { title: format!("收藏 {i}：一个很长很长的标题，用来把收藏栏挤满"), url: String::new() })
            .collect();
        let full = (w as f32, 28.0);
        crate::bookmark_bar::testing::set_hover(Some(crate::bookmark_bar::Hit::Bookmark(1)));
        crate::bookmark_bar::render_with(&c, Scale(1.0), (0.0, 48.0, full.0, full.1), (0.0, 48.0, full.0, full.1), full.0, &long);
        crate::bookmark_bar::render_with(&c, Scale(1.0), (0.0, 76.0, full.0, full.1), (0.0, 90.0, full.0, 14.0), full.0, &long);
        crate::bookmark_bar::testing::set_hover(None);

        // 一个抽屉：标题栏 + 面板，悬停都在第 2 行（编辑模式悬停在行尾的删除上）
        fn show(p: &BookmarksPanel, c: &Canvas, x: f32, top: f32, width: f32, height: f32, editing: bool, rows: &[Bookmark]) {
            p.editing.set(editing);
            p.hover_row.set(Some(1));
            p.hover_action.set(if editing { Some(RowAction::Delete) } else { None });
            p.hover_bar.set(Some(if editing { BarAction::DeleteSelected } else { BarAction::AddCurrent }));
            c.fill_at(x as i32, top as i32, width as i32, height as i32, WHITE);
            drawer::render_header(c, Scale(1.0), x, top, width, drawer::Drawer::Bookmarks.title(), false, None, false);
            p.draw_with(c, Scale(1.0), (x, top + drawer::HEADER_H, width, height - drawer::HEADER_H), rows);
        }
        // 下面一排：浏览 / 编辑（默认宽度）、编辑（最窄）。最窄宽度专门核查「删除所选」和「完成」不重叠
        show(&p, &c, 8.0, 116.0, 440.0, 276.0, false, &rows);
        show(&p, &c, 464.0, 116.0, 440.0, 276.0, true, &rows);
        show(&p, &c, 920.0, 116.0, 320.0, 276.0, true, &rows);

        let path = std::env::temp_dir().join("lite-bookmarks-preview.png");
        let saved = c.save_png(&path.to_string_lossy());
        eprintln!("预览图: {}", path.display());
        assert!(saved);
    }
}