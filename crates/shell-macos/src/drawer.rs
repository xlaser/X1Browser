//! 右侧抽屉的通用容器：顶部标题栏（标题 / 图钉 / 关闭 / 可选的「全部清除」），
//! 下方放内容视图。设置、状态、下载三个面板共用这一套外观与交互。
//!
//! 图钉是全局的：任一抽屉固定时，页面内容区让出右侧空间（由 `Shell::apply_layout`）。

use crate::shell::with_shell;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};

pub const DRAWER_W: f64 = 440.0;
pub const HEADER_H: f64 = 44.0;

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

    /// 设置内容视图（放在标题栏下方，铺满剩余区域）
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

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Drawer {
    Downloads,
    Bookmarks,
    Settings,
    Stats,
}

/// 关闭设置抽屉
pub fn hide_settings() {
    with_shell(|sh| sh.hide_drawer(Drawer::Settings));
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
