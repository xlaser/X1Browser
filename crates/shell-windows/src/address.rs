//! 地址栏：系统的单行编辑控件（fields.rs）。药丸形底板由 toolbar.rs 画，
//! 控件自己的背景通过 WM_CTLCOLOREDIT 刷成同一种颜色。
//! 这个输入框自己的行为只有三条：回车打开、Esc 还原并把焦点交还页面、聚焦时全选。

use crate::fields::{self, Field, Hooks, Key};
use crate::win::Scale;
use std::cell::Cell;
use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{HBRUSH, HDC};

/// 地址栏文字的字号（逻辑像素）
const TEXT_PX: f32 = 13.0;

thread_local! {
    static FIELD: Cell<Field> = const { Cell::new(Field(HWND(std::ptr::null_mut()))) };
}

/// 建地址栏控件，放在 `at`（逻辑坐标，相对窗口客户区）。失败时返回无效句柄
pub fn create(parent: HWND, s: Scale, at: (f32, f32, f32, f32)) -> HWND {
    let field = Field::create(
        parent,
        s,
        at,
        TEXT_PX,
        true,
        Hooks {
            key: Some(Rc::new(|key| {
                match key {
                    Key::Enter => crate::shell::submit_address(),
                    Key::Escape => crate::shell::cancel_address(),
                    Key::Backspace => return false,
                }
                true
            })),
            focus: Some(Rc::new(|on| crate::window::address_focus(on))),
            ..Hooks::default()
        },
    );
    FIELD.with(|slot| slot.set(field));
    field.0
}

/// DPI 变了：换一个字号合适的字体
pub fn apply_scale(hwnd: HWND, s: Scale) {
    Field(hwnd).apply_scale(s, TEXT_PX);
}

/// 摆到 `at`（逻辑坐标，相对窗口客户区的底板）。窗口大小变了用；
/// 控件在底板里上下居中由 fields 管
pub fn place(s: Scale, at: (f32, f32, f32, f32)) {
    FIELD.with(Cell::get).move_to(s, at);
}

/// 控件问背景色（WM_CTLCOLOREDIT）：文字的底色刷成和药丸底板一样的颜色，底板看起来才是整块的。
/// 返回给系统用的画刷
pub fn paint_colors(hdc: HDC, focused: bool) -> HBRUSH {
    let bg = if focused { crate::tabbar::CHROME_BG } else { crate::toolbar::FIELD_BG };
    fields::colors(hdc, FIELD.with(Cell::get).0, bg).unwrap_or_else(|| fields::brush(bg))
}

pub fn focused() -> bool {
    FIELD.with(Cell::get).focused()
}

/// 光标挪到开头，内容跟着滚回开头。程序写完地址后用：不然光标在末尾，
/// 控件把内容滚到末尾，地址栏里只剩尾巴
pub fn rewind(hwnd: HWND) {
    fields::rewind(Field(hwnd));
}
