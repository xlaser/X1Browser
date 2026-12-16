//! 拖宽抽屉时的示意，两个壳共用这一份规则。
//!
//! 拖的过程中不重排抽屉和页面：页面引擎跟不上鼠标，边缘会拖出一串影子；抽屉里的列表每帧重排也晃眼。
//! 只用一块半透明的色块指出变化的是哪一条，松手才真的改宽度、重画一次：
//! - 往左拖是拉宽：多出来的那条（在抽屉左边、页面上）盖半透明的蓝色；
//! - 往右拖是变窄：要去掉的那条（抽屉最左边的一段）盖半透明的红色；
//! - 宽度没变：什么都不盖。
//! 色块靠目标边缘的那一侧画一条实线，指明抽屉的左缘会落在哪儿

/// 一块矩形（逻辑像素，相对窗口客户区）：左缘、顶边、宽、高
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Strip {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// 蒙版盖的是哪一条
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mask {
    /// 拉宽：抽屉左边多出来的那条
    Widen,
    /// 变窄：抽屉最左边要去掉的那条
    Narrow,
}

impl Mask {
    /// 蒙版的颜色（0xAARRGGBB，按全不透明给；半透明由壳按 [`ALPHA`] 去调）
    pub fn color(self) -> u32 {
        match self {
            Mask::Widen => 0xFF1A_73E8,
            Mask::Narrow => 0xFFD9_3025,
        }
    }

    /// 实线画在色块的左缘上（拉宽时目标左缘就是色块的左缘）；否则在右缘上
    pub fn edge_on_left(self) -> bool {
        matches!(self, Mask::Widen)
    }
}

/// 蒙版的不透明度（0..255）
pub const ALPHA: u8 = 0x59;
/// 实线的宽度（逻辑像素）
pub const EDGE: f32 = 2.0;

/// 拖宽中的蒙版。抽屉贴着窗口右沿，此刻的左缘在 `left`、顶边 `top`、高 `height`（逻辑像素）；
/// 宽度要从 `start_w` 变成 `target_w`。宽度没变返回 None
pub fn mask(left: f32, top: f32, height: f32, start_w: f32, target_w: f32) -> Option<(Strip, Mask)> {
    let delta = target_w - start_w;
    if delta.abs() < 0.5 {
        return None;
    }
    if delta > 0.0 {
        // 拉宽：多出来的条从目标左缘到现在的左缘
        Some((Strip { x: left - delta, y: top, w: delta, h: height }, Mask::Widen))
    } else {
        // 变窄：要去掉的条是抽屉最左边的一段，右端就是目标左缘
        Some((Strip { x: left, y: top, w: -delta, h: height }, Mask::Narrow))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widening_tints_the_strip_the_drawer_will_gain_and_narrowing_the_one_it_will_lose() {
        // 抽屉左缘在 1000、宽 440
        let (strip, kind) = mask(1000.0, 80.0, 900.0, 440.0, 500.0).expect("拉宽");
        assert_eq!(kind, Mask::Widen);
        // 多出来的 60 在抽屉左边（页面上）
        assert_eq!(strip, Strip { x: 940.0, y: 80.0, w: 60.0, h: 900.0 });
        assert!(kind.edge_on_left(), "实线在左缘：那是抽屉左缘要去的地方");

        let (strip, kind) = mask(1000.0, 80.0, 900.0, 440.0, 400.0).expect("变窄");
        assert_eq!(kind, Mask::Narrow);
        // 要去掉的 40 是抽屉最左边的一段
        assert_eq!(strip, Strip { x: 1000.0, y: 80.0, w: 40.0, h: 900.0 });
        assert!(!kind.edge_on_left(), "实线在右缘");
    }

    #[test]
    fn an_unchanged_width_shows_nothing() {
        assert!(mask(1000.0, 80.0, 900.0, 440.0, 440.0).is_none());
        // 差不到半个像素也算没变
        assert!(mask(1000.0, 80.0, 900.0, 440.0, 440.4).is_none());
    }

    #[test]
    fn the_two_masks_have_distinct_colors() {
        assert_ne!(Mask::Widen.color(), Mask::Narrow.color());
        assert_eq!(Mask::Widen.color() >> 24, 0xFF);
        assert_eq!(Mask::Narrow.color() >> 24, 0xFF);
        assert!((0..=255).contains(&ALPHA));
    }
}
