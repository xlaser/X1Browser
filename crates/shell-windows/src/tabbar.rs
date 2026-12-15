//! 自绘标签栏：标签（网站图标 + 标题 + 关闭 ×）+ 尾随 "+"，同时充当标题栏：
//! 右端是最小化 / 最大化 / 关闭，空白处可拖动窗口、双击缩放（命中测试在 shell.rs）。
//! 标签外形是"页签"：顶部两角圆、底部直角；激活标签更高、向两侧展开，颜色与工具栏
//! 相同，和工具栏连成一体；非激活标签矮一截、左右内缩。
//!
//! 宽度策略：与 macOS 共用 lite-core 的布局算法——最大 200、最小 120，装不下时左锚定可见标签，
//! 其余收进 chevron 菜单；「+」紧跟可见标签 / chevron。右端是窗口按钮，标签任何时候都不能挤进去。
//! 从隐藏菜单选中时移到最左并切过去，不做横向滚动。
//!
//! 这里的几何函数只用逻辑像素（96dpi），点击与 hover 共用同一套命中判定。

use crate::gfx::{self, Canvas, Font, Image};
use crate::win::Scale;
use windows::Win32::Foundation::RECT;

pub const TABBAR_H: f32 = 36.0;
/// 第一个标签离窗口左沿的距离（macOS 版这里留给红黄绿按钮和拖动手柄）
pub const TAB_START: f32 = 8.0;
pub const PLUS_W: f32 = 36.0;
pub const CLOSE_W: f32 = 22.0;
const ICON_SIZE: f32 = 16.0;
const ICON_GAP: f32 = 6.0;
const TEXT_INSET: f32 = 10.0;
pub const TAB_MAX: f32 = 200.0;
/// 窄于这个宽度就不再放标题，图标居中
pub const TAB_ICON_ONLY: f32 = 60.0;
/// 标签宽度的下限：刚好放得下一个图标
pub const TAB_FLOOR: f32 = 40.0;
/// 右端三个窗口按钮（最小化 / 最大化 / 关闭）各占的宽度
pub const CAPTION_W: f32 = 46.0;
/// 拖拽超过这个距离才算在拖标签（而不是点击）
pub const DRAG_THRESHOLD: f32 = 4.0;

/// 标签栏底色 #E3E6EB
pub const BAR_BG: gfx::Color = gfx::rgb(0xE3, 0xE6, 0xEB);
/// 非激活标签 #D6D9E0
const TAB_IDLE: gfx::Color = gfx::rgb(0xD6, 0xD9, 0xE0);
/// 非激活标签悬停 #E8EBF0（工具栏按钮的悬停底色也是它）
pub const TAB_HOVER: gfx::Color = gfx::rgb(0xE8, 0xEB, 0xF0);
/// 激活标签的标题：深蓝 #0B57D0
const TITLE_ACTIVE: gfx::Color = gfx::rgb(0x0B, 0x57, 0xD0);
const TITLE_IDLE: gfx::Color = gfx::rgb(0x66, 0x66, 0x66);
const GRAY: gfx::Color = gfx::rgb(0x80, 0x80, 0x80);
const DARK: gfx::Color = gfx::rgb(0x1B, 0x1B, 0x1B);
/// 工具栏 / 收藏栏的背景，也是激活标签的颜色——两者必须同色，标签才和工具栏连成一体
pub const CHROME_BG: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);
/// 悬停 / 点得着的东西用的蓝（macOS 版是系统蓝）
pub const ACCENT: gfx::Color = gfx::rgb(0x0B, 0x57, 0xD0);
/// 悬停背景（抽屉、列表、按钮共用）
pub const HOVER_BG: gfx::Color = gfx::rgb(0xE8, 0xF0, 0xFE);
/// 分隔线、边框的灰
pub const LINE: gfx::Color = gfx::rgb(0xE5, 0xE7, 0xEB);
const CAPTION_HOVER: gfx::Color = gfx::rgb(0xE5, 0xE5, 0xE5);
const CAPTION_DOWN: gfx::Color = gfx::rgb(0xCC, 0xCC, 0xCC);
const CLOSE_HOVER: gfx::Color = gfx::rgb(0xC4, 0x2B, 0x1C);
const CLOSE_DOWN: gfx::Color = gfx::rgb(0xB3, 0x2D, 0x12);

/// 图标字体的字形（Segoe Fluent Icons / Segoe MDL2 Assets，两套码位相同）
pub mod glyph {
    /// 窗口按钮
    pub const MINIMIZE: u32 = 0xE921;
    pub const MAXIMIZE: u32 = 0xE922;
    pub const RESTORE: u32 = 0xE923;
    pub const CLOSE_WINDOW: u32 = 0xE8BB;
    /// 没有网站图标时的地球
    pub const GLOBE: u32 = 0xE774;
}

/// 鼠标所在的点击目标（同时也是绘制 hover 的依据）
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    None,
    /// 溢出收纳 chevron（隐藏标签下拉菜单）
    Chevron,
    /// 尾随 "+"
    Plus,
    /// 第 i 个标签的关闭 ×
    Close(i32),
    /// 第 i 个标签的标签体
    Tab(i32),
    Minimize,
    Maximize,
    CloseWindow,
}

/// 画一个标签要用的数据（从 Shell 里取出来的一份快照，绘制期间不持有 Shell 的借用）
#[derive(Clone, Copy)]
pub struct TabView<'a> {
    pub title: &'a str,
    pub icon: Option<&'a Image>,
}

/// 页签的外形尺寸
#[derive(Clone, Copy, PartialEq, Debug)]
struct Shape {
    /// 相对自己槽位的左右内缩
    inset: f32,
    /// 顶边距标签栏顶边
    top: f32,
    radius: f32,
}

/// 激活页签更高、向两侧微微展开，像从标签栏里凸出来的一个页签。
/// 非激活页签只内缩 1：用户嫌标签间距大、浪费空间
fn shape(active: bool) -> Shape {
    if active {
        Shape { inset: 0.0, top: 3.0, radius: 8.0 }
    } else {
        Shape { inset: 1.0, top: 6.0, radius: 6.0 }
    }
}

// ---- 几何：宽度、滚动、命中 ----

/// 窗口控制按钮区（右端三个）的起点
pub fn caption_start(total: f32) -> f32 {
    (total - CAPTION_W * 3.0).max(0.0)
}

/// 标签区（不含「+」）的可用宽度
pub fn strip_width(total: f32) -> f32 {
    (caption_start(total) - TAB_START - PLUS_W).max(0.0)
}

/// 标签条布局：与 macOS 共用 lite-core 的算法。装不下时左锚定可见标签，其余收进 chevron
pub fn layout(n: usize, total: f32) -> lite_core::tab_layout::Layout {
    lite_core::tab_layout::plan(n, strip_width(total) as f64, lite_core::tab_layout::CHROME)
}

/// 标签宽度：全放得下 → 均分；溢出时可见标签不窄于 120
pub fn tab_width(n: usize, total: f32) -> f32 {
    if n == 0 {
        return TAB_MAX;
    }
    layout(n, total).width as f32
}

/// 可见标签的数量（溢出的收进 chevron，不再横向滚动）
pub fn visible_tabs(n: usize, total: f32) -> usize {
    layout(n, total).visible
}

/// chevron 的位置与宽度；没溢出是 None
pub fn chevron_rect(n: usize, total: f32) -> Option<(f32, f32)> {
    let lay = layout(n, total);
    lay.overflow.then_some((lay.chevron_x as f32, 28.0))
}

/// 可见标签加起来的宽度
pub fn content_width(n: usize, total: f32) -> f32 {
    visible_tabs(n, total) as f32 * tab_width(n, total)
}

/// 左锚定后没有滚动偏移；保留这个入口让壳的状态和旧调用不用改
pub fn max_scroll(_n: usize, _total: f32) -> f32 {
    0.0
}

/// 左锚定：滚动距离恒为 0
pub fn clamp_scroll(_scroll: f32, _n: usize, _total: f32) -> f32 {
    0.0
}

/// 第 i 个标签的左边缘（只绘制前 visible_tabs 个）
pub fn tab_left(i: usize, n: usize, total: f32, scroll: f32) -> f32 {
    TAB_START + i as f32 * tab_width(n, total) - scroll
}

/// 「+」的左边缘：紧跟可见标签；溢出时紧跟 chevron
pub fn plus_x(n: usize, total: f32) -> f32 {
    layout(n, total).plus_x as f32
}

/// 左锚定：不再把当前标签滚进视野，隐藏标签从 chevron 菜单选中后移到最左
pub fn ensure_visible(_i: usize, _n: usize, _total: f32, _scroll: f32) -> f32 {
    0.0
}

/// 拖拽时 x 对应要插入的标签槽位（只算可见槽位）
pub fn drop_index(x: f32, n: usize, total: f32, scroll: f32) -> usize {
    if n == 0 {
        return 0;
    }
    let x = x + scroll - TAB_START;
    if x <= 0.0 {
        return 0;
    }
    ((x / tab_width(n, total)) as usize).min(visible_tabs(n, total).saturating_sub(1)).min(n - 1)
}

/// 点 (x, y) 处的点击目标：n 个标签、标签栏总宽 total、当前滚动距离 scroll。
/// 点击与 hover 共用同一套命中判定。窄标签（放不下标题的）整个标签体算一个目标
pub fn target_for(x: f32, y: f32, n: usize, total: f32, scroll: f32) -> Target {
    if y < 0.0 || y >= TABBAR_H || x < 0.0 {
        return Target::None;
    }
    let caption = caption_start(total);
    if x >= caption {
        return match ((x - caption) / CAPTION_W) as usize {
            0 => Target::Minimize,
            1 => Target::Maximize,
            _ => Target::CloseWindow,
        };
    }
    let lay = layout(n, total);
    if lay.overflow && x >= lay.chevron_x as f32 && x < lay.chevron_x as f32 + 28.0 {
        return Target::Chevron;
    }
    if x >= lay.plus_x as f32 && x < lay.plus_x as f32 + PLUS_W {
        return Target::Plus;
    }
    // 只认落在可见标签区里的点：溢出的标签在 chevron 菜单里，不在这里命中
    let x = x + scroll - TAB_START;
    if x < scroll || x - scroll >= lay.chevron_x as f32 - TAB_START {
        return Target::None;
    }
    let w = lay.width as f32;
    let idx = (x / w) as i32;
    if idx >= lay.visible as i32 {
        return Target::None;
    }
    if w >= TAB_ICON_ONLY && x >= (idx as f32 + 1.0) * w - CLOSE_W {
        Target::Close(idx)
    } else {
        Target::Tab(idx)
    }
}

/// 带上「当前是第几个标签」的命中判定。窄标签只在激活时把图标换成 ×，
/// 所以只有激活标签中央那个 × 的位置算关闭；没激活的窄标签整个还是切换目标
pub fn target_for_active(x: f32, y: f32, n: usize, total: f32, scroll: f32, current: usize) -> Target {
    let target = target_for(x, y, n, total, scroll);
    let w = tab_width(n, total);
    if let Target::Tab(i) = target {
        if i == current as i32 && w < TAB_ICON_ONLY {
            let center = tab_left(i as usize, n, total, scroll) + w / 2.0;
            if (x - center).abs() <= CLOSE_W / 2.0 {
                return Target::Close(i);
            }
        }
    }
    target
}

/// 逻辑坐标 [a, b) 换成设备像素的 (起点, 宽度)：相邻两段共用同一个换算，接缝处不留缝
fn span(s: Scale, a: f32, b: f32) -> (i32, i32) {
    (s.px(a), (s.px(b) - s.px(a)).max(0))
}

/// 标签栏的全部绘制（背景、各标签、"+"、窗口按钮、拖动中的标签）。
/// `top` 是标签栏在画布上的纵向位置；`scroll` 是当前滚动距离；
/// `drag` = (被拖的标签下标, 它的左边缘 x)；`zoomed` = 窗口已最大化（按钮换成「还原」）
#[allow(clippy::too_many_arguments)]
pub fn render(
    c: &Canvas,
    s: Scale,
    top: i32,
    tabs: &[TabView],
    current: usize,
    hover: Target,
    pressed: Target,
    drag: Option<(usize, f32)>,
    scroll: f32,
    width: f32,
    zoomed: bool,
) {
    c.fill_at(0, top, s.px(width), s.px(TABBAR_H), BAR_BG);

    let n = tabs.len();
    let lay = layout(n, width);
    let w = lay.width as f32;
    // 只画左锚定的可见标签；其余收进 chevron，不画到按钮区外面
    for (i, tab) in tabs.iter().take(lay.visible).enumerate() {
        if drag.is_some_and(|(d, _)| d == i) {
            continue; // 被拖的标签画在最上层，原位留空
        }
        let active = i == current;
        let on_tab = matches!(hover, Target::Tab(j) | Target::Close(j) if j == i as i32);
        let sh = shape(active);
        let x = tab_left(i, n, width, scroll);
        let (left, tw) = span(s, x + sh.inset, x + w - sh.inset);
        let (y, th) = span(s, sh.top, TABBAR_H);
        c.fill_round_top(
            left,
            top + y,
            tw,
            th,
            s.px(sh.radius),
            if active {
                CHROME_BG
            } else if on_tab {
                TAB_HOVER
            } else {
                TAB_IDLE
            },
        );
        draw_tab_content(
            c,
            s,
            tab,
            left,
            top + y,
            tw,
            th,
            w,
            if active { TITLE_ACTIVE } else { TITLE_IDLE },
            active,
            matches!(hover, Target::Close(j) if j == i as i32),
        );
    }
    // 溢出收纳 chevron（Chrome 式 »）：点击弹出隐藏标签菜单
    if lay.overflow {
        let cx = lay.chevron_x as f32;
        let hot = matches!(hover, Target::Chevron);
        if hot {
            let (hx, hw) = span(s, cx + 2.0, cx + 26.0);
            c.fill_round(hx, top + s.px(6.0), hw, s.px(TABBAR_H - 12.0), s.px(4.0), TAB_HOVER);
        }
        c.text_in(
            "»",
            RECT { left: s.px(cx), top, right: s.px(cx + 28.0), bottom: top + s.px(TABBAR_H) },
            Font::ui(14.0 * s.0),
            if hot { ACCENT } else { TITLE_IDLE },
            Canvas::CENTER,
        );
    }

    // "+"：悬停变蓝
    let plus = lay.plus_x as f32;
    let (plus_left, plus_w) = span(s, plus, plus + PLUS_W);
    let hot = matches!(hover, Target::Plus);
    if hot {
        let (hx, hw) = span(s, plus + 7.0, plus + PLUS_W - 7.0);
        c.fill_round(hx, top + s.px(8.0), hw, s.px(TABBAR_H - 16.0), s.px(4.0), TAB_HOVER);
    }
    c.text_in(
        "+",
        RECT { left: plus_left, top, right: plus_left + plus_w, bottom: top + s.px(TABBAR_H) },
        Font::ui(16.0 * s.0),
        if hot { ACCENT } else { TITLE_IDLE },
        Canvas::CENTER,
    );

    draw_caption(c, s, top, width, hover, pressed, zoomed);

    // 拖动中的标签：跟随鼠标、浮起、带阴影
    if let Some((di, drag_x)) = drag {
        if let Some(tab) = tabs.get(di) {
            let (left, tw) = span(s, drag_x, drag_x + w);
            let (y, th) = span(s, 1.0, TABBAR_H);
            c.fill_round(left + s.px(1.0), top + y + s.px(2.0), tw, th, s.px(8.0), gfx::rgb(0xD0, 0xD4, 0xDC));
            c.fill_round(left, top + y, tw, th, s.px(8.0), CHROME_BG);
            draw_tab_content(c, s, tab, left, top + y, tw, th, w, TITLE_ACTIVE, true, false);
        }
    }
}

/// 撕离跟随卡：上方是居中的标签头，下方是和 macOS 同尺寸的页面预览。
/// 快照尚未回来时保留灰色占位，拖动本身不被异步截图卡住。
pub fn render_tear_preview(
    c: &Canvas,
    s: Scale,
    tab: &TabView,
    preview: Option<&Image>,
    tab_width: f32,
) {
    const WIDTH: f32 = 240.0;
    const CARD_Y: f32 = TABBAR_H + 6.0;
    const CARD_H: f32 = 150.0;
    c.clear(gfx::rgb(0xF2, 0xF3, 0xF5));
    let w = tab_width.clamp(TAB_FLOOR, WIDTH);
    let left = (WIDTH - w) / 2.0;
    let (x, tw) = span(s, left, left + w);
    c.fill_round(x + s.px(1.0), s.px(2.0), tw, s.px(TABBAR_H), s.px(8.0), gfx::rgb(0xD0, 0xD4, 0xDC));
    c.fill_round(x, 0, tw, s.px(TABBAR_H), s.px(8.0), CHROME_BG);
    draw_tab_content(c, s, tab, x, 0, tw, s.px(TABBAR_H), w, TITLE_ACTIVE, true, false);

    let (card_w, card_h) = (s.px(WIDTH), s.px(CARD_H));
    let card_y = s.px(CARD_Y);
    c.fill_round(s.px(2.0), card_y + s.px(2.0), card_w - s.px(4.0), card_h - s.px(2.0), s.px(8.0), gfx::rgb(0xD0, 0xD4, 0xDC));
    c.fill_round(0, card_y, card_w, card_h, s.px(8.0), CHROME_BG);
    let inner = RECT {
        left: s.px(3.0),
        top: card_y + s.px(3.0),
        right: card_w - s.px(3.0),
        bottom: card_y + card_h - s.px(3.0),
    };
    c.fill_round(inner.left, inner.top, inner.right - inner.left, inner.bottom - inner.top, s.px(5.0), gfx::rgb(0xEE, 0xEF, 0xF1));
    if let Some(image) = preview {
        c.image(image, inner);
    }
    c.stroke_round(0, card_y, card_w, card_h, s.px(8.0), gfx::rgb(0xCC, 0xCC, 0xCC));
}

/// 一个站点的图标，以 (cx, cy) 为中心、边长 size 的方框里（设备像素）。
/// 没有图标（还没取到、或者站点没有）画地球。标签栏和历史列表共用
pub fn draw_site_icon(c: &Canvas, icon: Option<&Image>, cx: f32, cy: f32, size: f32) {
    match icon {
        Some(img) => {
            let half = (size / 2.0).round() as i32;
            let (cx, cy) = (cx.round() as i32, cy.round() as i32);
            c.image(img, RECT { left: cx - half, top: cy - half, right: cx + half, bottom: cy + half });
        }
        None => c.icon(glyph::GLOBE, cx, cy, size, gfx::rgb(0x5F, 0x63, 0x68)),
    }
}

fn draw_caption(
    c: &Canvas,
    s: Scale,
    top: i32,
    width: f32,
    hover: Target,
    pressed: Target,
    zoomed: bool,
) {
    let start = caption_start(width);
    let bar = top + s.px(TABBAR_H);
    for k in 0..3 {
        let (left, cw) = span(s, start + k as f32 * CAPTION_W, start + (k + 1) as f32 * CAPTION_W);
        let (this, glyph, is_close) = match k {
            0 => (Target::Minimize, glyph::MINIMIZE, false),
            1 => (Target::Maximize, if zoomed { glyph::RESTORE } else { glyph::MAXIMIZE }, false),
            _ => (Target::CloseWindow, glyph::CLOSE_WINDOW, true),
        };
        let down = pressed == this;
        let hot = hover == this;
        // 关闭按钮悬停是红底白叉；其余两个是浅灰底
        let red = is_close && (down || hot);
        let bg = if red {
            if down { CLOSE_DOWN } else { CLOSE_HOVER }
        } else if down {
            CAPTION_DOWN
        } else {
            CAPTION_HOVER
        };
        if down || hot {
            c.fill_at(left, top, cw, bar - top, bg);
        }
        c.icon(glyph, (left + cw / 2) as f32, (top + bar) as f32 / 2.0, 10.0 * s.0, if red { CHROME_BG } else { DARK });
    }
}

/// 页签里的图标、标题、关闭 ×。`x/top/w/h` 是页签在设备像素下的外框，`slot_w` 是槽位的逻辑宽度。
/// 窄标签（slot_w < TAB_ICON_ONLY）只画居中的图标；激活或悬停时图标位置换成关闭 ×（和 Chrome 一致）
#[allow(clippy::too_many_arguments)]
fn draw_tab_content(
    c: &Canvas,
    s: Scale,
    tab: &TabView,
    x: i32,
    top: i32,
    w: i32,
    h: i32,
    slot_w: f32,
    title_color: gfx::Color,
    active: bool,
    close_hot: bool,
) {
    let cy = top as f32 + h as f32 / 2.0;
    let icon = |c: &Canvas, cx: f32, size: f32| draw_site_icon(c, tab.icon, cx, cy, size);
    let close = |c: &Canvas, cx: f32, color: gfx::Color| {
        let half = s.px(CLOSE_W / 2.0);
        let cx = cx.round() as i32;
        c.text_in(
            "×",
            RECT { left: cx - half, top, right: cx + half, bottom: top + h },
            Font::ui(13.0 * s.0),
            color,
            Canvas::CENTER,
        );
    };

    if slot_w < TAB_ICON_ONLY {
        let cx = x as f32 + w as f32 / 2.0;
        if active || close_hot {
            close(c, cx, if close_hot { ACCENT } else { GRAY });
        } else {
            icon(c, cx, ICON_SIZE * s.0);
        }
        return;
    }

    // 图标永远占位：图标到达时标题左右不会跳
    icon(c, (x + s.px(TEXT_INSET + ICON_SIZE / 2.0)) as f32, ICON_SIZE * s.0);
    let title_offset = TEXT_INSET + ICON_SIZE + ICON_GAP;
    let font = Font::ui(12.0 * s.0);
    let shown = if tab.title.is_empty() { "新标签页" } else { tab.title };
    let max_w = (w - s.px(CLOSE_W + title_offset)).max(0) as f32;
    let text = c.ellipsis(shown, max_w, font);
    c.text_in(
        &text,
        RECT { left: x + s.px(title_offset), top, right: x + w - s.px(CLOSE_W), bottom: top + h },
        font,
        title_color,
        Canvas::LEFT,
    );
    close(c, x as f32 + w as f32 - s.px(CLOSE_W / 2.0) as f32, if close_hot { ACCENT } else { GRAY });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn active_tab_stands_out() {
        let (active, idle) = (shape(true), shape(false));
        // 激活页签更高、向两侧展开
        assert!(active.top < idle.top);
        assert!(active.inset < idle.inset);
        // 两种页签都延伸到标签栏底边，底边与工具栏相接
        assert_eq!(TABBAR_H - active.top, 33.0);
        assert_eq!(TABBAR_H - idle.top, 30.0);
        assert!(idle.radius * 2.0 <= TABBAR_H - idle.top);
        assert!(idle.inset * 2.0 < TAB_FLOOR);
        // 相邻非激活页签之间只留一点缝
        assert_eq!(idle.inset * 2.0, 2.0);
    }

    #[test]
    fn width_full_then_overflow() {
        // 可用 = 1200 - 8（左沿）- 36（「+」的位置）- 138（窗口按钮）= 1018
        assert!(approx(strip_width(1200.0), 1018.0));
        assert!(approx(tab_width(0, 1200.0), TAB_MAX));
        assert!(approx(tab_width(4, 1200.0), 200.0));
        assert!(approx(tab_width(5, 1200.0), 200.0));
        assert!(approx(tab_width(6, 1200.0), 1018.0 / 6.0));
        // 8 个还装得下；9 个起收纳：可见 8 个，宽度 123.75，滚动偏移恒为 0
        assert_eq!(visible_tabs(8, 1200.0), 8);
        assert_eq!(visible_tabs(9, 1200.0), 8);
        assert!(approx(tab_width(9, 1200.0), 123.75));
        assert_eq!(visible_tabs(25, 1200.0), 8);
        assert_eq!(max_scroll(25, 1200.0), 0.0);
    }

    #[test]
    fn tabs_never_reach_the_caption_buttons() {
        // 任何数量的标签、任何宽度，「+」都在窗口按钮左边，标签只画在标签区里
        for n in [1usize, 5, 12, 25, 40] {
            for total in [1200.0f32, 800.0, 420.0] {
                assert!(plus_x(n, total) + PLUS_W <= caption_start(total) + 1e-3, "n={n} total={total}");
                if let Some((cx, cw)) = chevron_rect(n, total) {
                    assert!(visible_tabs(n, total) < n, "n={n} total={total} 应收进 chevron");
                    assert!(approx(plus_x(n, total), cx + cw), "「+」紧跟 chevron");
                    let last = tab_left(visible_tabs(n, total) - 1, n, total, 0.0) + tab_width(n, total);
                    assert!(approx(last, cx), "最后一个可见标签右缘就是 chevron 左缘");
                } else {
                    assert!(TAB_START + content_width(n, total) <= plus_x(n, total) + 1e-3);
                }
            }
        }
    }

    #[test]
    fn overflow_is_left_anchored_and_scroll_free() {
        let (n, total) = (40, 1200.0);
        assert!(visible_tabs(n, total) < n);
        assert_eq!(max_scroll(n, total), 0.0);
        assert_eq!(ensure_visible(0, n, total, 300.0), 0.0);
        assert_eq!(ensure_visible(n - 1, n, total, 0.0), 0.0);
        assert_eq!(clamp_scroll(500.0, n, total), 0.0);
        // 可见窗恒从最左开始，隐藏标签不靠滚动显示
        assert_eq!(visible_tabs(n, total), 8);
        assert!(approx(tab_left(0, n, total, 0.0), TAB_START));
    }

    #[test]
    fn hit_single_tab() {
        // 左边距不算内容；其后是标签体 / 关闭 ×（末尾 22）/ "+"（标签后 36）/ 更右是空白
        assert_eq!(target_for(4.0, 10.0, 1, 1200.0, 0.0), Target::None);
        assert_eq!(target_for(TAB_START + 100.0, 20.0, 1, 1200.0, 0.0), Target::Tab(0));
        assert_eq!(target_for(TAB_START + 177.0, 20.0, 1, 1200.0, 0.0), Target::Tab(0));
        assert_eq!(target_for(TAB_START + 178.0, 20.0, 1, 1200.0, 0.0), Target::Close(0));
        assert_eq!(target_for(TAB_START + 199.0, 20.0, 1, 1200.0, 0.0), Target::Close(0));
        assert_eq!(target_for(TAB_START + 200.0, 20.0, 1, 1200.0, 0.0), Target::Plus);
        assert_eq!(target_for(TAB_START + 235.0, 20.0, 1, 1200.0, 0.0), Target::Plus);
        assert_eq!(target_for(TAB_START + 236.0, 20.0, 1, 1200.0, 0.0), Target::None);
        // 标签栏以下（工具栏）不算标签栏
        assert_eq!(target_for(TAB_START + 100.0, TABBAR_H, 1, 1200.0, 0.0), Target::None);
        // 一个标签都没有时「+」在最左边
        assert_eq!(target_for(TAB_START + 4.0, 10.0, 0, 1200.0, 0.0), Target::Plus);
    }

    #[test]
    fn hit_caption_buttons() {
        let start = caption_start(1200.0);
        assert!(approx(start, 1200.0 - 138.0));
        assert_eq!(target_for(start - 1.0, 10.0, 2, 1200.0, 0.0), Target::None);
        assert_eq!(target_for(start + 1.0, 10.0, 2, 1200.0, 0.0), Target::Minimize);
        assert_eq!(target_for(start + CAPTION_W + 1.0, 10.0, 2, 1200.0, 0.0), Target::Maximize);
        assert_eq!(target_for(start + CAPTION_W * 2.0 + 1.0, 10.0, 2, 1200.0, 0.0), Target::CloseWindow);
    }

    #[test]
    fn drop_targets_clamp_to_tabs() {
        // 3 个标签各 200 宽
        assert_eq!(drop_index(TAB_START + 10.0, 3, 1200.0, 0.0), 0);
        assert_eq!(drop_index(TAB_START + 250.0, 3, 1200.0, 0.0), 1);
        assert_eq!(drop_index(TAB_START + 450.0, 3, 1200.0, 0.0), 2);
        // 拖到 "+" 或更右：落在最后一个；拖到最左：第一个
        assert_eq!(drop_index(TAB_START + 900.0, 3, 1200.0, 0.0), 2);
        assert_eq!(drop_index(TAB_START - 5.0, 3, 1200.0, 0.0), 0);
        // 溢出后拖拽只落在可见槽位：最后可见的是第 7 个
        assert_eq!(drop_index(TAB_START + 900.0, 25, 1200.0, 0.0), 7);
    }

    #[test]
    fn hit_visible_hidden_tabs_and_chevron() {
        // 12 个起溢出：可见 8 个、每个 123.75 宽，关闭 × 仍在标签末尾
        let w = tab_width(12, 1200.0);
        assert!(w >= 120.0);
        assert_eq!(target_for(TAB_START + 3.0 * w + 1.0, 10.0, 12, 1200.0, 0.0), Target::Tab(3));
        assert_eq!(target_for(TAB_START + 4.0 * w - 21.0, 10.0, 12, 1200.0, 0.0), Target::Close(3));
        // 第 8 个起藏进菜单，不再命中标签体；这里已经落在 chevron 上
        assert_eq!(target_for(TAB_START + 8.0 * w + 1.0, 10.0, 12, 1200.0, 0.0), Target::Chevron);
        let (cx, cw) = chevron_rect(12, 1200.0).expect("溢出有 chevron");
        assert_eq!(target_for(cx + cw / 2.0, 10.0, 12, 1200.0, 0.0), Target::Chevron);
        assert_eq!(target_for(cx + cw + 2.0, 10.0, 12, 1200.0, 0.0), Target::Plus);
    }

    #[test]
    fn left_anchored_tabs_have_no_scroll_offset() {
        let (n, total) = (40, 1200.0);
        assert!(approx(tab_left(0, n, total, 0.0), TAB_START));
        assert_eq!(target_for(TAB_START + 20.0, 10.0, n, total, 0.0), Target::Tab(0));
        // 可见范围外是 chevron，不是被滚走的标签
        let (cx, _) = chevron_rect(n, total).expect("溢出");
        assert_eq!(target_for(cx - 1.0, 10.0, n, total, 0.0), Target::Close(7));
        assert!(approx(plus_x(n, total), cx + 28.0));
        assert_eq!(target_for(plus_x(n, total) + 2.0, 10.0, n, total, 0.0), Target::Plus);
    }
}

/// 离屏把标签栏画成 PNG——不创建窗口、不上屏，用来核对观感。
///   cargo test -p shell-windows -- --ignored render_preview --nocapture
/// 输出到临时目录的 lite-tabbar-preview.png。
#[cfg(test)]
mod preview {
    use super::*;
    use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

    #[test]
    #[ignore]
    fn render_preview_png() {
        use crate::toolbar::{self, Hit, State, Tool};
        crate::gfx::startup();

        /// 一个场景 = 标签栏 + 工具栏，top 是它在画布上的纵向位置
        fn scene(
            c: &Canvas,
            top: i32,
            w: i32,
            tabs: &[TabView],
            current: usize,
            hover: Target,
            drag: Option<(usize, f32)>,
            scroll: f32,
            zoomed: bool,
            st: &State,
            tool_hover: Hit,
        ) {
            render(c, Scale(1.0), top, tabs, current, hover, Target::None, drag, scroll, w as f32, zoomed);
            toolbar::render(c, Scale(1.0), top + 36, w as f32, st, tool_hover, Hit::None);
        }

        // 每个场景 84 高：标签栏 36 + 工具栏 40 + 8 像素页面留白
        let (w, row): (i32, i32) = (1143, 84);
        let titles: [&[&str]; 5] = [
            &["新标签页", "新标签页", "新标签页"],
            &["新标签页", "新标签页", "新标签页"],
            &[],
            &[
                "洛谷", "GitHub", "Example Domain — IANA", "百度一下，你就知道",
                "新标签页", "在线判题", "文档", "设置",
            ],
            &["洛谷", "GitHub", "Example Domain", "新标签页"],
        ];
        // (当前标签, 标签栏上悬停的目标, 拖动中的标签)
        let scenes: [(usize, Target, Option<(usize, f32)>); 5] = [
            (1, Target::None, None),
            (1, Target::Tab(2), None),
            (0, Target::None, None),
            (4, Target::Close(6), None),
            (1, Target::None, Some((1, TAB_START + 1.6 * 200.0))),
        ];
        // (能否后退, 能否前进, 在加载, 已收藏, 工具栏上悬停的按钮)
        let tools: [(bool, bool, bool, bool, Hit); 5] = [
            (false, false, false, false, Hit::None),
            (true, true, false, false, Hit::Tool(Tool::Forward)),
            (false, false, false, false, Hit::Tool(Tool::Reload)),
            (true, false, true, true, Hit::Tool(Tool::Star)),
            (true, false, false, false, Hit::None),
        ];

        let height = row * (titles.len() as i32 + 2);
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, height).expect("离屏画布");
        unsafe { ReleaseDC(None, screen) };
        c.clear(CHROME_BG);
        // 第 3、4 个场景里的标签带网站图标（纯色方块，不联网、不读盘）：
        // 洛谷、GitHub、Example Domain、百度
        let icons = crate::favicon::testing::preview_icons(&[
            ("https://www.luogu.com.cn", [0x00, 0x9F, 0xFF]),
            ("https://github.com", [0x24, 0x29, 0x2E]),
            ("https://www.iana.org", [0x00, 0x36, 0x88]),
            ("https://www.baidu.com", [0x29, 0x32, 0xE1]),
        ]);
        for (i, ((titles, (current, hover, drag)), (back, forward, loading, starred, tool_hover))) in
            titles.iter().zip(scenes).zip(tools).enumerate()
        {
            let top = i as i32 * row;
            // 这个场景里哪些标签有图标（对应上面的图标顺序；usize::MAX = 没有图标）
            let with_icon: [usize; 4] = match i {
                3 => [0, 1, 2, 3],
                4 => [0, 1, 2, usize::MAX],
                _ => [usize::MAX; 4],
            };
            let tabs: Vec<TabView> = titles
                .iter()
                .enumerate()
                .map(|(k, t)| TabView {
                    title: t,
                    icon: with_icon
                        .get(k)
                        .filter(|k| **k != usize::MAX)
                        .and_then(|k| icons[*k].as_ref())
                        .map(|icon| icon.image()),
                })
                .collect();
            // 第一个场景地址栏有焦点（白底蓝边）；没有标签的那个地址栏是空的（画提示）
            let focused = i == 0;
            let st = State {
                can_back: back,
                can_forward: forward,
                loading,
                starred,
                address_focused: focused,
                placeholder: titles.is_empty() && !focused,
                download_fraction: None,
            };
            scene(&c, top, w, &tabs, current, hover, drag, 0.0, false, &st, tool_hover);
            c.hline(0, top + row - 1, w, gfx::rgb(0xD9, 0xD9, 0xD9));
        }

        let plain = State {
            can_back: true,
            can_forward: false,
            loading: false,
            starred: false,
            address_focused: false,
            placeholder: false,
            // 顺便看看下载按钮的进度环
            download_fraction: Some(0.4),
        };
        // 窄标签：25 个，最后一个激活，鼠标悬在其中一个上，窗口最大化。每三个里一个有图标
        let narrow: Vec<String> = (0..25).map(|i| format!("标签 {i}")).collect();
        let top = titles.len() as i32 * row;
        let tabs: Vec<TabView> = narrow
            .iter()
            .enumerate()
            .map(|(i, t)| TabView {
                title: t,
                icon: (i % 3 == 0).then(|| icons[1].as_ref()).flatten().map(|icon| icon.image()),
            })
            .collect();
        scene(&c, top, w, &tabs, 24, Target::Tab(7), None, 0.0, true, &plain, Hit::None);
        c.hline(0, top + row - 1, w, gfx::rgb(0xD9, 0xD9, 0xD9));
        // 滚动：40 个标签，滚到让最后一个可见
        let many: Vec<String> = (0..40).map(|i| format!("标签 {i}")).collect();
        let top = top + row;
        let tabs: Vec<TabView> = many.iter().map(|t| TabView { title: t, icon: None }).collect();
        let scroll = ensure_visible(39, 40, w as f32, 0.0);
        scene(&c, top, w, &tabs, 39, Target::None, None, scroll, false, &plain, Hit::None);

        let path = std::env::temp_dir().join("lite-chrome-preview.png");
        let saved = c.save_png(&path.to_string_lossy());
        assert!(saved, "写预览图失败");
        eprintln!("预览图: {}", path.display());
    }
}
