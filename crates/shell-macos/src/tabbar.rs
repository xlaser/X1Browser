//! 自绘标签栏：标签（标题 + 关闭 ×）+ 尾随 "+"。
//! 标签栏同时充当标题栏（窗口标题栏透明、内容顶到窗口上沿）：左侧给红黄绿按钮
//! 留出 LEFT_INSET，空白处可拖动窗口、双击缩放。
//! 宽度策略（首版）：固定最大 200px，装不下均分收缩，下限 80px；
//! 弹性区间/拖拽重排为后续迭代。
//! hover：× 与 "+" 悬停变系统蓝，非激活标签悬停底色提亮。hover 目标每次绘制
//! 都按鼠标实时位置重算（不只信缓存），标签增减/窗口缩放后不会错位。
//! 标签外形是"页签"：顶部两角圆、底部直角。激活标签更高、向两侧微微展开，颜色
//! 与工具栏相同，和工具栏连成一体；非激活标签矮一截、左右内缩。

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

/// 标签栏底色 #E3E6EB
const BAR_BG: (f64, f64, f64) = (0.89, 0.90, 0.92);
/// 非激活标签 #D6D9E0；悬停提亮到 #E8EBF0
const TAB_IDLE: (f64, f64, f64) = (0.84, 0.85, 0.88);
const TAB_HOVER: (f64, f64, f64) = (0.91, 0.92, 0.94);
/// 激活标签的标题：深蓝 #0B57D0
const TITLE_ACTIVE: (f64, f64, f64) = (0.043, 0.341, 0.816);
const TITLE_IDLE: (f64, f64, f64) = (0.4, 0.4, 0.4);
/// 工具栏 / 收藏栏的背景，也是激活标签的颜色——两者必须同色，标签才和工具栏连成一体
pub const CHROME_BG: (f64, f64, f64) = (1.0, 1.0, 1.0);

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
            let Some((titles, current)) = with_shell(|sh| {
                let tabs = sh.tabs.borrow();
                let titles: Vec<String> = tabs.iter().map(|t| t.title.borrow().clone()).collect();
                (titles, sh.current.get())
            }) else { return };
            let hover = self.current_target();
            render(&titles, current, hover, self.bounds());
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &NSEvent) {
            self.handle_click(event);
        }

        /// macOS 只把左键交给 mouseDown:（右键 → rightMouseDown:，中键 → otherMouseDown:），
        /// 所以"中键关闭标签"必须在这里接——写在 mouseDown: 里永远执行不到
        #[unsafe(method(otherMouseDown:))]
        unsafe fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                self.handle_click(event);
            } else {
                let _: () = msg_send![super(self), otherMouseDown: event];
            }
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

    /// 左键：命中处动作（新建 / 关闭 / 切换），空白处拖动窗口、双击缩放；
    /// 中键：点在标签上即关闭。mouseDown: 与 otherMouseDown: 都走这里
    unsafe fn handle_click(&self, event: &NSEvent) {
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

/// 页签的外形尺寸
#[derive(Clone, Copy, PartialEq, Debug)]
struct Shape {
    /// 相对自己槽位的左右内缩
    inset: f64,
    /// 顶边距标签栏顶边
    top: f64,
    radius: f64,
}

/// 激活页签更高、向两侧微微展开（内缩更少），像从标签栏里凸出来的一个页签。
/// 非激活页签只内缩 1pt：用户嫌标签间距大、浪费空间
fn shape(active: bool) -> Shape {
    if active {
        Shape { inset: 0.0, top: 3.0, radius: 8.0 }
    } else {
        Shape { inset: 1.0, top: 6.0, radius: 6.0 }
    }
}

/// 页签路径：顶部两角圆、底部直角（底边贴着工具栏；激活时两者同色，看不出分界）。
/// 坐标是 flipped 的（y 向下），圆角用三次贝塞尔手画，不依赖角度方向约定
unsafe fn tab_shape(rect: NSRect, radius: f64) -> Retained<NSBezierPath> {
    let (x0, y0) = (rect.origin.x, rect.origin.y);
    let (x1, y1) = (x0 + rect.size.width, y0 + rect.size.height);
    let r = radius.min(rect.size.width / 2.0).min(rect.size.height);
    // 三次贝塞尔近似 1/4 圆时，控制点到圆弧端点的距离
    let k = 0.5522847498 * r;
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(x0, y1));
    path.lineToPoint(NSPoint::new(x0, y0 + r));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(x0 + r, y0),
        NSPoint::new(x0, y0 + r - k),
        NSPoint::new(x0 + r - k, y0),
    );
    path.lineToPoint(NSPoint::new(x1 - r, y0));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(x1, y0 + r),
        NSPoint::new(x1 - r + k, y0),
        NSPoint::new(x1, y0 + r - k),
    );
    path.lineToPoint(NSPoint::new(x1, y1));
    path.closePath();
    path
}

/// 标签栏的全部绘制（背景、各标签、"+"）。不依赖 Shell；bounds.origin 可以不为 0，
/// 离屏预览时借此把几个场景排进同一张图
unsafe fn render(titles: &[String], current: usize, hover: Target, bounds: NSRect) {
    let (ox, oy) = (bounds.origin.x, bounds.origin.y);
    rgb(BAR_BG).setFill();
    NSBezierPath::fillRect(bounds);

    let n = titles.len();
    let w = tab_width(n, bounds.size.width);
    for (i, title) in titles.iter().enumerate() {
        let active = i == current;
        let on_tab = matches!(hover, Target::Tab(j) | Target::Close(j) if j == i as i32);
        let s = shape(active);
        let x = ox + LEFT_INSET + i as f64 * w;
        // 页签底色：激活 = 工具栏色；非激活悬停提亮；其余浅灰
        let color = if active {
            rgb(CHROME_BG)
        } else if on_tab {
            rgb(TAB_HOVER)
        } else {
            rgb(TAB_IDLE)
        };
        color.setFill();
        tab_shape(
            NSRect::new(
                NSPoint::new(x + s.inset, oy + s.top),
                NSSize::new(w - 2.0 * s.inset, TABBAR_H - s.top),
            ),
            s.radius,
        )
        .fill();

        // 标题（截断适配宽度）与关闭 ×，各自在页签内垂直居中
        let max_chars = ((w - 2.0 * s.inset - CLOSE_W - 16.0) / 12.0).max(1.0) as usize;
        let shown: String = if title.is_empty() {
            "新标签页".into()
        } else {
            title.chars().take(max_chars).collect()
        };
        draw_text(
            &shown,
            x + s.inset + 10.0,
            oy + s.top + (TABBAR_H - s.top - 15.0) / 2.0,
            12.0,
            &rgb(if active { TITLE_ACTIVE } else { TITLE_IDLE }),
        );
        // 关闭 ×：悬停变系统蓝
        let close = if hover == Target::Close(i as i32) {
            NSColor::systemBlueColor()
        } else {
            gray(0.5)
        };
        draw_text(
            "×",
            x + w - s.inset - CLOSE_W + 5.0,
            oy + s.top + (TABBAR_H - s.top - 16.0) / 2.0,
            13.0,
            &close,
        );
    }
    // "+"：悬停变系统蓝
    let plus = if hover == Target::Plus {
        NSColor::systemBlueColor()
    } else {
        gray(0.4)
    };
    draw_text("+", ox + LEFT_INSET + n as f64 * w + 12.0, oy + 8.0, 16.0, &plus);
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
    fn active_tab_stands_out() {
        let (active, idle) = (shape(true), shape(false));
        // 激活页签更高、向两侧展开
        assert!(active.top < idle.top);
        assert!(active.inset < idle.inset);
        // 两种页签都延伸到标签栏底边，底边与工具栏相接
        assert_eq!(TABBAR_H - active.top, 33.0);
        assert_eq!(TABBAR_H - idle.top, 30.0);
        // 顶部圆角放得下；非激活页签内缩后仍远宽于最窄标签
        assert!(idle.radius * 2.0 <= TABBAR_H - idle.top);
        assert!(idle.inset * 2.0 < TAB_MIN);
        // 相邻非激活页签之间只留一点缝：用户嫌间距大、浪费空间
        assert_eq!(idle.inset * 2.0, 2.0);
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

unsafe fn rgb(c: (f64, f64, f64)) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.0, c.1, c.2, 1.0)
}

unsafe fn gray(v: f64) -> Retained<NSColor> {
    rgb((v, v, v))
}

/// 离屏把标签栏画成 PNG——不创建窗口、不上屏，用来核对观感。
///   cargo test -p shell-macos -- --ignored render_preview --nocapture
/// 输出 /tmp/lite-tabbar-preview.png。
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore]
    fn render_preview_png() {
        use objc2::AnyThread;
        use objc2_app_kit::{NSBitmapImageRep, NSBitmapImageFileType, NSImage};
        objc2::rc::autoreleasepool(|_| unsafe {
            // 每个场景 84pt 高：标签栏 36 + 工具栏 40 + 收藏栏 8（与实际布局一致）
            let (w, row) = (1143.0, 84.0);
            let scenes: [(&[&str], usize, Target); 4] = [
                (&["新标签页", "新标签页", "新标签页"], 1, Target::None),
                (&["新标签页", "新标签页", "新标签页"], 1, Target::Tab(2)),
                (&["新标签页"], 0, Target::None),
                (
                    &[
                        "洛谷", "GitHub", "Example Domain — IANA", "百度一下，你就知道",
                        "新标签页", "在线判题", "文档", "设置",
                    ],
                    4,
                    Target::Close(6),
                ),
            ];
            let height = row * scenes.len() as f64;
            let whole = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, height));
            #[allow(deprecated)]
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, height));
            #[allow(deprecated)]
            image.lockFocusFlipped(true);
            // 窗口背景 = 工具栏背景
            rgb(CHROME_BG).setFill();
            NSBezierPath::fillRect(whole);
            for (i, (titles, current, hover)) in scenes.iter().enumerate() {
                let y0 = i as f64 * row;
                let titles: Vec<String> = titles.iter().map(|s| s.to_string()).collect();
                let bar = NSRect::new(NSPoint::new(0.0, y0), NSSize::new(w, TABBAR_H));
                render(&titles, *current, *hover, bar);
                // 场景之间的分隔线
                gray(0.85).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(0.0, y0 + row - 1.0),
                    NSSize::new(w, 1.0),
                ));
            }
            #[allow(deprecated)]
            image.unlockFocus();

            let tiff = image.TIFFRepresentation().expect("TIFF");
            let rep = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
            let props: Retained<NSDictionary<_, _>> = NSDictionary::new();
            let png = rep
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
                .expect("PNG");
            let path = "/tmp/lite-tabbar-preview.png";
            assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
            eprintln!("预览图: {path}  {}×{} px", rep.pixelsWide(), rep.pixelsHigh());
        });
    }
}
