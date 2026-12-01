//! 自绘标签栏：标签（标题 + 关闭 ×）+ 尾随 "+"。
//! 宽度策略（首版）：固定最大 200px，装不下均分收缩，下限 80px；
//! 弹性区间/拖拽重排为后续迭代。数据直接读 shell 状态，无 ivars。

use crate::shell::with_shell;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBezierPath, NSColor, NSEvent, NSFont, NSView};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSString};
use objc2_app_kit::{NSFontAttributeName, NSForegroundColorAttributeName, NSStringDrawing};

pub const TABBAR_H: f64 = 36.0;
const PLUS_W: f64 = 36.0;
const CLOSE_W: f64 = 22.0;
const TAB_MAX: f64 = 200.0;
const TAB_MIN: f64 = 80.0;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct TabBar;

    impl TabBar {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _rect: NSRect) {
            let bounds = self.bounds();
            // 背景
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.89, 0.90, 0.92, 1.0); // #E3E6EB 浅灰
            bg.setFill();
            NSBezierPath::fillRect(bounds);

            let Some((titles, current)) = with_shell(|sh| {
                let tabs = sh.tabs.borrow();
                let titles: Vec<String> = tabs.iter().map(|t| t.title.borrow().clone()).collect();
                (titles, sh.current.get())
            }) else { return };

            let n = titles.len();
            let w = tab_width(n, bounds.size.width);
            for (i, title) in titles.iter().enumerate() {
                let x = i as f64 * w;
                let active = i == current;
                // 标签底
                let rect = NSRect::new(NSPoint::new(x + 1.0, 3.0), objc2_foundation::NSSize::new(w - 2.0, TABBAR_H - 3.0));
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0);
                let color = if active {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.97, 0.97, 0.98, 1.0) // #F7F8FA 近白
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.84, 0.85, 0.88, 1.0) // #D6D9E0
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
                draw_text(&shown, x + 10.0, 10.0, 12.0, if active { 0.1 } else { 0.4 });
                // 关闭 ×
                draw_text("×", x + w - CLOSE_W + 5.0, 9.0, 13.0, 0.5);
            }
            // "+"
            draw_text("+", n as f64 * w + 12.0, 8.0, 16.0, 0.4);
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let n = with_shell(|sh| sh.tabs.borrow().len()).unwrap_or(0);
            let w = tab_width(n, self.bounds().size.width);
            let plus_x = n as f64 * w;
            // "+" 区
            if p.x >= plus_x && p.x <= plus_x + PLUS_W {
                with_shell(|sh| {
                    let home = sh.prefs.borrow().homepage.clone();
                    sh.new_tab(&home);
                });
                return;
            }
            let idx = (p.x / w) as usize;
            if idx >= n {
                return;
            }
            let close_x = (idx as f64 + 1.0) * w - CLOSE_W;
            if p.x >= close_x || event.buttonNumber() == 2 {
                // 关闭钮 / 中键
                with_shell(|sh| sh.close_tab(idx));
            } else {
                with_shell(|sh| sh.switch_tab(idx));
            }
        }
    }
}

impl TabBar {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![TabBar::alloc(mtm), init] }
    }
}

/// 标签宽度：n×max ≤ 可用（扣除 +）→ 全用 max；否则均分 clamp[min,max]
fn tab_width(n: usize, total: f64) -> f64 {
    if n == 0 {
        return TAB_MAX;
    }
    let avail = (total - PLUS_W).max(TAB_MIN);
    if n as f64 * TAB_MAX <= avail {
        TAB_MAX
    } else {
        (avail / n as f64).clamp(TAB_MIN, TAB_MAX)
    }
}

/// 文本绘制（灰度 color，systemFont）
unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, gray: f64) {
    let font = NSFont::systemFontOfSize(size);
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(gray, gray, gray, 1.0);
    let text = NSString::from_str(s);
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &[font.as_ref(), color.as_ref()],
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}