//! 竖向滚动：抽屉里的列表（历史、收藏、下载）共用的滚动状态和叠加式滚动条。
//! 滚轮滚动、按住滑块拖；内容放得下的时候没有滚动条，滚轮也不动。

use crate::drawer::{Msg, Rect};
use crate::gfx;

/// 滚动条的宽度和它离列表右边缘的距离（逻辑像素）
const BAR_W: f32 = 6.0;
const BAR_RIGHT: f32 = 3.0;
/// 滑块两端离列表上下的距离
const BAR_INSET: f32 = 2.0;
/// 滑块最短多长：内容再长，也得留得出能按住的一小段
const MIN_THUMB: f32 = 28.0;
/// 滚轮一格滚多远（逻辑像素）
const WHEEL_STEP: f32 = 60.0;

/// 一个列表的滚动状态
#[derive(Default)]
pub struct Scroll {
    /// 内容顶部被卷上去的距离（逻辑像素）
    offset: f32,
    /// 正在拖滑块时：按下那一刻滑块中心离鼠标多远
    grab: Option<f32>,
}

/// 滑块的长度和在轨道里的位置
fn thumb_geometry(view_h: f32, content_h: f32, offset: f32) -> Option<(f32, f32)> {
    let max = Scroll::max(view_h, content_h);
    if max <= 0.0 {
        return None;
    }
    let track = view_h - BAR_INSET * 2.0;
    let len = (track * view_h / content_h).max(MIN_THUMB).min(track);
    // 滑块走完轨道剩余的那一段，对应偏移走满
    let pos = if track > len { (track - len) * (offset / max) } else { 0.0 };
    Some((len, pos))
}

impl Scroll {
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// 最多能卷多远：内容比可视区高出的那一段
    pub fn max(view_h: f32, content_h: f32) -> f32 {
        (content_h - view_h).max(0.0)
    }

    /// 卷到 `offset`（越界会收回来）。返回偏移有没有变
    pub fn jump(&mut self, offset: f32, view_h: f32, content_h: f32) -> bool {
        let next = offset.clamp(0.0, Self::max(view_h, content_h));
        let changed = next != self.offset;
        self.offset = next;
        changed
    }

    /// 内容或可视区的大小变了：把偏移收进范围。返回偏移有没有变
    pub fn clamp(&mut self, view_h: f32, content_h: f32) -> bool {
        self.jump(self.offset, view_h, content_h)
    }

    /// 回到顶部。返回偏移有没有变
    pub fn to_top(&mut self) -> bool {
        self.jump(0.0, 0.0, f32::INFINITY)
    }

    /// 滚轮：向上为正。返回有没有动
    pub fn wheel(&mut self, notches: f32, view_h: f32, content_h: f32) -> bool {
        self.jump(self.offset - notches * WHEEL_STEP, view_h, content_h)
    }

    /// 滑块的矩形；内容放得下时没有滑块
    pub fn thumb(view: Rect, content_h: f32, offset: f32) -> Option<Rect> {
        let (vx, vy, vw, vh) = view;
        let (len, pos) = thumb_geometry(vh, content_h, offset)?;
        Some((vx + vw - BAR_RIGHT - BAR_W, vy + BAR_INSET + pos, BAR_W, len))
    }

    /// 滑块该画成什么颜色：按着的时候深一点
    pub fn thumb_color(&self) -> gfx::Color {
        if self.grab.is_some() {
            gfx::argb(0x80, 0, 0, 0)
        } else {
            gfx::argb(0x40, 0, 0, 0)
        }
    }

    /// 滑块圆头的半径（逻辑像素）
    pub const THUMB_RADIUS: f32 = BAR_W / 2.0;

    /// 鼠标事件，(x, y) 和 `view` 用同一个坐标系。
    /// Down：按在滑块上就开始拖，返回 true（这一下归滚动条管，调用方要捕获鼠标）；
    /// Move / Up / Cancel：只在拖着的时候有反应。返回状态有没有变
    pub fn mouse(&mut self, msg: Msg, x: f32, y: f32, view: Rect, content_h: f32) -> bool {
        match msg {
            Msg::Down => {
                let Some(t) = Self::thumb(view, content_h, self.offset) else { return false };
                // 滑块两侧各让出 3 像素：6 像素宽不好按
                let hit = x >= t.0 - 3.0 && x < t.0 + t.2 + 3.0 && y >= t.1 && y < t.1 + t.3;
                if hit {
                    self.grab = Some(y - (t.1 + t.3 / 2.0));
                }
                hit
            }
            Msg::Move => {
                let Some(grab) = self.grab else { return false };
                let (_, vy, _, vh) = view;
                let Some((len, _)) = thumb_geometry(vh, content_h, self.offset) else { return false };
                let track = vh - BAR_INSET * 2.0;
                // 滑块中心在轨道里走到哪儿，偏移就是最大偏移的同一个比例
                let t = if track > len {
                    (((y - grab) - vy - BAR_INSET - len / 2.0) / (track - len)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.jump(t * Self::max(vh, content_h), vh, content_h)
            }
            Msg::Up | Msg::Cancel => {
                let was = self.grab.is_some();
                self.grab = None;
                was
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_stays_inside_the_content() {
        let mut s = Scroll::default();
        // 内容放得下：滚不动
        assert!(!s.wheel(-3.0, 400.0, 300.0));
        assert_eq!(s.offset(), 0.0);
        // 往回卷不出头：已经在顶上了，再卷也不算动
        assert!(!s.jump(-50.0, 400.0, 1000.0));
        assert_eq!(s.offset(), 0.0);
        assert!(s.jump(9999.0, 400.0, 1000.0));
        assert_eq!(s.offset(), 600.0);
        // 内容变短了：偏移收回来
        assert!(s.clamp(400.0, 500.0));
        assert_eq!(s.offset(), 100.0);
        assert!(!s.clamp(400.0, 500.0));
        // 一格 60
        assert!(s.wheel(-2.0, 400.0, 1000.0));
        assert_eq!(s.offset(), 220.0);
        assert!(s.wheel(10.0, 400.0, 1000.0));
        assert_eq!(s.offset(), 0.0);
    }

    #[test]
    fn thumb_shrinks_with_the_content_and_stays_in_the_track() {
        // 没有滚动条
        assert!(Scroll::thumb((0.0, 0.0, 400.0, 400.0), 300.0, 0.0).is_none());
        let view = (10.0, 100.0, 400.0, 400.0);
        let (x, y, w, len) = Scroll::thumb(view, 800.0, 0.0).unwrap();
        // 贴右缘、离上下各 2；内容是可视区的两倍长，滑块就是轨道的一半
        assert_eq!((x, w), (10.0 + 400.0 - 3.0 - 6.0, 6.0));
        assert_eq!((y, len), (102.0, 198.0));
        // 卷到底：滑块落在轨道末端
        let (_, y2, _, _) = Scroll::thumb(view, 800.0, 400.0).unwrap();
        assert!((y2 + len - (100.0 + 400.0 - 2.0)).abs() < 0.001, "{y2}");
        // 内容特别长：滑块不会缩到按不住
        let (_, _, _, short) = Scroll::thumb(view, 80_000.0, 0.0).unwrap();
        assert_eq!(short, MIN_THUMB);
    }

    #[test]
    fn dragging_the_thumb_scrolls_and_releases() {
        let view = (0.0, 0.0, 400.0, 400.0);
        let mut s = Scroll::default();
        let (x, y, _, len) = Scroll::thumb(view, 800.0, 0.0).unwrap();
        // 按在滑块中心
        assert!(s.mouse(Msg::Down, x + 3.0, y + len / 2.0, view, 800.0));
        // 拖到轨道下端：卷到底
        assert!(s.mouse(Msg::Move, x + 3.0, 399.0 - len / 2.0, view, 800.0));
        assert_eq!(s.offset(), 400.0);
        assert!(s.mouse(Msg::Up, 0.0, 0.0, view, 800.0));
        // 松开之后移动不再带动
        assert!(!s.mouse(Msg::Move, x + 3.0, 50.0, view, 800.0));
        assert_eq!(s.offset(), 400.0);
        // 按在轨道空白处（滑块外面）不算
        let mut s = Scroll::default();
        assert!(!s.mouse(Msg::Down, x + 3.0, 390.0, view, 800.0));
    }
}
