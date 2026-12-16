//! 右侧抽屉的通用容器：顶部标题栏（标题 / 图钉 / 关闭 / 可选的「全部清除」），
//! 下方放内容视图。收藏、历史、设置、状态、下载五个抽屉共用这一套外观与交互。
//!
//! 图钉是全局的：任一抽屉固定时，页面内容区让出右侧空间（由 `Shell::apply_layout`）。

use crate::shell::with_shell;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{class, define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSCursor, NSBezierPath, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSScrollView, NSTrackingArea, NSTrackingAreaOptions, NSView, NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};

pub const DRAWER_W: f64 = 440.0;
pub const HEADER_H: f64 = 44.0;
/// 抽屉左侧外侧的拖拽区宽度（1px 边线画在拖拽条最右端，正好贴着抽屉边界）
pub const RESIZE_EDGE: f64 = 8.0;

/// 统一设置调宽光标（系统标记为 deprecated，但仍是 AppKit 的左右调整光标）
#[allow(deprecated)]
pub fn set_resize_cursor() {
    NSCursor::resizeLeftRightCursor().set();
}

thread_local! {
    /// 正在拖拽调宽（光标被夹到最小/最大宽度后可能已离开拖拽条）
    static RESIZING: Cell<bool> = const { Cell::new(false) };
}

pub fn resizing() -> bool {
    RESIZING.with(|r| r.get())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum HeaderHit {
    Pin,
    Close,
    ClearAll,
}

fn pin_rect(width: f64) -> NSRect {
    NSRect::new(NSPoint::new(width - 66.0, 10.0), NSSize::new(24.0, 24.0))
}

fn close_rect(width: f64) -> NSRect {
    NSRect::new(NSPoint::new(width - 34.0, 10.0), NSSize::new(24.0, 24.0))
}

fn clear_rect(width: f64) -> NSRect {
    NSRect::new(NSPoint::new(width - 66.0 - 96.0, 12.0), NSSize::new(88.0, 20.0))
}

fn inside(p: NSPoint, r: NSRect) -> bool {
    p.x >= r.origin.x
        && p.x < r.origin.x + r.size.width
        && p.y >= r.origin.y
        && p.y < r.origin.y + r.size.height
}

pub fn header_hit(p: NSPoint, width: f64, show_clear: bool) -> Option<HeaderHit> {
    if inside(p, pin_rect(width)) {
        return Some(HeaderHit::Pin);
    }
    if inside(p, close_rect(width)) {
        return Some(HeaderHit::Close);
    }
    if show_clear && inside(p, clear_rect(width)) {
        return Some(HeaderHit::ClearAll);
    }
    None
}

unsafe fn rgb(r: f64, g: f64, b: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

unsafe fn gray(v: f64) -> Retained<NSColor> {
    rgb(v, v, v)
}

fn text_width(s: &str, size: f64) -> f64 {
    s.chars()
        .map(|c| if c.is_ascii() { size * 0.55 } else { size })
        .sum()
}

unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let text = NSString::from_str(s);
    let values: [&objc2::runtime::AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}

/// 画一个系统符号并染成指定颜色。
/// rect 是按钮的可点击区域（24×24）；图标缩到 14×14 居中绘制，与 14pt 标题协调。
unsafe fn draw_symbol(name: &str, rect: NSRect, color: &NSColor) {
    let config =
        objc2_app_kit::NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
    let Some(base) = objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    ) else {
        return;
    };
    let Some(icon) = base.imageWithSymbolConfiguration(&config) else {
        return;
    };
    const ICON: f64 = 14.0;
    let icon_rect = NSRect::new(
        NSPoint::new(
            rect.origin.x + (rect.size.width - ICON) / 2.0,
            rect.origin.y + (rect.size.height - ICON) / 2.0,
        ),
        NSSize::new(ICON, ICON),
    );
    icon.drawInRect(icon_rect);
}

/// 画抽屉标题栏（标题 / 图钉 / 关闭 /「全部清除」）
pub unsafe fn render_header(
    title: &str,
    width: f64,
    pinned: bool,
    hover: Option<HeaderHit>,
    show_clear: bool,
    bounds: NSRect,
) {
    let (ox, oy) = (bounds.origin.x, bounds.origin.y);
    // 白色标题栏 + 底部一条分隔线
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);
    draw_text(title, ox + 18.0, oy + 13.0, 14.0, true, &gray(0.16));

    // 图钉
    let pin = pin_rect(width);
    let pin = NSRect::new(NSPoint::new(ox + pin.origin.x, oy + pin.origin.y), pin.size);
    let pin_active = hover == Some(HeaderHit::Pin);
    if pin_active {
        rgb(0.909, 0.941, 0.996).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pin, 5.0, 5.0).fill();
    }
    let pin_color = if pin_active {
        rgb(0.102, 0.451, 0.910)
    } else if pinned {
        rgb(0.102, 0.451, 0.910)
    } else {
        gray(0.42)
    };
    draw_symbol(if pinned { "pin.fill" } else { "pin" }, pin, &pin_color);

    // 关闭 ×
    let close = close_rect(width);
    let close = NSRect::new(
        NSPoint::new(ox + close.origin.x, oy + close.origin.y),
        close.size,
    );
    let close_active = hover == Some(HeaderHit::Close);
    if close_active {
        rgb(0.909, 0.941, 0.996).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(close, 5.0, 5.0).fill();
    }
    let close_color = if close_active {
        rgb(0.102, 0.451, 0.910)
    } else {
        gray(0.42)
    };
    draw_symbol("xmark", close, &close_color);

    // 全部清除（仅下载面板）
    if show_clear {
        let clear = clear_rect(width);
        let clear = NSRect::new(
            NSPoint::new(ox + clear.origin.x, oy + clear.origin.y),
            clear.size,
        );
        let active = hover == Some(HeaderHit::ClearAll);
        if active {
            rgb(0.909, 0.941, 0.996).setFill();
        } else {
            NSColor::whiteColor().setFill();
        }
        let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(clear, 10.0, 10.0);
        path.fill();
        path.setLineWidth(1.0);
        rgb(0.851, 0.863, 0.878).setStroke();
        path.stroke();
        let label = "全部清除";
        let tw = text_width(label, 12.0);
        draw_text(
            label,
            clear.origin.x + (clear.size.width - tw) / 2.0,
            clear.origin.y + 3.0,
            12.0,
            false,
            &rgb(0.102, 0.451, 0.910),
        );
    }

    // 分隔线
    rgb(0.898, 0.910, 0.922).setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(ox, oy + HEADER_H - 1.0),
        NSSize::new(width, 1.0),
    ));
}

pub struct ShellIvars {
    title: RefCell<String>,
    show_clear: Cell<bool>,
    hover: Cell<Option<HeaderHit>>,
    content: RefCell<Option<Retained<NSView>>>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ShellIvars]
    pub struct DrawerShell;

    impl DrawerShell {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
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

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let pinned = with_shell(|sh| sh.drawer_pinned.get()).unwrap_or(false);
            let header = NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(self.bounds().size.width, HEADER_H),
            );
            render_header(
                &self.ivars().title.borrow(),
                self.bounds().size.width,
                pinned,
                self.ivars().hover.get(),
                self.ivars().show_clear.get(),
                header,
            );
            // 内容区背景（内容视图自己画内容，这层兜底白底）
            NSColor::whiteColor().setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(0.0, HEADER_H),
                NSSize::new(
                    self.bounds().size.width,
                    (self.bounds().size.height - HEADER_H).max(0.0),
                ),
            ));
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let hit = if p.y < HEADER_H {
                header_hit(p, self.bounds().size.width, self.ivars().show_clear.get())
            } else {
                None
            };
            if hit != self.ivars().hover.get() {
                self.ivars().hover.set(hit);
                self.setNeedsDisplay(true);
            }
            // 空白区域由抽屉自己接管光标；命中子视图时交给子视图
            let wp = self.convertPoint_toView(p, None);
            let self_hit = self
                .hitTest(wp)
                .map(|v| std::ptr::eq(Retained::as_ptr(&v) as *const NSView, self as *const DrawerShell as *const NSView))
                .unwrap_or(false);
            if self_hit {
                crate::shell::set_cursor_after_event(hit.is_some());
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            if self.ivars().hover.get().is_some() {
                self.ivars().hover.set(None);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            if p.y >= HEADER_H {
                return; // 内容区交给子视图
            }
            match header_hit(p, self.bounds().size.width, self.ivars().show_clear.get()) {
                Some(HeaderHit::Pin) => {
                    with_shell(|sh| {
                        sh.drawer_pinned.set(!sh.drawer_pinned.get());
                        sh.apply_layout();
                    });
                    self.setNeedsDisplay(true);
                }
                Some(HeaderHit::Close) => hide(self),
                Some(HeaderHit::ClearAll) => {
                    crate::downloads::clear_finished();
                    self.setNeedsDisplay(true);
                }
                None => {}
            }
        }
    }

    unsafe impl NSObjectProtocol for DrawerShell {}
}

impl DrawerShell {
    pub fn new(mtm: MainThreadMarker, title: &str) -> Retained<Self> {
        unsafe {
            let this = DrawerShell::alloc(mtm).set_ivars(ShellIvars {
                title: RefCell::new(title.to_string()),
                show_clear: Cell::new(false),
                hover: Cell::new(None),
                content: RefCell::new(None),
            });
            let shell: Retained<Self> = msg_send![super(this), init];
            shell
        }
    }

    /// 标题栏右侧带「全部清除」（下载抽屉用）
    pub fn set_show_clear(&self, show: bool) {
        self.ivars().show_clear.set(show);
        self.setNeedsDisplay(true);
    }

    /// 设置内容视图（放在标题栏下方，铺满剩余区域）
    pub fn has_content(&self) -> bool {
        self.ivars().content.borrow().is_some()
    }

    pub fn set_content(&self, view: &NSView) {
        let b = self.bounds();
        view.setFrame(NSRect::new(
            NSPoint::new(0.0, HEADER_H),
            NSSize::new(b.size.width, (b.size.height - HEADER_H).max(0.0)),
        ));
        view.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        self.addSubview(view);
        *self.ivars().content.borrow_mut() = unsafe { Retained::retain(view as *const NSView as *mut NSView) };
    }

    /// 内容区（子视图之外的空白区域）由本视图绘制，子视图叠在上面
    pub fn layout_content(&self) {
        if let Some(content) = self.ivars().content.borrow().as_ref() {
            let b = self.bounds();
            content.setFrame(NSRect::new(
                NSPoint::new(0.0, HEADER_H),
                NSSize::new(b.size.width, (b.size.height - HEADER_H).max(0.0)),
            ));
        }
    }
}

/// 隐藏一个抽屉（并让布局把空间收回去）
pub fn hide(shell: &DrawerShell) {
    shell.setHidden(true);
    with_shell(|sh| sh.apply_layout());
}

pub struct ResizeMaskIvars {
    kind: Cell<Option<lite_core::drawer_resize::Mask>>,
}

// 拖宽时的半透明蒙版：只画颜色，不改变抽屉、页面或设置。
// 盖哪一条、什么颜色由 lite_core::drawer_resize 决定，和 Windows 版共用。
define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ResizeMaskIvars]
    pub struct DrawerResizeMask;

    impl DrawerResizeMask {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        unsafe fn mouse_down_can_move_window(&self) -> Bool {
            Bool::NO
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let Some(kind) = self.ivars().kind.get() else { return };
            let color = kind.color();
            let (r, g, b) = (
                ((color >> 16) & 0xFF) as f64 / 255.0,
                ((color >> 8) & 0xFF) as f64 / 255.0,
                (color & 0xFF) as f64 / 255.0,
            );
            let bounds = self.bounds();
            NSColor::colorWithSRGBRed_green_blue_alpha(
                r,
                g,
                b,
                lite_core::drawer_resize::ALPHA as f64 / 255.0,
            )
            .setFill();
            NSBezierPath::fillRect(bounds);
            // 实线指明抽屉左缘最后落在哪儿：拉宽在色块左缘，变窄在右缘
            let edge = lite_core::drawer_resize::EDGE as f64;
            let x = if kind.edge_on_left() { bounds.origin.x } else { bounds.origin.x + bounds.size.width - edge };
            NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(x, bounds.origin.y),
                NSSize::new(edge, bounds.size.height),
            ));
        }
    }

    unsafe impl NSObjectProtocol for DrawerResizeMask {}
}

impl DrawerResizeMask {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ResizeMaskIvars { kind: Cell::new(None) });
        unsafe { msg_send![super(this), init] }
    }

    /// 盖到 `strip`（窗口客户区坐标）上
    pub fn show(&self, strip: lite_core::drawer_resize::Strip, kind: lite_core::drawer_resize::Mask) {
        self.setFrame(NSRect::new(
            NSPoint::new(strip.x as f64, strip.y as f64),
            NSSize::new(strip.w as f64, strip.h as f64),
        ));
        self.ivars().kind.set(Some(kind));
        self.setHidden(false);
        self.setNeedsDisplay(true);
    }

    pub fn hide(&self) {
        self.ivars().kind.set(None);
        self.setHidden(true);
    }

    /// 自检用：此刻该盖着的蒙版
    pub fn shown(&self) -> Option<(lite_core::drawer_resize::Strip, lite_core::drawer_resize::Mask)> {
        let kind = self.ivars().kind.get()?;
        let f = self.frame();
        Some((
            lite_core::drawer_resize::Strip {
                x: f.origin.x as f32,
                y: f.origin.y as f32,
                w: f.size.width as f32,
                h: f.size.height as f32,
            },
            kind,
        ))
    }
}

pub struct ResizeHandleIvars {
    hover: Cell<bool>,
    /// (按下时的 x, 原宽度, 最后目标宽度, 抽屉)
    drag: Cell<Option<(f64, f64, f64, Drawer)>>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ResizeHandleIvars]
    pub struct DrawerResizeHandle;

    impl DrawerResizeHandle {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        /// 拖拽条自己处理鼠标，不参与窗口拖动
        #[unsafe(method(mouseDownCanMoveWindow))]
        unsafe fn mouse_down_can_move_window(&self) -> Bool {
            Bool::NO
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            // 拖拽条贴在抽屉左侧：边线画在拖拽条最右端，正好落在抽屉边界上
            if self.ivars().hover.get() {
                NSColor::systemBlueColor().setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(b.origin.x + b.size.width - 2.0, b.origin.y),
                    NSSize::new(2.0, b.size.height),
                ));
            } else {
                gray(0.82).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(b.origin.x + b.size.width - 1.0, b.origin.y),
                    NSSize::new(1.0, b.size.height),
                ));
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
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
        unsafe fn mouse_moved(&self, _event: &objc2_app_kit::NSEvent) {
            self.ivars().hover.set(true);
            set_resize_cursor();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            self.ivars().hover.set(false);
            NSCursor::arrowCursor().set();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let Some(kind) = with_shell(|sh| sh.visible_drawer_kind()).flatten() else { return };
            let start_x = event.locationInWindow().x;
            let start_w = with_shell(|sh| sh.drawer_visible_width(kind)).unwrap_or(DRAWER_W);
            self.ivars().drag.set(Some((start_x, start_w, start_w, kind)));
            with_shell(|sh| sh.drawer_resize_mask.hide());
            RESIZING.with(|r| r.set(true));
        }

        #[unsafe(method(mouseDragged:))]
        unsafe fn mouse_dragged(&self, event: &objc2_app_kit::NSEvent) {
            let Some((start_x, start_w, _, kind)) = self.ivars().drag.get() else { return };
            let dx = event.locationInWindow().x - start_x;
            // 只摆蒙版，不改设置、不调用 apply_layout：抽屉里的列表和页面保持不动，不会拖出影子
            let target = with_shell(|sh| sh.preview_drawer_resize(kind, start_w, start_w - dx)).unwrap_or(start_w);
            self.ivars().drag.set(Some((start_x, start_w, target, kind)));
        }

        #[unsafe(method(mouseUp:))]
        unsafe fn mouse_up(&self, _event: &objc2_app_kit::NSEvent) {
            if let Some((_, start_w, target, kind)) = self.ivars().drag.take() {
                with_shell(|sh| {
                    // 先收蒙版，再按最后的目标宽度重排一次、写盘
                    sh.drawer_resize_mask.hide();
                    if target != start_w {
                        sh.set_drawer_width_live(kind, target);
                        sh.save_drawer_widths();
                    }
                });
            }
            RESIZING.with(|r| r.set(false));
        }
    }

    unsafe impl NSObjectProtocol for DrawerResizeHandle {}
}

impl DrawerResizeHandle {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ResizeHandleIvars {
            hover: Cell::new(false),
            drag: Cell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Drawer {
    Downloads,
    Bookmarks,
    History,
    Settings,
    Stats,
    Scripts,
}

/// 滚动区里内容的可视尺寸。列表要按它排版，而不是按滚动视图的外框：
/// 常驻（传统样式）滚动条会从右侧占掉约 17pt，外框比可视区宽出这一截，
/// 按外框排的内容右缘就被滚动条盖住了。overlay 样式下两者相等。
pub fn visible_size(scroll: &NSScrollView) -> NSSize {
    scroll.contentView().bounds().size
}

/// 关闭设置抽屉
pub fn hide_settings() {
    with_shell(|sh| sh.hide_drawer(Drawer::Settings));
}

/// 自检用：视图树里的第一个滚动视图（视图本身就是滚动视图时就是它）
#[allow(dead_code)]
pub fn debug_find_scroll(view: &NSView) -> Option<Retained<NSScrollView>> {
    let is: Bool = unsafe { msg_send![view, isKindOfClass: class!(NSScrollView)] };
    if is.as_bool() {
        return unsafe { Retained::retain(view as *const NSView as *mut NSScrollView) };
    }
    view.subviews().iter().find_map(|v| debug_find_scroll(&v))
}

/// 自检用：把滚动视图切到指定的滚动条样式（legacy = 常驻滚动条），并立刻重新排版。
/// 只给 examples 切换环境用；`setScrollerStyle:` 直接发消息，不为它多开一个 feature。
#[allow(dead_code)]
pub fn debug_set_scroller_style(scroll: &NSScrollView, legacy: bool) {
    let style: isize = if legacy { 0 } else { 1 };
    let _: () = unsafe { msg_send![scroll, setScrollerStyle: style] };
    scroll.displayIfNeeded();
}


/// 离屏预览抽屉标题栏（核对图钉/关闭图标与标题的比例）：
///   cargo test -p shell-macos -- --ignored render_preview_png --nocapture
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore]
    fn render_preview_png() {
        use objc2::AnyThread;
        use objc2_app_kit::{NSBitmapImageRep, NSBitmapImageFileType, NSImage};
        objc2::rc::autoreleasepool(|_| unsafe {
            let w = DRAWER_W;
            let gap = 12.0;
            let h = HEADER_H * 2.0 + gap;
            #[allow(deprecated)]
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, h));
            #[allow(deprecated)]
            image.lockFocusFlipped(true);
            render_header(
                "状态",
                w,
                false,
                None,
                false,
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, HEADER_H)),
            );
            render_header(
                "设置",
                w,
                true,
                Some(HeaderHit::Pin),
                false,
                NSRect::new(NSPoint::new(0.0, HEADER_H + gap), NSSize::new(w, HEADER_H)),
            );
            #[allow(deprecated)]
            image.unlockFocus();

            let tiff = image.TIFFRepresentation().expect("TIFF");
            let rep = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
            let props: Retained<NSDictionary<_, _>> = NSDictionary::new();
            let png = rep
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
                .expect("PNG");
            let path = "/tmp/lite-drawer-header-preview.png";
            assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
            eprintln!("预览图: {path}  {}×{} px", rep.pixelsWide(), rep.pixelsHigh());
        });
    }
}
