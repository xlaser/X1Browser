//! 标签条的跨平台布局算法：装得下就均分，装不下时左锚定可见标签，
//! 其余收进 chevron 菜单。只算几何，不依赖任何窗口系统。

/// 一组标签栏尺寸（逻辑像素）。两端保持一致，修改时一起改
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub start: f64,
    pub min_width: f64,
    pub max_width: f64,
    pub chevron_width: f64,
    pub plus_width: f64,
}

/// X1Browser 当前使用的尺寸（macOS / Windows 相同）
pub const CHROME: Metrics = Metrics {
    start: 8.0,
    min_width: 120.0,
    max_width: 200.0,
    chevron_width: 28.0,
    plus_width: 36.0,
};

/// 一次布局：可见标签的宽度与数量、chevron / 「+」的位置
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub width: f64,
    pub visible: usize,
    pub overflow: bool,
    pub chevron_x: f64,
    pub plus_x: f64,
}

/// `available` 是标签区可用宽度（不含「+」和窗口按钮）。
/// 装得下就均分并夹到 min..max；装不下时可见标签用最小宽度，左锚定，剩余收进 chevron。
pub fn plan(n: usize, available: f64, metrics: Metrics) -> Layout {
    let Metrics { start, min_width: min, max_width: max, chevron_width: chevron, plus_width: _ } = metrics;
    let available = available.max(min);
    if n == 0 {
        return Layout { width: max, visible: 0, overflow: false, chevron_x: start, plus_x: start };
    }
    if available / n as f64 >= min {
        let width = (available / n as f64).clamp(min, max);
        let end = start + n as f64 * width;
        return Layout { width, visible: n, overflow: false, chevron_x: end, plus_x: end };
    }
    let available = (available - chevron).max(min);
    let visible = ((available / min) as usize).max(1).min(n);
    let width = (available / visible as f64).clamp(min, max);
    let chevron_x = start + visible as f64 * width;
    Layout { width, visible, overflow: true, chevron_x, plus_x: chevron_x + chevron }
}

/// chevron 右缘即「+」左缘；单独一个函数让调用方不用记常量关系
pub fn plus_after_chevron(layout: Layout, metrics: Metrics) -> f64 {
    if layout.overflow {
        layout.chevron_x + metrics.chevron_width
    } else {
        layout.plus_x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_shares_width_without_going_below_minimum() {
        let lay = plan(4, 1018.0, CHROME);
        assert_eq!(lay.visible, 4);
        assert!(!lay.overflow);
        assert_eq!(lay.width, 200.0);
        assert_eq!(lay.plus_x, 808.0);
        let one = plan(1, 100.0, CHROME);
        assert_eq!(one.width, 120.0);
        assert_eq!(one.visible, 1);
    }

    #[test]
    fn overflow_is_left_anchored_and_reserves_chevron() {
        let lay = plan(12, 1018.0, CHROME);
        assert!(lay.overflow);
        assert_eq!(lay.visible, 8);
        assert_eq!(lay.width, 123.75);
        assert_eq!(lay.chevron_x, 8.0 + 8.0 * 123.75);
        assert_eq!(plus_after_chevron(lay, CHROME), lay.chevron_x + 28.0);
        // 窗口再窄也至少留一个完整标签，不出现 40px 的图标碎片
        let narrow = plan(20, 300.0, CHROME);
        assert_eq!(narrow.visible, 2);
        assert_eq!(narrow.width, 136.0);
    }

    #[test]
    fn zero_tabs_still_has_a_plus_position() {
        let lay = plan(0, 1018.0, CHROME);
        assert_eq!(lay.visible, 0);
        assert!(!lay.overflow);
        assert_eq!(lay.plus_x, CHROME.start);
    }
}
