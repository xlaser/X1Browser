//! 工具栏：后退 / 前进 / 刷新（加载中变成停止）、地址栏，右侧历史 / 收藏 / 下载 / 状态 / 设置。
//! 几何沿用 macOS 版（按钮 32×28，在标签栏下方 6 处；地址栏从 120 到距右沿 196）。
//! 观感按 Windows 的习惯：按钮悬停有浅色圆角底，地址栏是药丸形。
//! 地址栏的输入控件由 address.rs 建，这里只画它的底板和内容为空时的提示。

use crate::gfx::{self, Canvas, Font};
use crate::tabbar::{ACCENT, CHROME_BG, TAB_HOVER};
use crate::win::Scale;
use windows::Win32::Foundation::RECT;

pub const TOOLBAR_H: f32 = 40.0;
pub const BTN_W: f32 = 32.0;
pub const BTN_H: f32 = 28.0;
/// 按钮顶边相对工具栏顶边
const BTN_Y: f32 = 6.0;
/// 地址栏左边缘（后退 / 前进 / 刷新之后）
const ADDRESS_X: f32 = 120.0;
/// 地址栏右边缘到窗口右沿：右边五个按钮 + 右边距
const ADDRESS_RIGHT: f32 = 196.0;
/// 地址栏最窄有多宽（窗口再窄也保住）
const ADDRESS_MIN_W: f32 = 80.0;
/// 文字离药丸两端的距离
const ADDRESS_INSET: f32 = 14.0;
/// 地址栏没有内容时的提示
pub const PLACEHOLDER: &str = "输入网址或搜索词，回车打开";

const ICON: gfx::Color = gfx::rgb(0x44, 0x47, 0x46);
/// 不可用的按钮（没有可后退的页面时）
const ICON_OFF: gfx::Color = gfx::rgb(0xC2, 0xC5, 0xC9);
const PRESSED: gfx::Color = gfx::rgb(0xDA, 0xDD, 0xE4);
/// 没聚焦时的地址栏底色（输入控件自己的背景也刷成这个颜色，见 address.rs）
pub const FIELD_BG: gfx::Color = gfx::rgb(0xF1, 0xF3, 0xF4);
const PLACEHOLDER_COLOR: gfx::Color = gfx::rgb(0x86, 0x8B, 0x90);

/// 图标字形（与 tabbar::glyph 同一套字体）
pub mod icon {
    pub const BACK: u32 = 0xE72B;
    pub const FORWARD: u32 = 0xE72A;
    pub const REFRESH: u32 = 0xE72C;
    /// 加载中：停止
    pub const STOP: u32 = 0xE711;
    pub const STAR: u32 = 0xE734;
    pub const STAR_FILL: u32 = 0xE735;
    pub const HISTORY: u32 = 0xE81C;
    pub const DOWNLOAD: u32 = 0xE896;
    pub const SETTINGS: u32 = 0xE713;
    /// 速度表（状态面板）
    pub const GAUGE: u32 = 0xEC4A;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Back,
    Forward,
    Reload,
    History,
    Star,
    Download,
    Stats,
    Gear,
}

const ALL: [Tool; 8] = [
    Tool::Back,
    Tool::Forward,
    Tool::Reload,
    Tool::History,
    Tool::Star,
    Tool::Download,
    Tool::Stats,
    Tool::Gear,
];

impl Tool {
    /// 按钮左上角（逻辑像素，相对工具栏）
    pub fn origin(self, width: f32) -> (f32, f32) {
        // 左边三个从左沿排，右边五个按「离右沿多远」定位
        let x = match self {
            Tool::Back => 8.0,
            Tool::Forward => 44.0,
            Tool::Reload => 80.0,
            Tool::History => width - 188.0,
            Tool::Star => width - 152.0,
            Tool::Download => width - 116.0,
            Tool::Stats => width - 80.0,
            Tool::Gear => width - 44.0,
        };
        (x, BTN_Y)
    }

    fn enabled(self, st: &State) -> bool {
        match self {
            Tool::Back => st.can_back,
            Tool::Forward => st.can_forward,
            _ => true,
        }
    }
}

/// 鼠标在工具栏的哪儿
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    None,
    Tool(Tool),
    Address,
}

/// 画工具栏要用的状态
pub struct State {
    pub can_back: bool,
    pub can_forward: bool,
    pub loading: bool,
    pub starred: bool,
    pub address_focused: bool,
    /// 地址栏没有内容：底板上画提示
    pub placeholder: bool,
    /// 进行中下载的总进度（0..1）。有下载时下载按钮外圈画一圈进度环；没有是 None
    pub download_fraction: Option<f64>,
}

/// 地址栏底板（逻辑像素，相对工具栏）：x, y, 宽, 高
pub fn address_rect(width: f32) -> (f32, f32, f32, f32) {
    let w = (width - ADDRESS_X - ADDRESS_RIGHT).max(ADDRESS_MIN_W);
    (ADDRESS_X, BTN_Y, w, BTN_H)
}

/// 地址栏输入控件的矩形（比底板两端各缩进一些）
pub fn address_edit_rect(width: f32) -> (f32, f32, f32, f32) {
    let (x, y, w, h) = address_rect(width);
    (x + ADDRESS_INSET, y, w - ADDRESS_INSET * 2.0, h)
}

/// 点 (x, y)（逻辑像素，相对工具栏左上角）落在什么上
pub fn hit(x: f32, y: f32, width: f32) -> Hit {
    for tool in ALL {
        let (tx, ty) = tool.origin(width);
        if x >= tx && x < tx + BTN_W && y >= ty && y < ty + BTN_H {
            return Hit::Tool(tool);
        }
    }
    let (ax, ay, aw, ah) = address_rect(width);
    if x >= ax && x < ax + aw && y >= ay && y < ay + ah {
        Hit::Address
    } else {
        Hit::None
    }
}

/// 工具栏的绘制。`top` 是工具栏在画布上的纵向位置；hover / pressed 是当前悬停、按下的目标
pub fn render(
    c: &Canvas,
    s: Scale,
    top: i32,
    width: f32,
    st: &State,
    hover: Hit,
    pressed: Hit,
) {
    for tool in ALL {
        let (tx, ty) = tool.origin(width);
        let on = tool.enabled(st);
        let hot = on && hover == Hit::Tool(tool);
        let down = on && pressed == Hit::Tool(tool);
        let (gx, gw) = crate::win::span(s, tx, tx + BTN_W);
        let (gy, gh) = crate::win::span(s, ty, ty + BTN_H);
        if down {
            c.fill_round(gx, top + gy, gw, gh, s.px(4.0), PRESSED);
        } else if hot {
            c.fill_round(gx, top + gy, gw, gh, s.px(4.0), TAB_HOVER);
        }
        let (glyph, color) = match tool {
            Tool::Back => (icon::BACK, ICON),
            Tool::Forward => (icon::FORWARD, ICON),
            Tool::Reload => (if st.loading { icon::STOP } else { icon::REFRESH }, ICON),
            Tool::History => (icon::HISTORY, ICON),
            Tool::Star => {
                if st.starred {
                    (icon::STAR_FILL, ACCENT)
                } else {
                    (icon::STAR, ICON)
                }
            }
            Tool::Download => (icon::DOWNLOAD, ICON),
            Tool::Stats => (icon::GAUGE, ICON),
            Tool::Gear => (icon::SETTINGS, ICON),
        };
        c.icon(
            glyph,
            (gx + gw / 2) as f32,
            (top + gy + gh / 2) as f32,
            16.0 * s.0,
            if on { color } else { ICON_OFF },
        );
        // 下载按钮：有下载在进行时外圈画进度环，从顶上开始顺时针走
        if tool == Tool::Download {
            if let Some(f) = st.download_fraction {
                let (cx, cy) = ((gx + gw / 2) as f32, (top + gy + gh / 2) as f32);
                c.stroke_arc(cx, cy, 12.5 * s.0, 270.0, 360.0 * f.clamp(0.0, 1.0) as f32, 2.0 * s.0, ACCENT);
            }
        }
    }

    // 地址栏底板：没聚焦是浅灰药丸，聚焦后变白并描一圈蓝边
    let (x, y, w, h) = address_rect(width);
    let (ax, aw) = crate::win::span(s, x, x + w);
    let (ay, ah) = crate::win::span(s, y, y + h);
    let radius = s.px(h / 2.0);
    c.fill_round(
        ax,
        top + ay,
        aw,
        ah,
        radius,
        if st.address_focused { CHROME_BG } else { FIELD_BG },
    );
    if st.address_focused {
        c.stroke_round(ax, top + ay, aw, ah, radius, ACCENT);
    }
    if st.placeholder {
        let (ex, _, ew, _) = address_edit_rect(width);
        let (left, right) = (ax + s.px(ex - x), ax + s.px(ex - x + ew));
        c.text_in(
            PLACEHOLDER,
            RECT { left, top: top + ay, right, bottom: top + ay + ah },
            Font::ui(13.0 * s.0),
            PLACEHOLDER_COLOR,
            Canvas::LEFT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_match_the_mac_layout() {
        // 左边三个按钮与地址栏起点
        assert_eq!(Tool::Back.origin(1200.0), (8.0, 6.0));
        assert_eq!(Tool::Forward.origin(1200.0), (44.0, 6.0));
        assert_eq!(Tool::Reload.origin(1200.0), (80.0, 6.0));
        // 地址栏：120 起，宽 = 总宽 − 316
        let (x, y, w, h) = address_rect(1200.0);
        assert_eq!((x, y, w, h), (120.0, 6.0, 884.0, 28.0));
        // 右边五个按钮，从右往左：设置 44、状态 80、下载 116、收藏 152、历史 188
        let right = |t: Tool| t.origin(1200.0).0;
        assert_eq!(right(Tool::Gear), 1156.0);
        assert_eq!(right(Tool::Stats), 1120.0);
        assert_eq!(right(Tool::Download), 1084.0);
        assert_eq!(right(Tool::Star), 1048.0);
        assert_eq!(right(Tool::History), 1012.0);
        // 地址栏右沿在历史按钮左边，中间留 8
        assert_eq!(x + w, 1004.0);
        assert!(x + w < right(Tool::History));
    }

    #[test]
    fn hits_follow_the_rects() {
        let hit_at = |x: f32, y: f32| hit(x, y, 1200.0);
        assert_eq!(hit_at(20.0, 20.0), Hit::Tool(Tool::Back));
        assert_eq!(hit_at(95.0, 19.0), Hit::Tool(Tool::Reload));
        assert_eq!(hit_at(300.0, 20.0), Hit::Address);
        assert_eq!(hit_at(1003.0, 33.9), Hit::Address);
        // 按钮之间的缝、工具栏上下留白不算
        assert_eq!(hit_at(40.0, 20.0), Hit::None);
        assert_eq!(hit_at(20.0, 5.0), Hit::None);
        assert_eq!(hit_at(20.0, 34.0), Hit::None);
        assert_eq!(hit_at(1160.0, 20.0), Hit::Tool(Tool::Gear));
        assert_eq!(hit_at(1030.0, 20.0), Hit::Tool(Tool::History));
        assert_eq!(hit_at(1050.0, 20.0), Hit::Tool(Tool::Star));
        // 窗口很窄时右边的按钮会挤到地址栏上：按钮先判定，按钮之间的缝才是地址栏
        assert_eq!(hit(130.0, 20.0, 300.0), Hit::Tool(Tool::History));
        assert_eq!(hit(182.0, 20.0, 300.0), Hit::Address);
    }
}
