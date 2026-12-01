//! 自绘标签栏：标签（标题 + 关闭 ×）+ 尾随 "+"。
//! 标签栏同时充当标题栏（窗口标题栏透明、内容顶到窗口上沿）：左侧给红黄绿按钮
//! 留出 LEFT_INSET，空白处可拖动窗口、双击缩放。
//! 宽度策略（首版）：固定最大 200px，装不下均分收缩，下限 80px；
//! 弹性区间/拖拽重排为后续迭代。
//! hover：× 与 "+" 悬停变系统蓝，非激活标签悬停底色提亮。hover 目标每次绘制
//! 都按鼠标实时位置重算（不只信缓存），标签增减/窗口缩放后不会错位。

use crate::shell::with_shell;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{
    define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSEvent, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::cell::Cell;

pub const TABBAR_H: f64 = 36.0;
/// 左侧留给窗口红黄绿按钮的宽度（三个按钮约占 x 7–61）
const LEFT_INSET: f64 = 78.0;
const PLUS_W: f64 = 36.0;
const CLOSE_W: f64 = 22.0;
const TAB_MAX: f64 = 200.0;
const TAB_MIN: f64 = 80.0;

/// 鼠标所在的点击目标（同时也是绘制 hover 的依据）
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    None,
    /// 尾随 "+"
    Plus,
    /// 第 i 个标签的关闭 ×
    Close(i32),
    /// 第 i 个标签的标签体
    Tab(i32),
}

pub struct Ivars {
    target: Cell<Target>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    pub struct TabBar;

    impl TabBar {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        /// 整个标签栏一个 tracking area（含 MouseMoved，用于 hover）
        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &AnyObject = &*(self as *const Self as *const AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                self.bounds(),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            self.set_hover(self.target_at(p));
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &NSEvent) {
            self.set_hover(Target::None);
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _rect: NSRect) {
            let bounds = self.bounds();
            // 背景
            rgb(0.89, 0.90, 0.92).setFill(); // #E3E6EB 浅灰
            NSBezierPath::fillRect(bounds);

            let Some((titles, current)) = with_shell(|sh| {
                let tabs = sh.tabs.borrow();
                let titles: Vec<String> = tabs.iter().map(|t| t.title.borrow().clone()).collect();
                (titles, sh.current.get())
            }) else { return };

            let n = titles.len();
            let w = tab_width(n, bounds.size.width);
            let hover = self.current_target();
            for (i, title) in titles.iter().enumerate() {
                let x = LEFT_INSET + i as f64 * w;
                let active = i == current;
                let on_tab = matches!(hover, Target::Tab(j) | Target::Close(j) if j == i as i32);
                // 标签底：激活近白；非激活悬停提亮；其余浅灰
                let rect = NSRect::new(NSPoint::new(x + 1.0, 3.0), NSSize::new(w - 2.0, TABBAR_H - 3.0));
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0);
                let color = if active {
                    rgb(0.97, 0.97, 0.98) // #F7F8FA
                } else if on_tab {
                    rgb(0.91, 0.92, 0.94) // #E8EBF0
                } else {
                    rgb(0.84, 0.85, 0.88) // #D6D9E0
                };
                color.setFill();
                path.fill();
                // 标题（截断适配宽度）
                let max_chars = ((w - CLOSE_W - 16.0) / 12.0).max(1.0) as usize;
                let shown: String = if title.is_empty() {
                    "新标签页".into()
                } else {
                    title.chars().take(max_chars).collect()
                };
                draw_text(&shown, x + 10.0, 10.0, 12.0, &gray(if active { 0.1 } else { 0.4 }));
                // 关闭 ×：悬停变系统蓝
                let close = if hover == Target::Close(i as i32) {
                    NSColor::systemBlueColor()
                } else {
                    gray(0.5)
                };
                draw_text("×", x + w - CLOSE_W + 5.0, 9.0, 13.0, &close);
            }
            // "+"：悬停变系统蓝
            let plus = if hover == Target::Plus {
                NSColor::systemBlueColor()
            } else {
                gray(0.4)
            };
            draw_text("+", LEFT_INSET + n as f64 * w + 12.0, 8.0, 16.0, &plus);
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let middle = event.buttonNumber() == 2;
            match self.target_at(p) {
                Target::Plus => with_shell(|sh| {
                    let home = sh.prefs.borrow().homepage.clone();
                    sh.new_tab(&home);
                }),
                Target::Close(i) => with_shell(|sh| sh.close_tab(i as usize)),
                // 中键点标签体也关闭
                Target::Tab(i) => {
                    if middle {
                        with_shell(|sh| sh.close_tab(i as usize))
                    } else {
                        with_shell(|sh| sh.switch_tab(i as usize))
                    }
                }
                Target::None => {
                    // 空白处（含左侧按钮位）：拖动移动窗口，双击缩放——标签栏
                    // 顶着透明标题栏，窗口得靠这里来拖
                    if let Some(win) = self.window() {
                        if event.clickCount() == 2 {
                            win.zoom(None);
                        } else {
                            win.performWindowDragWithEvent(event);
                        }
                    }
                    None
                }
            };
            // 新建/关闭后布局已变：按鼠标实时位置刷新 hover
            self.set_hover(self.current_target());
        }
    }
}

impl TabBar {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = TabBar::alloc(mtm).set_ivars(Ivars {
            target: Cell::new(Target::None),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// 点 p（视图坐标）对应的点击目标
    unsafe fn target_at(&self, p: NSPoint) -> Target {
        let n = with_shell(|sh| sh.tabs.borrow().len()).unwrap_or(0);
        target_for(p.x, n, self.bounds().size.width)
    }

    /// 鼠标实时位置 → hover 目标，并写回缓存。视图未入窗口 / 鼠标在栏外 → None
    unsafe fn current_target(&self) -> Target {
        let t = match self.window() {
            Some(win) => {
                let p = self.convertPoint_fromView(win.mouseLocationOutsideOfEventStream(), None);
                let b = self.bounds();
                if p.x >= 0.0 && p.y >= 0.0 && p.x < b.size.width && p.y < b.size.height {
                    self.target_at(p)
                } else {
                    Target::None
                }
            }
            None => Target::None,
        };
        self.ivars().target.set(t);
        t
    }

    /// hover 目标有变化才触发重绘
    unsafe fn set_hover(&self, t: Target) {
        if self.ivars().target.get() != t {
            self.ivars().target.set(t);
            self.setNeedsDisplay(true);
        }
    }
}

/// 标签宽度：n×max ≤ 可用（扣除左侧按钮位和 +）→ 全用 max；否则均分 clamp[min,max]
fn tab_width(n: usize, total: f64) -> f64 {
    if n == 0 {
        return TAB_MAX;
    }
    let avail = (total - LEFT_INSET - PLUS_W).max(TAB_MIN);
    if n as f64 * TAB_MAX <= avail {
        TAB_MAX
    } else {
        (avail / n as f64).clamp(TAB_MIN, TAB_MAX)
    }
}

/// 横坐标 x 处的点击目标：n 个标签、标签栏总宽 total。点击与 hover 共用同一套命中判定
fn target_for(x: f64, n: usize, total: f64) -> Target {
    let x = x - LEFT_INSET;
    // `as i32` 向零截断，-0.5 会变成 0，所以越界判断必须放在截断之前
    if x < 0.0 {
        return Target::None;
    }
    let w = tab_width(n, total);
    let plus_x = n as f64 * w;
    if x >= plus_x && x <= plus_x + PLUS_W {
        return Target::Plus;
    }
    let idx = (x / w) as i32;
    if idx >= n as i32 {
        return Target::None;
    }
    let close_x = (idx as f64 + 1.0) * w - CLOSE_W;
    if x >= close_x {
        Target::Close(idx)
    } else {
        Target::Tab(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn width_full_then_shrink() {
        assert!(approx(tab_width(0, 1200.0), TAB_MAX));
        // 3 个标签装得下 → 各用最大宽
        assert!(approx(tab_width(3, 1200.0), 200.0));
        // 12 个装不下 → 均分 (1200-78-36)/12
        assert!(approx(tab_width(12, 1200.0), 90.5));
        // 20 个均分已低于下限 → 卡在下限
        assert!(approx(tab_width(20, 1200.0), TAB_MIN));
    }

    #[test]
    fn hit_single_tab() {
        // 左侧按钮位不算内容；其后是标签体 / 关闭 ×（末尾 22px）/ "+"（标签后 36px）/ 更右空白
        assert_eq!(target_for(0.0, 1, 1200.0), Target::None);
        assert_eq!(target_for(LEFT_INSET - 1.0, 1, 1200.0), Target::None);
        assert_eq!(target_for(LEFT_INSET + 100.0, 1, 1200.0), Target::Tab(0));
        assert_eq!(target_for(LEFT_INSET + 177.0, 1, 1200.0), Target::Tab(0));
        assert_eq!(target_for(LEFT_INSET + 178.0, 1, 1200.0), Target::Close(0));
        assert_eq!(target_for(LEFT_INSET + 199.0, 1, 1200.0), Target::Close(0));
        assert_eq!(target_for(LEFT_INSET + 200.0, 1, 1200.0), Target::Plus);
        assert_eq!(target_for(LEFT_INSET + 236.0, 1, 1200.0), Target::Plus);
        assert_eq!(target_for(LEFT_INSET + 237.0, 1, 1200.0), Target::None);
    }

    #[test]
    fn hit_no_tab() {
        // 没有标签时只有 "+" 可点
        assert_eq!(target_for(LEFT_INSET + 20.0, 0, 1200.0), Target::Plus);
        assert_eq!(target_for(LEFT_INSET + 100.0, 0, 1200.0), Target::None);
        // 视图最左（红黄绿按钮那一带）
        assert_eq!(target_for(0.0, 3, 1200.0), Target::None);
    }

    #[test]
    fn hit_shrunk_tabs() {
        // 12 个标签各 90.5 宽：第 3 个占 [271.5, 362)，× 占末尾 22 → 相对起点 x ≥ 340
        // （不取恰好等于边界的点：那里有 1e-13 级双精度歧义，对真实点击无影响）
        assert_eq!(target_for(LEFT_INSET + 272.0, 12, 1200.0), Target::Tab(3));
        assert_eq!(target_for(LEFT_INSET + 339.0, 12, 1200.0), Target::Tab(3));
        assert_eq!(target_for(LEFT_INSET + 341.0, 12, 1200.0), Target::Close(3));
        assert_eq!(target_for(LEFT_INSET + 361.0, 12, 1200.0), Target::Close(3));
        assert_eq!(target_for(LEFT_INSET + 363.0, 12, 1200.0), Target::Tab(4));
        // "+" 紧跟最后一个标签：相对起点 12 × 90.5 = 1086
        assert_eq!(target_for(LEFT_INSET + 1087.0, 12, 1200.0), Target::Plus);
    }

    #[test]
    fn hit_matches_legacy_click_rules() {
        // 旧 mouseDown 的三段式判定（+ 区 / 越界 / 关闭区），逐点对照
        fn legacy(x: f64, n: usize, total: f64) -> Target {
            let x = x - LEFT_INSET;
            if x < 0.0 {
                return Target::None;
            }
            let w = tab_width(n, total);
            let plus_x = n as f64 * w;
            if x >= plus_x && x <= plus_x + PLUS_W {
                return Target::Plus;
            }
            let idx = (x / w) as usize;
            if idx >= n {
                return Target::None;
            }
            let close_x = (idx as f64 + 1.0) * w - CLOSE_W;
            if x >= close_x { Target::Close(idx as i32) } else { Target::Tab(idx as i32) }
        }
        for n in [1usize, 2, 3, 5, 12, 20] {
            for i in 0..=2400 {
                let x = i as f64 * 0.5;
                assert_eq!(target_for(x, n, 1200.0), legacy(x, n, 1200.0), "n={n} x={x}");
            }
        }
    }
}

/// 文本绘制（systemFont）
unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, color: &NSColor) {
    let font = NSFont::systemFontOfSize(size);
    let text = NSString::from_str(s);
    let values: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}

unsafe fn rgb(r: f64, g: f64, b: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

unsafe fn gray(v: f64) -> Retained<NSColor> {
    rgb(v, v, v)
}
