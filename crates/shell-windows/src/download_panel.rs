//! 下载抽屉的内容区（照 Chrome 下载页的样式：日期分组、卡片行、图标按钮）。
//! 抽屉本身（标题栏：标题 / 图钉 / 关闭 / 全部清除）在 drawer.rs，这里只管标题栏下方的内容。
//! 每行：文件类型图标 / 文件名（已完成时点名字打开）/ 状态或进度 / 右侧按钮——
//! 已完成：复制链接、在资源管理器中显示、移除；下载中：取消；中断可续传：继续、移除。
//! 记录来自 downloads.rs，每次画、每次命中测试都现取一份快照。

use crate::downloads::{self, Row};
use crate::drawer::{contains, Msg, Panel, Rect};
use crate::gfx::{self, Canvas, Painter};
use crate::scroll::Scroll;
use crate::win::Scale;
use lite_core::download::State;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};

/// 日期分组标签的左右边距（与卡片左缘对齐）
const PAD: f32 = 16.0;
/// 内容区顶部留白
const TOP_PAD: f32 = 8.0;
/// 诊断行（设了 LITE_DL_DEBUG 才有）占的高度
const DEBUG_LINE_H: f32 = 20.0;
const GROUP_H: f32 = 44.0;
const CARD_H: f32 = 76.0;
const CARD_GAP: f32 = 8.0;
const CARD_INSET: f32 = 16.0;
const ICON: f32 = 36.0;
const ICON_GAP: f32 = 16.0;
/// 卡片右侧图标按钮的边长、按钮之间的距离
const BTN: f32 = 24.0;
const BTN_GAP: f32 = 14.0;
/// 卡片右侧文字按钮（「取消」「继续」）
const TEXT_BTN_W: f32 = 64.0;
const TEXT_BTN_H: f32 = 26.0;

/// Chrome 风格的配色
const CARD_BG: gfx::Color = gfx::rgb(0xF1, 0xF3, 0xF5);
const CARD_HOVER: gfx::Color = gfx::rgb(0xE8, 0xF0, 0xFE);
const CARD_BORDER: gfx::Color = gfx::rgb(0xE4, 0xE7, 0xED);
const TEXT_MAIN: gfx::Color = gfx::rgb(0x20, 0x21, 0x24);
const TEXT_SUB: gfx::Color = gfx::rgb(0x5F, 0x64, 0x68);
const BLUE: gfx::Color = gfx::rgb(0x1A, 0x73, 0xE8);
const BLUE_BG: gfx::Color = gfx::rgb(0xE8, 0xF0, 0xFE);
const BLUE_BG_HOVER: gfx::Color = gfx::rgb(0xD2, 0xE3, 0xFC);
/// 已完成的文件名，鼠标指着它时再深一点
const NAME_HOVER: gfx::Color = gfx::rgb(0x10, 0x51, 0xB8);
const TRACK: gfx::Color = gfx::rgb(0xD0, 0xD7, 0xDE);
const WHITE: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);
const DEBUG_TEXT: gfx::Color = gfx::rgb(0x99, 0x40, 0x40);

/// 图标字体的字形
mod glyph {
    /// 取消（叉）
    pub const X: u32 = 0xE711;
    /// 文件夹
    pub const FOLDER: u32 = 0xE8B7;
    /// 链接
    pub const LINK: u32 = 0xE71B;
}

/// 内容区里的点击目标（标题栏的图钉 / 关闭 / 全部清除由 drawer.rs 管）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Open(u64),
    Link(u64),
    Folder(u64),
    Remove(u64),
    Resume(u64),
    Cancel(u64),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Glyph {
    Link,
    Folder,
    X,
    Text(&'static str),
}

#[derive(Clone)]
enum EntryKind {
    Group(String),
    Card(Row),
}

/// 内容里的一格：一个日期分组标签，或者一张卡片。`y` 相对内容区的顶边，没算滚动
#[derive(Clone)]
struct Entry {
    y: f32,
    h: f32,
    kind: EntryKind,
}

// ---- 布局（纯函数，可测）----

/// 下载开始那天的本地日期 (年, 月, 日)
fn local_date(t: SystemTime) -> (i32, i32, i32) {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // FILETIME：1601 年起，100 纳秒一格
    let ticks = (secs as i64 + 11_644_473_600) * 10_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&file, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    (local.wYear as i32, local.wMonth as i32, local.wDay as i32)
}

fn date_label(d: (i32, i32, i32)) -> String {
    format!("{}年{}月{}日", d.0, d.1, d.2)
}

/// 内容区顶部留白：有诊断行（设了 LITE_DL_DEBUG）时它占掉最上面一行
fn top_inset() -> f32 {
    if downloads::debug_line().is_some() {
        TOP_PAD + DEBUG_LINE_H
    } else {
        TOP_PAD
    }
}

fn build_cells(rows: &[Row]) -> Vec<Entry> {
    let mut cells = Vec::new();
    let mut y = top_inset();
    let mut last: Option<(i32, i32, i32)> = None;
    for row in rows {
        let d = local_date(row.started);
        if last != Some(d) {
            cells.push(Entry { y, h: GROUP_H, kind: EntryKind::Group(date_label(d)) });
            y += GROUP_H;
            last = Some(d);
        }
        cells.push(Entry { y, h: CARD_H, kind: EntryKind::Card(row.clone()) });
        y += CARD_H + CARD_GAP;
    }
    cells
}

/// 内容有多高：最后一格的底边加一段留白；没有记录时给「暂无下载记录」留地方
fn content_height(cells: &[Entry]) -> f32 {
    cells.last().map(|c| c.y + c.h + PAD).unwrap_or(top_inset() + 72.0)
}

/// 一张卡片的矩形（相对内容区顶边，没算滚动）
fn card_rect(cell: &Entry, width: f32) -> Rect {
    (CARD_INSET, cell.y, width - CARD_INSET * 2.0, CARD_H)
}

/// 卡片右侧的按钮，从右往左：(点的什么, 矩形, 画成什么样)。矩形和 `card` 同一个坐标系
fn card_hits(row: &Row, card: Rect) -> Vec<(Hit, Rect, Glyph)> {
    let mut out = Vec::new();
    let right = card.0 + card.2 - CARD_INSET;
    // 文字按钮 64×26、图标按钮 24×24，都在卡片里上下居中
    let text_at = |x: f32| (x, card.1 + (CARD_H - TEXT_BTN_H) / 2.0, TEXT_BTN_W, TEXT_BTN_H);
    let icon_at = |x: f32| (x, card.1 + (CARD_H - BTN) / 2.0 + 1.0, BTN, BTN);
    match row.state {
        State::Done => {
            out.push((Hit::Remove(row.id), icon_at(right - BTN), Glyph::X));
            out.push((Hit::Folder(row.id), icon_at(right - BTN * 2.0 - BTN_GAP), Glyph::Folder));
            out.push((Hit::Link(row.id), icon_at(right - BTN * 3.0 - BTN_GAP * 2.0), Glyph::Link));
        }
        State::Active => {
            out.push((Hit::Cancel(row.id), text_at(right - TEXT_BTN_W), Glyph::Text("取消")));
        }
        State::Halted { resumable: true, .. } => {
            out.push((Hit::Remove(row.id), icon_at(right - BTN), Glyph::X));
            out.push((Hit::Resume(row.id), text_at(right - BTN - BTN_GAP - TEXT_BTN_W), Glyph::Text("继续")));
        }
        _ => {
            out.push((Hit::Remove(row.id), icon_at(right - BTN), Glyph::X));
        }
    }
    out
}

/// 卡片里文件名的可点击区域（已完成的文件，点名字打开）：图标右边到最左边那个按钮之前
fn name_rect(row: &Row, card: Rect) -> Rect {
    let left = card.0 + card.2;
    let right = card_hits(row, card).iter().fold(left, |r, (_, rect, _)| r.min(rect.0));
    let x = card.0 + CARD_INSET + ICON + ICON_GAP;
    (x, card.1 + 18.0, (right - BTN_GAP - x).max(20.0), 22.0)
}

/// (x, y)（相对内容区顶边，已经算上滚动）落在哪个按钮上
fn hit_at(x: f32, y: f32, cells: &[Entry], width: f32) -> Option<Hit> {
    for cell in cells {
        let EntryKind::Card(row) = &cell.kind else { continue };
        let card = card_rect(cell, width);
        if !contains(card, x, y) {
            continue;
        }
        for (hit, rect, _) in card_hits(row, card) {
            if contains(rect, x, y) {
                return Some(hit);
            }
        }
        if row.state == State::Done && contains(name_rect(row, card), x, y) {
            return Some(Hit::Open(row.id));
        }
        return None;
    }
    None
}

/// (x, y) 落在哪张卡片上（卡片里不是按钮的地方也算）
fn card_id_at(x: f32, y: f32, cells: &[Entry], width: f32) -> Option<u64> {
    for cell in cells {
        let EntryKind::Card(row) = &cell.kind else { continue };
        let card = card_rect(cell, width);
        if contains(card, x, y) {
            return Some(row.id);
        }
    }
    None
}

/// 扩展名（大写、最多 4 个字符）与图标底色
fn ext_of(filename: &str) -> (String, gfx::Color) {
    let ext = filename.rsplit_once('.').map(|(_, e)| e).unwrap_or("").to_uppercase();
    let color = match ext.as_str() {
        "PDF" => gfx::rgb(0xEA, 0x43, 0x35),
        "ZIP" | "RAR" | "7Z" | "GZ" => gfx::rgb(0x80, 0x86, 0x8B),
        "DMG" | "PKG" => gfx::rgb(0xA1, 0x42, 0xF4),
        "PNG" | "JPG" | "JPEG" | "GIF" | "WEBP" => gfx::rgb(0x34, 0xA8, 0x53),
        "DOC" | "DOCX" | "TXT" => gfx::rgb(0x1A, 0x73, 0xE8),
        "MP4" | "MOV" | "MKV" => gfx::rgb(0xFB, 0xBC, 0x05),
        "EXE" | "MSI" => gfx::rgb(0x34, 0xA8, 0x53),
        _ => TEXT_SUB,
    };
    (ext.chars().take(4).collect(), color)
}

pub struct DownloadPanel {
    /// 悬停的卡片、悬停的按钮
    hover_card: Cell<Option<u64>>,
    hover_hit: Cell<Option<Hit>>,
    /// 面板自己按住了鼠标（拖滚动条）
    captured: Cell<bool>,
    scroll: RefCell<Scroll>,
    /// 内容区的矩形（浮层坐标）和缩放
    geom: Cell<Option<(Rect, Scale)>>,
}

thread_local! {
    static PANELS: RefCell<HashMap<isize, &'static DownloadPanel>> = RefCell::new(HashMap::new());
}

/// 下载面板（每个主窗口一个，实例随进程存在）
pub fn panel() -> &'static DownloadPanel {
    panel_for(crate::window::context_id())
}

fn panel_for(id: isize) -> &'static DownloadPanel {
    PANELS.with(|panels| {
        let mut panels = panels.borrow_mut();
        *panels.entry(id).or_insert_with(|| Box::leak(Box::new(DownloadPanel::new())))
    })
}

/// 记录变了：开着的抽屉重画，滚动收回来
pub fn refresh() {
    panel().clamp_scroll();
    crate::overlay::invalidate();
}

impl DownloadPanel {
    fn new() -> Self {
        DownloadPanel {
            hover_card: Cell::new(None),
            hover_hit: Cell::new(None),
            captured: Cell::new(false),
            scroll: RefCell::new(Scroll::default()),
            geom: Cell::new(None),
        }
    }

    /// 列表可视区（相对内容区顶边）和内容高度
    fn list_metrics(&self, cells: &[Entry]) -> (Rect, f32) {
        let (w, h) = self.geom.get().map_or((0.0, 0.0), |(body, _)| (body.2, body.3));
        ((0.0, 0.0, w, h), content_height(cells))
    }

    fn clamp_scroll(&self) {
        let cells = build_cells(&downloads::snapshot());
        let (view, content_h) = self.list_metrics(&cells);
        self.scroll.borrow_mut().clamp(view.3, content_h);
    }

    fn clear_hover(&self) -> bool {
        self.hover_hit.set(None);
        self.hover_card.replace(None).is_some()
    }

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

    fn draw(&self, c: &Canvas, s: Scale, body: Rect) {
        let p = Painter::new(c, s, (body.0, body.1));
        self.draw_with(&p, body.2, body.3, &downloads::snapshot());
    }

    /// 画面板。`rows` 是此刻的记录（离屏预览时由调用方给）
    fn draw_with(&self, p: &Painter, w: f32, h: f32, rows: &[Row]) {
        p.fill((0.0, 0.0, w, h), WHITE);
        // 诊断行（设了 LITE_DL_DEBUG 才显示最近一次下载回调有没有对上记录）
        if let Some(line) = downloads::debug_line() {
            p.text(&p.ellipsis(&line, w - PAD * 2.0, 10.0), PAD, 6.0, 10.0, false, DEBUG_TEXT);
        }
        if rows.is_empty() {
            // 居中；文字行的顶边在留白下面 40 处
            p.text_in("暂无下载记录", (0.0, top_inset() + 34.0, w, 24.0), 13.0, false, TEXT_SUB, Canvas::CENTER);
            return;
        }
        let cells = build_cells(rows);
        let offset = self.scroll.borrow().offset();
        let (hover_card, hit) = (self.hover_card.get(), self.hover_hit.get());
        // 只画看得见的
        p.clip((0.0, 0.0, w, h));
        for cell in &cells {
            let y = cell.y - offset;
            if y + cell.h < 0.0 || y > h {
                continue;
            }
            match &cell.kind {
                EntryKind::Group(label) => {
                    p.text(label, PAD, y + 14.0, 13.0, false, TEXT_SUB);
                }
                EntryKind::Card(row) => {
                    let card = card_rect(cell, w);
                    draw_card(p, row, (card.0, y, card.2, card.3), hover_card == Some(row.id), hit);
                }
            }
        }
        p.reset_clip();
        let (_, content_h) = self.list_metrics(&cells);
        if let Some(thumb) = Scroll::thumb((0.0, 0.0, w, h), content_h, offset) {
            p.fill_round(thumb, 3.0, self.scroll.borrow().thumb_color());
        }
    }
}

/// 一张卡片：底色、文件类型图标、文件名、状态、进度条、右侧按钮
fn draw_card(p: &Painter, row: &Row, card: Rect, hover: bool, hit: Option<Hit>) {
    p.fill_round(card, 8.0, if hover { CARD_HOVER } else { CARD_BG });
    p.stroke_round(card, 8.0, CARD_BORDER);

    // 文件类型图标：底色按扩展名，上面写扩展名
    let (ext, color) = ext_of(&row.filename);
    let icon = (card.0 + CARD_INSET, card.1 + (CARD_H - ICON) / 2.0, ICON, ICON);
    p.fill_round(icon, 6.0, color);
    if !ext.is_empty() {
        p.text_in(&ext, icon, 9.0, true, WHITE, Canvas::CENTER);
    }

    // 文件名 + 状态。已完成的文件名是蓝的（点得开），指着它再深一点
    let text_x = icon.0 + ICON + ICON_GAP;
    let name = name_rect(row, card);
    let name_color = match (row.state, hit == Some(Hit::Open(row.id))) {
        (State::Done, true) => NAME_HOVER,
        (State::Done, false) => BLUE,
        _ => TEXT_MAIN,
    };
    p.text(&p.ellipsis(&row.filename, name.2, 13.0), text_x, card.1 + 18.0, 13.0, false, name_color);
    p.text(&p.ellipsis(&row.line2, name.2, 12.0), text_x, card.1 + 40.0, 12.0, false, TEXT_SUB);

    // 进度条（下载中 / 可续传）
    if let Some(f) = row.fraction {
        let bar = (text_x, card.1 + CARD_H - 16.0, (card.0 + card.2 - CARD_INSET - text_x).max(40.0), 3.0);
        p.fill_round(bar, 1.5, TRACK);
        if f > 0.0 {
            p.fill_round((bar.0, bar.1, ((bar.2 * f as f32).max(3.0)), bar.3), 1.5, BLUE);
        }
    }

    // 右侧按钮：文字按钮是浅蓝药丸，图标按钮悬停时蓝底白图标
    for (h, r, glyph) in card_hits(row, card) {
        let active = hit == Some(h);
        match glyph {
            Glyph::Text(label) => {
                p.fill_round(r, 4.0, if active { BLUE_BG_HOVER } else { BLUE_BG });
                p.text_in(label, r, 12.0, false, BLUE, Canvas::CENTER);
            }
            Glyph::X | Glyph::Folder | Glyph::Link => {
                if active {
                    p.fill_round((r.0 - 3.0, r.1 - 3.0, BTN + 6.0, BTN + 6.0), 4.0, BLUE);
                }
                let g = match glyph {
                    Glyph::X => glyph::X,
                    Glyph::Folder => glyph::FOLDER,
                    _ => glyph::LINK,
                };
                p.icon(g, r.0 + BTN / 2.0, r.1 + BTN / 2.0, 14.0, if active { WHITE } else { TEXT_SUB });
            }
        }
    }
}

// ---- 鼠标 ----

impl DownloadPanel {
    fn on_move(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let cells = build_cells(&downloads::snapshot());
        let (_, content_h) = self.list_metrics(&cells);
        // 拖滚动条：跟着鼠标走
        let mut changed = self.scroll.borrow_mut().mouse(Msg::Move, x, y, (0.0, 0.0, w, h), content_h);
        let shown = y + self.scroll.borrow().offset();
        let card = card_id_at(x, shown, &cells, w);
        let hit = hit_at(x, shown, &cells, w);
        let card_changed = card != self.hover_card.replace(card);
        let hit_changed = hit != self.hover_hit.replace(hit);
        changed |= card_changed || hit_changed;
        changed
    }

    /// 点在内容区的 (x, y)
    fn on_down(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let rows = downloads::snapshot();
        let cells = build_cells(&rows);
        let (_, content_h) = self.list_metrics(&cells);
        if self.scroll.borrow_mut().mouse(Msg::Down, x, y, (0.0, 0.0, w, h), content_h) {
            self.capture();
            return true;
        }
        let shown = y + self.scroll.borrow().offset();
        let Some(hit) = hit_at(x, shown, &cells, w) else { return false };
        let id = match hit {
            Hit::Open(id) | Hit::Link(id) | Hit::Folder(id) | Hit::Remove(id) | Hit::Resume(id) | Hit::Cancel(id) => id,
        };
        match hit {
            Hit::Open(_) => downloads::open_item(id),
            Hit::Link(_) => downloads::copy_link(id),
            Hit::Folder(_) => downloads::show_in_folder(id),
            // 还没选保存位置的、还能续传的：「移除」是把它停掉
            Hit::Remove(_) => {
                let live = rows
                    .iter()
                    .find(|r| r.id == id)
                    .is_some_and(|r| matches!(r.state, State::Pending | State::Halted { resumable: true, .. }));
                if live {
                    downloads::cancel_item(id);
                } else {
                    downloads::remove_item(id);
                }
            }
            Hit::Resume(_) => downloads::resume_item(id),
            Hit::Cancel(_) => downloads::cancel_item(id),
        }
        self.clear_hover();
        crate::overlay::invalidate();
        true
    }

    fn on_up(&self, msg: Msg, x: f32, y: f32, w: f32, h: f32) -> bool {
        let cells = build_cells(&downloads::snapshot());
        let (_, content_h) = self.list_metrics(&cells);
        let scrolled = self.scroll.borrow_mut().mouse(msg, x, y, (0.0, 0.0, w, h), content_h);
        self.release(msg);
        scrolled
    }
}

// ---- 接进抽屉 ----

impl Panel for DownloadPanel {
    fn open(&self) {
        self.clamp_scroll();
    }

    fn close(&self) {
        self.clear_hover();
    }

    fn resize(&self, body: Rect, s: Scale) {
        self.geom.set(Some((body, s)));
        self.clamp_scroll();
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
            // 下载面板没有右键菜单
            Msg::Right => false,
            Msg::Leave => self.clear_hover(),
            Msg::Wheel(notches) => {
                let cells = build_cells(&downloads::snapshot());
                let (_, content_h) = self.list_metrics(&cells);
                self.scroll.borrow_mut().wheel(notches, h, content_h)
            }
        }
    }

    /// 手形光标：卡片上到处都是点得着的东西
    fn hand(&self, x: f32, y: f32, body: Rect) -> bool {
        let (x, y, w) = (x - body.0, y - body.1, body.2);
        let cells = build_cells(&downloads::snapshot());
        let shown = y + self.scroll.borrow().offset();
        card_id_at(x, shown, &cells, w).is_some()
    }

    /// 标题栏上点了「全部清除」：去掉所有已结束的记录，进行中的留着
    fn clear_all(&self) {
        downloads::clear_finished();
    }
}

// ---- 给自检程序用的入口（examples/download_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 多窗口测试用：直接取指定主窗口的面板，不改变当前上下文
    pub fn for_window(id: isize) -> &'static DownloadPanel {
        panel_for(id)
    }

    /// 此刻的记录：(文件名, 第二行文字, 状态, 进度)
    pub fn rows() -> Vec<(String, String, State, Option<f64>)> {
        downloads::snapshot()
            .into_iter()
            .map(|r| (r.filename, r.line2, r.state, r.fraction))
            .collect()
    }

    /// 内容区里排好的格子和此刻的滚动，连同面板的几何
    fn placed() -> Option<(Vec<Entry>, f32, Rect)> {
        let (body, _) = panel().geom.get()?;
        Some((build_cells(&downloads::snapshot()), panel().scroll.borrow().offset(), body))
    }

    /// 第 id 张卡片（浮层坐标）
    pub fn card(id: u64) -> Option<Rect> {
        let (cells, offset, body) = placed()?;
        let cell = cells.iter().find(|c| matches!(&c.kind, EntryKind::Card(r) if r.id == id))?;
        let r = card_rect(cell, body.2);
        Some((body.0 + r.0, body.1 + r.1 - offset, r.2, r.3))
    }

    /// 卡片上的一个按钮（浮层坐标）。`what` 里带着同一张卡片的编号：
    /// `Hit::Open(id)` 是文件名，`Hit::Cancel(id)`「取消」……
    pub fn button(id: u64, what: Hit) -> Option<Rect> {
        let card = card(id)?;
        let (_, _, body) = placed()?;
        let rows = downloads::snapshot();
        let row = rows.iter().find(|r| r.id == id)?;
        // 按钮的矩形是相对内容区顶边算的（横坐标本来就带着卡片的内边距），再加上卡片的位置
        let local = card_rect(&Entry { y: 0.0, h: CARD_H, kind: EntryKind::Card(row.clone()) }, body.2);
        let r = if what == Hit::Open(id) {
            name_rect(row, local)
        } else {
            card_hits(row, local).into_iter().find(|(h, _, _)| *h == what)?.1
        };
        Some((body.0 + r.0, card.1 + r.1, r.2, r.3))
    }

    /// (悬停的卡片, 悬停的按钮)
    pub fn hover() -> (Option<u64>, Option<Hit>) {
        (panel().hover_card.get(), panel().hover_hit.get())
    }

    /// 列表卷上去的距离（逻辑像素）
    pub fn scroll_offset() -> f32 {
        panel().scroll.borrow().offset()
    }

    /// (x, y)（浮层坐标）处点得着什么
    pub fn hit(x: f32, y: f32) -> Option<Hit> {
        let (cells, offset, body) = placed()?;
        hit_at(x - body.0, y - body.1 + offset, &cells, body.2)
    }

    /// 内容有多高（逻辑像素）
    pub fn content_height() -> f32 {
        super::content_height(&build_cells(&downloads::snapshot()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, state: State) -> Row {
        Row {
            id,
            filename: format!("file{id}.zip"),
            line2: "4.0 MB · 已完成".into(),
            fraction: None,
            actions: &[],
            state,
            started: SystemTime::now(),
            url: "https://example.test/file.zip".into(),
        }
    }

    #[test]
    fn content_leaves_the_header_to_the_shared_drawer() {
        // 标题、图钉、关闭、全部清除都归 drawer.rs 的标题栏管，内容区从自己的顶部开始排
        let cells = build_cells(&[row(1, State::Done)]);
        assert_eq!((cells[0].y, cells[0].h), (TOP_PAD, GROUP_H));
        assert_eq!(cells[1].h, CARD_H);
        // 日期分组标签与卡片左缘对齐
        assert_eq!(PAD, CARD_INSET);
        let w = 440.0;
        // 标题栏上三个按钮原来的位置（相对抽屉左上角）在内容区之上，怎么点都不是内容区的东西
        for (x, y) in [(440.0 - 34.0 + 12.0, 22.0), (440.0 - 66.0 + 12.0, 22.0), (440.0 - 162.0 + 44.0, 22.0)] {
            assert_eq!(hit_at(x, y - 44.0, &cells, w), None);
        }
        // 第二天再来一条：多一个分组标签
        let later = SystemTime::now() + std::time::Duration::from_secs(3 * 86_400);
        let cells = build_cells(&[row(1, State::Done), Row { started: later, ..row(2, State::Done) }]);
        assert_eq!(cells.iter().filter(|c| matches!(c.kind, EntryKind::Group(_))).count(), 2);
        assert_eq!(cells[2].y, TOP_PAD + GROUP_H + CARD_H + CARD_GAP);
    }

    #[test]
    fn card_buttons_hit() {
        let rows = vec![
            row(1, State::Done),
            row(2, State::Active),
            row(3, State::Halted { cancelled: true, resumable: true }),
            row(4, State::Halted { cancelled: false, resumable: false }),
        ];
        // 同一天的记录：一个日期标签，后面跟着四张卡片
        let cells = build_cells(&rows);
        assert_eq!(cells.len(), 5);
        let w = 440.0;
        let (c1, c2, c3, c4) =
            (card_rect(&cells[1], w), card_rect(&cells[2], w), card_rect(&cells[3], w), card_rect(&cells[4], w));
        let hits_of = |row: &Row, card: Rect| card_hits(row, card).into_iter().map(|(h, _, _)| h).collect::<Vec<_>>();

        // 已完成的卡片：右侧三个图标从右往左是移除 / 文件夹 / 链接；点文件名是打开
        assert_eq!(hits_of(&rows[0], c1), vec![Hit::Remove(1), Hit::Folder(1), Hit::Link(1)]);
        let name = name_rect(&rows[0], c1);
        assert_eq!(hit_at(name.0 + 4.0, name.1 + 4.0, &cells, w), Some(Hit::Open(1)));
        let (rm, folder, link) = {
            let v = card_hits(&rows[0], c1);
            (v[0].1, v[1].1, v[2].1)
        };
        // 三个按钮都在卡片里、互不相叠，最右一个贴着卡片的内边距
        assert_eq!(rm.0 + rm.2, c1.0 + c1.2 - CARD_INSET);
        assert!(link.0 + link.2 < folder.0 && folder.0 + folder.2 < rm.0);
        assert!(name.0 + name.2 < link.0, "文件名不伸到按钮下面");
        assert_eq!(hit_at(link.0 + 2.0, link.1 + 2.0, &cells, w), Some(Hit::Link(1)));
        // 文件类型图标、卡片内边距上什么都点不到
        assert_eq!(hit_at(c1.0 + CARD_INSET + ICON / 2.0, c1.1 + CARD_H / 2.0, &cells, w), None);
        assert_eq!(hit_at(c1.0 + 4.0, c1.1 + 10.0, &cells, w), None);

        // 下载中：只有「取消」
        assert_eq!(hits_of(&rows[1], c2), vec![Hit::Cancel(2)]);
        assert_eq!(hit_at(c2.0 + c2.2 - CARD_INSET - 2.0, c2.1 + 38.0, &cells, w), Some(Hit::Cancel(2)));
        // 没下完的文件名点得再准也不算打开
        assert_eq!(hit_at(c2.0 + CARD_INSET + ICON + ICON_GAP + 4.0, c2.1 + 20.0, &cells, w), None);

        // 可续传：移除 + 「继续」；不可续传：只有移除
        assert_eq!(hits_of(&rows[2], c3), vec![Hit::Remove(3), Hit::Resume(3)]);
        assert_eq!(hits_of(&rows[3], c4), vec![Hit::Remove(4)]);

        // 分组标签上、卡片之间的缝里：什么都没有；卡片里不是按钮的地方算卡片自己
        assert_eq!(hit_at(200.0, cells[0].y + 20.0, &cells, w), None);
        assert_eq!(hit_at(200.0, c1.1 + CARD_H + 4.0, &cells, w), None);
        assert_eq!(card_id_at(200.0, cells[0].y + 20.0, &cells, w), None);
        assert_eq!(card_id_at(200.0, c1.1 + 4.0, &cells, w), Some(1));
    }

    #[test]
    fn ext_maps_to_icon_colors() {
        assert_eq!(ext_of("报告.pdf").0, "PDF");
        assert_eq!(ext_of("archive.tar.gz").0, "GZ");
        assert!(ext_of("名字特别长的扩展名.abcdef").0.len() <= 4);
        assert_eq!(ext_of("没有扩展名").0, "");
        assert_eq!(ext_of("photo.JPG").0, "JPG");
        assert_ne!(ext_of("a.pdf").1, ext_of("a.zip").1);
        assert_eq!(ext_of("x.unknown").1, TEXT_SUB);
    }

    #[test]
    fn content_height_covers_the_last_card() {
        assert_eq!(content_height(&[]), TOP_PAD + 72.0);
        let cells = build_cells(&[row(1, State::Done), row(2, State::Done)]);
        assert_eq!(content_height(&cells), TOP_PAD + GROUP_H + (CARD_H + CARD_GAP) * 2.0 - CARD_GAP + PAD);
    }

    /// 离屏预览下载抽屉（核对排版，不上屏）：下载中、已完成、可续传、不可续传四种卡片，
    /// 悬停在第二张的「复制链接」上。标题栏用公共的 drawer::render_header，和运行时一样
    ///   cargo test -p shell-windows -- --ignored render_download_preview --nocapture
    #[test]
    #[ignore]
    fn render_download_preview() {
        use crate::drawer;
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        crate::gfx::startup();
        let p = DownloadPanel::new();
        let now = SystemTime::now();
        let rows: Vec<Row> = vec![
            Row {
                id: 1,
                filename: "ubuntu-24.04.1-desktop-amd64.iso".into(),
                line2: "45% · 2.1 GB / 4.8 GB · 8.3 MB/s".into(),
                fraction: Some(0.45),
                actions: &[],
                state: State::Active,
                started: now,
                url: String::new(),
            },
            Row {
                id: 2,
                filename: "2026 NOIP GD-1159韩适羽.pdf".into(),
                line2: "2.4 MB · 已完成".into(),
                fraction: None,
                actions: &[],
                state: State::Done,
                started: now,
                url: String::new(),
            },
            Row {
                id: 3,
                filename: "极长的文件名-用于看截断效果-产品手册最终版.zip".into(),
                line2: "已中断 · 服务器不支持续传".into(),
                fraction: None,
                actions: &[],
                state: State::Halted { cancelled: false, resumable: false },
                started: now,
                url: String::new(),
            },
            Row {
                id: 4,
                filename: "setup.exe".into(),
                line2: "已取消 · 62% · 31.5 MB / 50.8 MB".into(),
                fraction: Some(0.62),
                actions: &[],
                state: State::Halted { cancelled: true, resumable: true },
                started: now,
                url: String::new(),
            },
        ];
        p.hover_card.set(Some(2));
        p.hover_hit.set(Some(Hit::Link(2)));

        let (w, h) = (1248, 300);
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, h).expect("离屏画布");
        unsafe {
            ReleaseDC(None, screen);
        }
        c.clear(gfx::rgb(0xE8, 0xEA, 0xED));
        // (左边, 宽, 画哪几条)：默认宽度、没有记录、最窄宽度
        for (x, width, shown) in [(8.0, 440.0, &rows[..]), (464.0, 440.0, &rows[..0]), (920.0, 320.0, &rows[..2])] {
            let top = 8.0;
            c.fill_at(x as i32, top as i32, width as i32, h - 16, WHITE);
            drawer::render_header(&c, Scale(1.0), x, top, width, drawer::Drawer::Downloads.title(), false, None, true);
            let body = (x, top + drawer::HEADER_H, width, h as f32 - 16.0 - drawer::HEADER_H);
            p.geom.set(Some((body, Scale(1.0))));
            p.draw_with(&Painter::new(&c, Scale(1.0), (x, body.1)), width, body.3, shown);
        }
        let path = std::env::temp_dir().join("lite-download-preview.png");
        let saved = c.save_png(&path.to_string_lossy());
        eprintln!("预览图: {}", path.display());
        assert!(saved);
    }
}