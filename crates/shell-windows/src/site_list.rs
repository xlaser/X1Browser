//! 站点列表编辑框：一个个带「×」的标签，末尾是输入处（系统的单行编辑控件）。
//! 条目少时只占一行，随条目换行长高，最多 `MAX_ROWS` 行，再多在框内滚动。
//! 设置页的「兼容站点」「清理白名单」共用；录入规则在 lite-core 的 site_list（各平台共用）。
//!
//! 和 macOS 版（系统的标签栏）的差别只在操作：标签不能拖动排序、不能就地改写。
//! 删标签点它末尾的「×」，或者输入处空着时按退格删最后一个。

use crate::drawer::Rect;
use crate::fields::{self, Field, Hooks, Key};
use crate::gfx::{self, Canvas, Painter};
use crate::win::Scale;
use lite_core::site_list;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{HBRUSH, HDC};

/// 一行的高
pub const ROW_H: f32 = 18.0;
/// 编辑框上下留白：1 行时正好 24，和普通输入框等高
pub const PAD_Y: f32 = 3.0;
/// 左右留白
const PAD_X: f32 = 6.0;
/// 标签之间的间距
const GAP_X: f32 = 6.0;
/// 标签里文字左边的留白
const CHIP_PAD: f32 = 8.0;
/// 标签末尾「×」占的宽度
const CHIP_CLOSE: f32 = 16.0;
/// 输入处至少多宽：一行剩下的不够就另起一行
const INPUT_MIN: f32 = 110.0;
/// 文字的字号（逻辑像素）
pub const PX: f32 = 12.0;
pub const PLACEHOLDER: &str = "输入域名，回车添加";

/// 标签里的「×」
const GLYPH_CLOSE: u32 = 0xE711;
const BORDER: gfx::Color = gfx::rgb(0xC4, 0xC7, 0xCB);
const ACCENT: gfx::Color = gfx::rgb(0x1A, 0x73, 0xE8);
const CHIP_BG: gfx::Color = gfx::rgb(0xF1, 0xF3, 0xF4);
const CHIP_BG_HOT: gfx::Color = gfx::rgb(0xE8, 0xEA, 0xED);
const TEXT: gfx::Color = gfx::rgb(0x20, 0x21, 0x24);
const CLOSE: gfx::Color = gfx::rgb(0x5F, 0x63, 0x68);
const CLOSE_HOT: gfx::Color = gfx::rgb(0x20, 0x21, 0x24);
const HINT: gfx::Color = gfx::rgb(0x80, 0x80, 0x80);
const WHITE: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);

// ---- 排版（纯计算）----

/// 一个标签的宽度（逻辑像素）
pub fn chip_width(text: &str, scale: Scale) -> f32 {
    gfx::text_width(text, gfx::Font::ui(PX * scale.0)) / scale.0 + CHIP_PAD + CHIP_CLOSE
}

/// 排成 `rows` 行时编辑框有多高（最少 1 行，最多按 `MAX_ROWS` 行算）
pub fn height(rows: usize) -> f32 {
    rows.clamp(1, site_list::MAX_ROWS) as f32 * ROW_H + PAD_Y * 2.0
}

/// 一次排版的结果。坐标都相对编辑框左上角
#[derive(Clone, Debug, PartialEq)]
pub struct Wrap {
    /// 每个标签：(在列表里的下标, 矩形)
    pub chips: Vec<(usize, Rect)>,
    /// 一共排成几行
    pub rows: usize,
    /// 输入处：跟在最后一个标签后面
    pub input: Rect,
}

/// 标签在第几行（从 0 数）
fn row_of(chip: Rect) -> usize {
    ((chip.1 - PAD_Y) / ROW_H + 0.5) as usize
}

/// 纯排版：`width` 是编辑框的宽度，`chip_w` 给第 i 个标签要多宽
pub fn wrap(count: usize, width: f32, chip_w: impl Fn(usize) -> f32) -> Wrap {
    let inner = (width - PAD_X * 2.0).max(CHIP_CLOSE);
    let (mut x, mut y, mut rows) = (0.0f32, 0.0f32, 1usize);
    let mut chips = Vec::with_capacity(count);
    for i in 0..count {
        // 一个标签比整行还宽：撑满这一行，画的时候文字截断
        let w = chip_w(i).min(inner);
        if x > 0.0 && x + w > inner + 0.01 {
            x = 0.0;
            y += ROW_H;
            rows += 1;
        }
        chips.push((i, (PAD_X + x, PAD_Y + y, w, ROW_H)));
        x += w + GAP_X;
    }
    let used = if x > 0.0 { x - GAP_X } else { 0.0 };
    // 输入处占这一行剩下的部分；剩下的打不下一个域名就另起一行
    let (ix, iy) = if used > 0.0 && inner - used < INPUT_MIN { (0.0, y + ROW_H) } else { (used, y) };
    if iy > y {
        rows += 1;
    }
    Wrap { chips, rows, input: (PAD_X + ix, PAD_Y + iy, (inner - ix).max(0.0), ROW_H) }
}

// ---- 编辑框 ----

/// 一个站点列表编辑框。设置页里有两个（兼容站点、清理白名单），各管各的条目和输入控件
pub struct SiteList {
    items: RefCell<Vec<String>>,
    input: Cell<Field>,
    /// 内容比看得下的几行还多时，从第几行开始显示
    first: Cell<usize>,
    /// 悬停着的「×」是哪个标签的
    hover: Cell<Option<usize>>,
    /// 编辑框的矩形（浮层坐标）、缩放，和此刻看得到它的那一块（表单的滚动区）：摆输入控件用
    geom: Cell<Option<(Rect, Scale, Rect)>>,
    /// 抽屉关了（输入控件藏起来，也不算 Tab 的一站）
    hidden: Cell<bool>,
    font_scale: Cell<f32>,
    /// 自检和离屏预览用：Some 时拿它当「输入处有没有焦点」（藏着的窗口拿不到焦点）
    forced_focus: Cell<Option<bool>>,
    /// 内容变了（加了、删了）：外面要重排
    on_change: Rc<dyn Fn()>,
    /// 输入处按了 Esc：外面看着办（设置页是取消整个表单）
    on_escape: Rc<dyn Fn()>,
}

impl SiteList {
    pub fn new(on_change: Rc<dyn Fn()>, on_escape: Rc<dyn Fn()>) -> Self {
        SiteList {
            items: RefCell::new(Vec::new()),
            input: Cell::new(Field(HWND(std::ptr::null_mut()))),
            first: Cell::new(0),
            hover: Cell::new(None),
            geom: Cell::new(None),
            hidden: Cell::new(false),
            font_scale: Cell::new(0.0),
            forced_focus: Cell::new(None),
            on_change,
            on_escape,
        }
    }

    /// 建输入控件。父窗口是浮层。输入控件的回调要用到这个编辑框，所以它得一直活着
    pub fn create(self: &'static Self, parent: HWND) {
        let input = Field::create(parent, Scale(1.0), (0.0, 0.0, 0.0, 0.0), PX, false, Hooks {
            key: Some(Rc::new(|key| match key {
                Key::Enter => {
                    self.commit();
                    true
                }
                Key::Escape => {
                    (self.on_escape)();
                    true
                }
            })),
            // 输入处空着时按退格：删掉最后一个标签
            backspace: Some(Rc::new(|| self.backspace())),
            // 空格、逗号这些和回车一样：这一段录入完了
            separator: Some(Rc::new(|| self.commit())),
            focus: Some(Rc::new(|_| {
                self.follow_input();
                crate::overlay::invalidate();
            })),
            tab: None,
        });
        self.input.set(input);
    }

    pub fn value(&self) -> Vec<String> {
        self.items.borrow().clone()
    }

    pub fn set_value(&self, items: Vec<String>) {
        *self.items.borrow_mut() = items;
        if self.input.get().is_valid() {
            self.input.get().set_text("");
        }
        self.hover.set(None);
        self.first.set(0);
        self.place();
        crate::overlay::invalidate();
    }

    fn scale(&self) -> Scale {
        self.geom.get().map_or(Scale(1.0), |(_, s, _)| s)
    }

    fn layout(&self, width: f32) -> Wrap {
        let items = self.items.borrow();
        let scale = self.scale();
        wrap(items.len(), width, |i| chip_width(&items[i], scale))
    }

    /// 此刻排成几行
    pub fn rows(&self) -> usize {
        self.geom.get().map_or(1, |(at, _, _)| self.layout(at.2).rows)
    }

    /// 输入处有没有焦点（自检可以硬设）
    fn focused(&self) -> bool {
        self.forced_focus.get().unwrap_or_else(|| self.input.get().focused())
    }

    /// 输入处里的文字提交成标签：规范的域名才收，已有的不重复加。
    /// 收下了东西（或者文字里本来就有分隔符）就把输入处清空；
    /// 一段不像域名的文字留着，让用户改
    fn commit(&self) {
        let text = self.input.get().text();
        let accepted = site_list::parse_input(&text);
        let added = {
            let mut items = self.items.borrow_mut();
            let before = items.len();
            for site in &accepted {
                if !items.contains(site) {
                    items.push(site.clone());
                }
            }
            items.len() > before
        };
        // 收下了站点（哪怕是已有的，回车也算录完了）、或者文字里本来就有分隔符：输入处清空。
        // 一段不像域名的文字留着，让用户改
        let listed = text.chars().any(|c| c.is_whitespace() || matches!(c, ',' | ';' | '，' | '；' | '、'));
        if !accepted.is_empty() || listed {
            self.input.get().set_text("");
        }
        self.follow_input();
        if added {
            (self.on_change)();
        }
    }

    /// 退格：输入处空着时删最后一个标签。返回退格有没有归这里管
    fn backspace(&self) -> bool {
        if !self.input.get().text().is_empty() {
            return false;
        }
        let removed = self.items.borrow_mut().pop().is_some();
        if removed {
            self.hover.set(None);
            self.follow_input();
            (self.on_change)();
        }
        // 输入处空着：编辑控件本来也没有字符可删
        true
    }

    /// 输入处那一行要看得见：内容比可视的几行多时，跟着滚到末尾
    fn follow_input(&self) {
        self.first.set(self.rows().saturating_sub(site_list::MAX_ROWS));
    }

    /// 摆到 `at`（浮层坐标），按缩放 `s`。`clip` 是此刻看得到它的那一块（表单的滚动区）
    pub fn move_to(&self, at: Rect, s: Scale, clip: Rect) {
        self.hidden.set(false);
        self.geom.set(Some((at, s, clip)));
        self.place();
    }

    /// 输入控件摆在排版留出的位置。没内容、也没在输入时控件是藏着的，那里画提示。
    /// 控件还得整个落在看得见的那一块里：子窗口不受画布裁剪，露出半截会压到底栏上
    fn place(&self) {
        let input = self.input.get();
        let Some((at, s, clip)) = self.geom.get() else { return };
        if !input.is_valid() {
            return;
        }
        if self.font_scale.get() != s.0 {
            input.apply_scale(s, PX);
            self.font_scale.set(s.0);
        }
        let r = self.layout(at.2).input;
        let field = (at.0 + r.0, at.1 + r.1 + 1.0, r.2, r.3 - 2.0);
        input.move_to(s, field);
        let seen = !self.hidden.get()
            && field.0 >= clip.0
            && field.1 >= clip.1
            && field.0 + field.2 <= clip.0 + clip.2 + 0.5
            && field.1 + field.3 <= clip.1 + clip.3 + 0.5;
        input.show(seen && (self.focused() || !input.text().is_empty()));
    }

    /// 抽屉关了：输入控件藏起来
    pub fn hide(&self) {
        self.hidden.set(true);
        if self.input.get().is_valid() {
            self.input.get().show(false);
        }
        self.hover.set(None);
    }

    /// 输入控件
    pub fn input_field(&self) -> Field {
        self.input.get()
    }

    /// 编辑框是不是摆在看得见的地方（抽屉关着、或者整个滚出了滚动区是 false）
    pub fn is_shown(&self) -> bool {
        !self.hidden.get()
            && self.geom.get().is_some_and(|(at, _, clip)| {
                let overlap = (at.1 + at.3).min(clip.1 + clip.3) - at.1.max(clip.1);
                overlap > 0.0
            })
    }

    /// 输入控件问颜色
    pub fn colors(&self, hdc: HDC, control: HWND) -> Option<HBRUSH> {
        (control == self.input.get().0).then(|| fields::colors(hdc, control, WHITE)).flatten()
    }

    /// (x, y)（相对编辑框左上角）落在哪个标签的「×」上
    pub fn close_at(&self, x: f32, y: f32) -> Option<usize> {
        let (at, _, _) = self.geom.get()?;
        let first = self.first.get();
        self.layout(at.2).chips.iter().find_map(|(i, r)| {
            let row = row_of(*r);
            let on_close = x >= r.0 + r.2 - CHIP_CLOSE - 2.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3;
            (row >= first && row < first + site_list::MAX_ROWS && on_close).then_some(*i)
        })
    }

    /// 悬停的「×」变了没有
    pub fn set_hover(&self, hover: Option<usize>) -> bool {
        self.hover.replace(hover) != hover
    }

    /// 删掉第 `i` 个标签
    pub fn remove(&self, i: usize) {
        let mut items = self.items.borrow_mut();
        if i >= items.len() {
            return;
        }
        items.remove(i);
        drop(items);
        self.hover.set(None);
        self.first.set(self.first.get().min(self.rows().saturating_sub(site_list::MAX_ROWS)));
        (self.on_change)();
    }

    /// 点在编辑框的别处：焦点进输入处
    pub fn focus_input(&self) {
        let input = self.input.get();
        input.show(true);
        input.focus();
    }

    /// 滚轮（向上为正），一格一行。内容没超过可视的几行时不动。返回有没有动
    pub fn wheel(&self, notches: f32) -> bool {
        let max = self.rows().saturating_sub(site_list::MAX_ROWS);
        let next = (self.first.get() as f32 - notches).round().clamp(0.0, max as f32) as usize;
        self.first.replace(next) != next
    }

    /// 画编辑框。`at` 是编辑框的矩形（`p` 的坐标系）
    pub fn draw(&self, p: &Painter, at: Rect) {
        let focused = self.focused();
        p.fill_round(at, 5.0, WHITE);
        p.stroke_round(at, 5.0, if focused { ACCENT } else { BORDER });
        let lay = self.layout(at.2);
        let first = self.first.get();
        let (hover, input) = (self.hover.get(), self.input.get());
        p.clip((at.0 + 1.0, at.1 + 1.0, at.2 - 2.0, at.3 - 2.0));
        {
            let items = self.items.borrow();
            for (i, r) in &lay.chips {
                let row = row_of(*r);
                if row < first || row >= first + site_list::MAX_ROWS {
                    continue;
                }
                let c = (at.0 + r.0, at.1 + r.1 + 1.0, r.2, ROW_H - 2.0);
                let hot = hover == Some(*i);
                p.fill_round(c, c.3 / 2.0, if hot { CHIP_BG_HOT } else { CHIP_BG });
                let max_w = c.2 - CHIP_PAD - CHIP_CLOSE;
                let label = p.ellipsis(&items[*i], max_w, PX);
                p.text_in(&label, (c.0 + CHIP_PAD, c.1, max_w, c.3), PX, false, TEXT, Canvas::LEFT);
                p.icon(GLYPH_CLOSE, c.0 + c.2 - CHIP_CLOSE / 2.0, c.1 + c.3 / 2.0, 9.0, if hot { CLOSE_HOT } else { CLOSE });
            }
        }
        if !input.is_shown() {
            let r = (at.0 + lay.input.0 + 1.0, at.1 + lay.input.1, lay.input.2 - 2.0, lay.input.3);
            p.text_in(&p.ellipsis(PLACEHOLDER, r.2, PX), r, PX, false, HINT, Canvas::LEFT);
        }
        p.reset_clip();
        // 内容比看得下的多：右边一条细滚动条
        if lay.rows > site_list::MAX_ROWS {
            let track = at.3 - PAD_Y * 2.0;
            let len = (track * site_list::MAX_ROWS as f32 / lay.rows as f32).max(12.0);
            let max = (lay.rows - site_list::MAX_ROWS) as f32;
            let pos = if max > 0.0 { (track - len) * (first as f32 / max) } else { 0.0 };
            p.fill_round((at.0 + at.2 - 7.0, at.1 + PAD_Y + pos, 4.0, len), 2.0, gfx::argb(0x40, 0, 0, 0));
        }
    }
}

// ---- 给自检程序用的入口（examples/settings_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 相当于在输入处打了这段文字再回车
    pub fn type_text(list: &SiteList, text: &str) {
        list.input.get().set_text(text);
        list.commit();
    }

    /// 输入处里此刻的文字
    pub fn input_text(list: &SiteList) -> String {
        list.input.get().text()
    }

    /// 相当于往输入处打了这段文字（还没回车）
    pub fn set_input(list: &SiteList, text: &str) {
        list.input.get().set_text(text);
        list.place();
    }

    /// 相当于按了一下退格
    pub fn backspace(list: &SiteList) -> bool {
        list.backspace()
    }

    /// 硬设「输入处有没有焦点」（None = 看输入控件自己的）
    pub fn set_focus(list: &SiteList, on: Option<bool>) {
        list.forced_focus.set(on);
        list.place();
    }

    /// 从第几行开始显示
    pub fn first_row(list: &SiteList) -> usize {
        list.first.get()
    }

    /// 悬停着的「×」是哪个标签的
    pub fn hover(list: &SiteList) -> Option<usize> {
        list.hover.get()
    }

    /// 此刻的排版
    pub fn layout(list: &SiteList) -> Option<Wrap> {
        list.geom.get().map(|(at, _, _)| list.layout(at.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个标签都一样宽的排版器
    fn even(w: f32) -> impl Fn(usize) -> f32 {
        move |_| w
    }

    #[test]
    fn an_empty_list_is_one_row_with_the_input_at_the_start() {
        let lay = wrap(0, 372.0, even(80.0));
        assert_eq!(lay.rows, 1);
        assert_eq!(lay.input, (PAD_X, PAD_Y, 360.0, ROW_H));
        assert_eq!(height(0), 24.0);
        assert_eq!(height(1), 24.0);
    }

    #[test]
    fn chips_wrap_when_the_row_is_full() {
        // 一行放得下 3 个 100 宽的标签（100×3 + 间距 6×2 = 312），第 4 个换行
        let lay = wrap(4, 372.0, even(100.0));
        assert_eq!(lay.rows, 2);
        assert_eq!(row_of(lay.chips[2].1), 0);
        assert_eq!(row_of(lay.chips[3].1), 1);
        // 3 个标签之后这一行只剩 48：打不下输入处，输入处另起一行
        let lay = wrap(3, 372.0, even(100.0));
        assert_eq!(lay.rows, 2);
        assert_eq!(lay.input.1, PAD_Y + ROW_H);
        assert_eq!(height(2), 24.0 + ROW_H);
    }

    #[test]
    fn a_chip_wider_than_the_box_fills_its_row() {
        let lay = wrap(2, 200.0, even(500.0));
        let inner = 200.0 - PAD_X * 2.0;
        assert_eq!(lay.chips[0].1, (PAD_X, PAD_Y, inner, ROW_H));
        assert_eq!(row_of(lay.chips[1].1), 1);
    }

    #[test]
    fn height_stops_at_the_cap() {
        let full = 24.0 + ROW_H * (site_list::MAX_ROWS - 1) as f32;
        assert_eq!(height(site_list::MAX_ROWS), full);
        assert_eq!(height(40), full);
    }
}
