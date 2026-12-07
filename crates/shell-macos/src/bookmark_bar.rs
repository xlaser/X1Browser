//! 收藏栏的排版（纯函数）：每个收藏一个「图标 + 文字」按钮，从左往右排，
//! 放不下的收进右端的「»」按钮；全部放得下时不显示「»」。

use objc2_foundation::{NSPoint, NSRect};

/// 第一个按钮的左缘
pub const START_X: f64 = 8.0;
/// 按钮之间的间距（「»」与它左边的按钮之间也是它）。比图标到标题的距离大，
/// 图标才明显是跟着右边这个标题的
pub const GAP: f64 = 12.0;
/// 按钮内留白。无边框系统按钮在「图标在左」时图标贴着按钮左缘、标题在余下的宽度里居中，
/// 所以这份留白会平分到标题两侧
pub const PAD_X: f64 = 10.0;
/// 单个按钮的最大宽度（更长的标题由系统按钮自己截断）
pub const MAX_W: f64 = 240.0;
/// 「»」按钮的宽度
pub const OVERFLOW_W: f64 = 28.0;
/// 「»」按钮右缘到收藏栏右缘的距离
pub const OVERFLOW_RIGHT: f64 = 8.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// 放得下的按钮：(收藏序号, 左缘)
    pub visible: Vec<(usize, f64)>,
    /// 「»」按钮的左缘；全部放得下或极窄降级为空布局时为 None
    pub overflow_x: Option<f64>,
}

/// 按钮宽度：内容（图标 + 文字）的宽度加留白，最宽 MAX_W
pub fn button_width(content_w: f64) -> f64 {
    (content_w.ceil() + PAD_X).min(MAX_W)
}

/// 能完整放下「»」的最小栏宽；更窄时不显示任何按钮，避免按钮自身越界。
const MIN_BAR_W: f64 = OVERFLOW_W;

/// 「»」按钮的左缘
fn more_x(bar_w: f64) -> f64 {
    (bar_w - OVERFLOW_RIGHT - OVERFLOW_W).max(0.0)
}

/// 从左往右排，右缘不超过 `limit` 的按钮：(收藏序号, 左缘)
fn fit(widths: &[f64], limit: f64) -> Vec<(usize, f64)> {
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
pub fn layout(widths: &[f64], bar_w: f64) -> Layout {
    if widths.is_empty() || bar_w < MIN_BAR_W {
        return Layout {
            visible: Vec::new(),
            overflow_x: None,
        };
    }
    let right = bar_w - START_X;
    let total = START_X + widths.iter().sum::<f64>() + GAP * widths.len().saturating_sub(1) as f64;
    if total <= right + 0.001 {
        return Layout {
            visible: fit(widths, right),
            overflow_x: None,
        };
    }
    let overflow_x = more_x(bar_w);
    Layout {
        visible: fit(widths, overflow_x - GAP),
        overflow_x: Some(overflow_x),
    }
}

/// 「»」菜单的弹出位置（按钮坐标系）：菜单左上角贴着按钮的左下角，往下展开。
/// 按钮的坐标系翻转与否，左下角的纵坐标不一样。
pub fn menu_anchor(bounds: NSRect, flipped: bool) -> NSPoint {
    let bottom = if flipped {
        bounds.origin.y + bounds.size.height
    } else {
        bounds.origin.y
    };
    NSPoint::new(bounds.origin.x, bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSSize;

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
    fn menu_anchor_is_the_bottom_left_corner() {
        let bounds = NSRect::new(NSPoint::new(3.0, 5.0), NSSize::new(28.0, 24.0));
        // 翻转坐标（原点在左上）：下缘的 y 最大
        assert_eq!(menu_anchor(bounds, true), NSPoint::new(3.0, 29.0));
        // 普通坐标（原点在左下）：下缘的 y 最小
        assert_eq!(menu_anchor(bounds, false), NSPoint::new(3.0, 5.0));
    }

    #[test]
    fn button_width_is_content_plus_padding_capped() {
        assert_eq!(button_width(61.3), 72.0);
        assert_eq!(button_width(400.0), 240.0);
    }
}
