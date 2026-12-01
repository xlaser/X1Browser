//! 带悬停高亮的按钮：鼠标进入时图标/文字变系统蓝，离开恢复 label 色（黑/深灰），
//! 禁用时灰。通过 contentTintColor 着色模板图（SF Symbol）和标题。
//! 工具栏图标按钮与收藏栏文字按钮共用。

use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol},
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{NSButton, NSColor, NSEvent, NSTrackingArea, NSTrackingAreaOptions};

define_class! {
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    pub struct HoverButton;

    impl HoverButton {
        /// 每次布局变化重建 tracking area（覆盖整个可见区域）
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
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseEntered:))]
        unsafe fn mouse_entered(&self, _event: &NSEvent) {
            if self.isEnabled() {
                self.setContentTintColor(Some(&NSColor::systemBlueColor()));
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &NSEvent) {
            self.apply_rest_tint();
        }

        /// 禁用态同步着色（覆写 setEnabled）
        #[unsafe(method(setEnabled:))]
        unsafe fn set_enabled(&self, enabled: bool) {
            let _: () = msg_send![super(self), setEnabled: enabled];
            self.apply_rest_tint();
        }
    }

    unsafe impl NSObjectProtocol for HoverButton {}
}

impl HoverButton {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let btn: Retained<Self> = unsafe { msg_send![HoverButton::alloc(mtm), init] };
        unsafe {
            btn.setBordered(false);
            btn.setWantsLayer(false);
        }
        btn
    }

    /// 非悬停态：启用 → label 色（黑/深灰），禁用 → 三级灰
    fn apply_rest_tint(&self) {
        unsafe {
            let color = if self.isEnabled() {
                NSColor::labelColor()
            } else {
                NSColor::tertiaryLabelColor()
            };
            self.setContentTintColor(Some(&color));
        }
    }
}