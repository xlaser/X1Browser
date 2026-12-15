//! 右侧抽屉的通用容器：顶部标题栏（标题 / 图钉 / 关闭 / 可选的「全部清除」），下面是各面板的内容。
//! 收藏、历史、设置、状态、下载五个抽屉共用这一套外观与交互。
//!
//! 图钉是全局的：任一抽屉固定时，页面内容区让出右侧的宽度（见 shell 的 content_rect）；
//! 不固定时抽屉浮在页面上。抽屉整体画在浮层窗口里（overlay.rs），这里只有几何、绘制，
//! 和接进来的面板（实现 [`Panel`] 的各模块）。

use crate::gfx::{self, Canvas, Font};
use crate::tabbar::HOVER_BG;
use crate::win::Scale;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{HBRUSH, HDC};

/// 矩形（逻辑像素）：x, y, 宽, 高
pub type Rect = crate::gfx::Rect;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Drawer {
    Downloads,
    Bookmarks,
    History,
    Settings,
    Stats,
}

pub const ALL: [Drawer; 5] =
    [Drawer::Downloads, Drawer::Bookmarks, Drawer::History, Drawer::Settings, Drawer::Stats];

/// 抽屉里的面板。坐标一律是浮层坐标（逻辑像素，和主窗口客户区同一套）；`body` 是内容区的矩形
pub trait Panel {
    /// 抽屉从关到开
    fn open(&self) {}
    /// 抽屉关掉了（换成别的抽屉、点了 ×、点了页面……）
    fn close(&self) {}
    /// 建面板要用到的子控件（输入框）。父窗口是浮层
    fn controls(&self, _parent: HWND) {}
    /// 内容区的位置、大小变了：摆子控件
    fn resize(&self, _body: Rect, _s: Scale) {}
    /// 画内容
    fn render(&self, c: &Canvas, s: Scale, body: Rect);
    /// 鼠标事件。返回面板变了没有（变了要重画）
    fn mouse(&self, _msg: Msg, _x: f32, _y: f32, _body: Rect) -> bool {
        false
    }
    /// 这一点上要不要显示手形光标
    fn hand(&self, _x: f32, _y: f32, _body: Rect) -> bool {
        false
    }
    /// 面板的子控件问颜色（WM_CTLCOLOREDIT）；None = 不是这个面板的控件
    fn colors(&self, _hdc: HDC, _control: HWND) -> Option<HBRUSH> {
        None
    }
    /// 标题栏上点了「全部清除」
    fn clear_all(&self) {}
}

/// 送给面板的鼠标事件
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Msg {
    Move,
    Down,
    /// 按下右键（右键菜单）
    Right,
    Up,
    /// 鼠标离开了面板
    Leave,
    /// 拖到一半失去了鼠标捕获：面板里的拖动作废
    Cancel,
    /// 滚轮，参数是滚了几格（向上为正）
    Wheel(f32),
}

impl Drawer {
    /// 标题栏上的名字
    pub fn title(self) -> &'static str {
        match self {
            Drawer::Downloads => "下载记录",
            Drawer::Bookmarks => "收藏",
            Drawer::History => "历史",
            Drawer::Settings => "设置",
            Drawer::Stats => "状态",
        }
    }

    /// 标题栏右侧带「全部清除」的只有下载抽屉
    pub fn has_clear_all(self) -> bool {
        matches!(self, Drawer::Downloads)
    }

    /// 抽屉里的面板。具体面板按当前 [`crate::window::context_id`] 取主窗口对应的实例
    pub fn panel(self) -> &'static dyn Panel {
        match self {
            Drawer::Downloads => crate::download_panel::panel(),
            Drawer::Bookmarks => crate::bookmarks_panel::panel(),
            Drawer::History => crate::history_panel::panel(),
            Drawer::Settings => crate::settings_panel::panel(),
            Drawer::Stats => crate::stats::panel(),
        }
    }
}

/// 面板的子控件问颜色：不知道是哪个面板的控件，挨个问
pub fn control_colors(hdc: HDC, control: HWND) -> Option<HBRUSH> {
    ALL.iter().find_map(|kind| kind.panel().colors(hdc, control))
}

pub const DEFAULT_W: f32 = 440.0;
pub const HEADER_H: f32 = 44.0;
/// 抽屉左侧外面那条调宽带的宽度
pub const RESIZE_EDGE: f32 = 8.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeaderHit {
    Pin,
    Close,
    ClearAll,
}

/// 标题栏三个按钮的矩形（相对抽屉左上角）
pub fn pin_rect(width: f32) -> Rect {
    (width - 66.0, 10.0, 24.0, 24.0)
}

pub fn close_rect(width: f32) -> Rect {
    (width - 34.0, 10.0, 24.0, 24.0)
}

pub fn clear_rect(width: f32) -> Rect {
    (width - 66.0 - 96.0, 12.0, 88.0, 20.0)
}

pub fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
}

/// (x, y)（相对抽屉左上角）落在标题栏的哪个按钮上
pub fn header_hit(x: f32, y: f32, width: f32, show_clear: bool) -> Option<HeaderHit> {
    if contains(pin_rect(width), x, y) {
        return Some(HeaderHit::Pin);
    }
    if contains(close_rect(width), x, y) {
        return Some(HeaderHit::Close);
    }
    if show_clear && contains(clear_rect(width), x, y) {
        return Some(HeaderHit::ClearAll);
    }
    None
}

/// 每个抽屉能调到的最窄宽度。设置表单按 440 排版，窄了会裁控件
pub fn min_width(kind: Drawer) -> f32 {
    match kind {
        Drawer::Settings => 440.0,
        _ => 320.0,
    }
}

/// 面板里点得着的东西用的蓝（图钉、关闭悬停、选中项）
pub const ACCENT: gfx::Color = gfx::rgb(0x1A, 0x73, 0xE8);
/// 标题栏上按钮没悬停时的灰
const IDLE: gfx::Color = gfx::rgb(0x6B, 0x6B, 0x6B);
const TITLE: gfx::Color = gfx::rgb(0x29, 0x29, 0x29);
const SEPARATOR: gfx::Color = gfx::rgb(0xE5, 0xE8, 0xEB);
const BORDER: gfx::Color = gfx::rgb(0xD9, 0xDC, 0xDF);
/// 抽屉左边那条分隔线（在调宽带的最右端，贴着抽屉边界）
pub const EDGE_LINE: gfx::Color = gfx::rgb(0xD1, 0xD1, 0xD1);

pub mod icon {
    /// 图钉（没固定）
    pub const PIN: u32 = 0xE718;
    /// 图钉（已固定，实心）
    pub const PINNED: u32 = 0xE840;
    pub const CLOSE: u32 = 0xE8BB;
}

/// 画标题栏：标题、图钉、关闭、（可选的）「全部清除」，底下一条分隔线
pub fn render_header(
    c: &Canvas,
    s: Scale,
    x: f32,
    y: f32,
    width: f32,
    title: &str,
    pinned: bool,
    hover: Option<HeaderHit>,
    show_clear: bool,
) {
    let (left, top, w) = (s.px(x), s.px(y), s.px(width));
    let h = s.px(HEADER_H);
    c.fill_at(left, top, w, h, gfx::rgb(0xFF, 0xFF, 0xFF));
    c.text_in(title, RECT { left: left + s.px(18.0), top, right: left + w, bottom: top + h }, Font::bold(14.0 * s.0), TITLE, Canvas::LEFT);

    // 图钉：悬停有浅蓝底；固定着的是蓝的
    let button = |c: &Canvas, r: Rect, glyph: u32, hot: bool, color: gfx::Color| {
        let (bx, bw) = crate::win::span(s, x + r.0, x + r.0 + r.2);
        let (by, bh) = crate::win::span(s, y + r.1, y + r.1 + r.3);
        if hot {
            c.fill_round(bx, by, bw, bh, s.px(5.0), HOVER_BG);
        }
        c.icon(glyph, (bx + bw / 2) as f32, (by + bh / 2) as f32, 14.0 * s.0, color);
    };
    let pin_color = if pinned || hover == Some(HeaderHit::Pin) { ACCENT } else { IDLE };
    button(c, pin_rect(width), if pinned { icon::PINNED } else { icon::PIN }, hover == Some(HeaderHit::Pin), pin_color);
    button(
        c,
        close_rect(width),
        icon::CLOSE,
        hover == Some(HeaderHit::Close),
        if hover == Some(HeaderHit::Close) { ACCENT } else { IDLE },
    );

    if show_clear {
        let r = clear_rect(width);
        let (bx, bw) = crate::win::span(s, x + r.0, x + r.0 + r.2);
        let (by, bh) = crate::win::span(s, y + r.1, y + r.1 + r.3);
        let hot = hover == Some(HeaderHit::ClearAll);
        c.fill_round(bx, by, bw, bh, s.px(10.0), if hot { HOVER_BG } else { gfx::rgb(0xFF, 0xFF, 0xFF) });
        c.stroke_round(bx, by, bw, bh, s.px(10.0), BORDER);
        c.text_in("全部清除", RECT { left: bx, top: by, right: bx + bw, bottom: by + bh }, Font::ui(12.0 * s.0), ACCENT, Canvas::CENTER);
    }

    c.hline(left, top + h - 1, w, SEPARATOR);
}

/// 内容区：标题栏以下的部分
pub fn body_rect(at: Rect) -> Rect {
    (at.0, at.1 + HEADER_H, at.2, (at.3 - HEADER_H).max(0.0))
}

/// 画整个抽屉：标题栏，下面铺白底，再让面板画内容
pub fn render(c: &Canvas, s: Scale, kind: Drawer, at: Rect, pinned: bool, hover: Option<HeaderHit>) {
    let (left, top, w, h) = (s.px(at.0), s.px(at.1), s.px(at.2), s.px(at.3));
    c.fill_at(left, top, w, h, gfx::rgb(0xFF, 0xFF, 0xFF));
    render_header(c, s, at.0, at.1, at.2, kind.title(), pinned, hover, kind.has_clear_all());
    // 面板画不干净的地方也被裁在内容区里，不会盖到标题栏上
    c.clip(RECT { left, top: top + s.px(HEADER_H), right: left + w, bottom: top + h });
    kind.panel().render(c, s, body_rect(at));
    c.reset_clip();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_buttons_do_not_overlap_and_stay_inside() {
        for width in [320.0f32, 440.0, 900.0] {
            let (pin, close, clear) = (pin_rect(width), close_rect(width), clear_rect(width));
            assert!(pin.0 + pin.2 <= close.0, "图钉和关闭不重叠");
            assert!(close.0 + close.2 <= width, "关闭按钮在抽屉里");
            assert!(clear.0 + clear.2 <= pin.0, "全部清除在图钉左边");
            assert!(clear.0 > 18.0 + 60.0, "给标题留出位置");
        }
    }

    #[test]
    fn header_hit_follows_the_rects() {
        let hit = |x: f32, y: f32| header_hit(x, y, 440.0, true);
        assert_eq!(hit(440.0 - 66.0 + 12.0, 22.0), Some(HeaderHit::Pin));
        assert_eq!(hit(440.0 - 34.0 + 12.0, 22.0), Some(HeaderHit::Close));
        assert_eq!(hit(440.0 - 66.0 - 96.0 + 44.0, 22.0), Some(HeaderHit::ClearAll));
        // 没有「全部清除」的抽屉：同一位置什么都不算
        assert_eq!(header_hit(440.0 - 66.0 - 96.0 + 44.0, 22.0, 440.0, false), None);
        assert_eq!(hit(30.0, 22.0), None);
        // 按钮只到标题栏里自己的高度（10..34）；再往下不算
        assert_eq!(hit(440.0 - 34.0 + 12.0, 33.0), Some(HeaderHit::Close));
        assert_eq!(hit(440.0 - 34.0 + 12.0, 34.0), None);
    }

    #[test]
    fn panels_are_distinct_and_stable_for_each_window() {
        let (a, b) = (0xD12A, 0xD12B);
        let settings = crate::settings_panel::testing::for_window(a);
        assert!(std::ptr::eq(settings, crate::settings_panel::testing::for_window(a)));
        assert!(!std::ptr::eq(settings, crate::settings_panel::testing::for_window(b)));
        let history = crate::history_panel::testing::for_window(a);
        assert!(std::ptr::eq(history, crate::history_panel::testing::for_window(a)));
        assert!(!std::ptr::eq(history, crate::history_panel::testing::for_window(b)));
        let bookmarks = crate::bookmarks_panel::testing::for_window(a);
        assert!(std::ptr::eq(bookmarks, crate::bookmarks_panel::testing::for_window(a)));
        assert!(!std::ptr::eq(bookmarks, crate::bookmarks_panel::testing::for_window(b)));
        let downloads = crate::download_panel::testing::for_window(a);
        assert!(std::ptr::eq(downloads, crate::download_panel::testing::for_window(a)));
        assert!(!std::ptr::eq(downloads, crate::download_panel::testing::for_window(b)));
        let stats = crate::stats::testing::for_window(a);
        assert!(std::ptr::eq(stats, crate::stats::testing::for_window(a)));
        assert!(!std::ptr::eq(stats, crate::stats::testing::for_window(b)));
    }

    #[test]
    fn min_widths() {
        assert_eq!(min_width(Drawer::Settings), 440.0);
        for kind in [Drawer::Downloads, Drawer::Bookmarks, Drawer::History, Drawer::Stats] {
            assert_eq!(min_width(kind), 320.0);
        }
        assert!(Drawer::Downloads.has_clear_all());
        assert!(!Drawer::History.has_clear_all());
    }
}
