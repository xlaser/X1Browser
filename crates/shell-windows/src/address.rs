//! 地址栏：系统的单行编辑控件（fields.rs）。药丸形底板由 toolbar.rs 画，
//! 控件自己的背景通过 WM_CTLCOLOREDIT 刷成同一种颜色。
//! 这个输入框自己的行为只有四条：回车打开、Esc 还原并把焦点交还页面、聚焦时全选、
//! 第一次点进来也全选（之后再点是定位光标，见 fields::click_selects_all）。

use crate::fields::{self, Field, Hooks, Key};
use crate::win::Scale;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{HBRUSH, HDC};

/// 地址栏文字的字号（逻辑像素）
const TEXT_PX: f32 = 13.0;

thread_local! {
    static FIELD: Cell<Field> = const { Cell::new(Field(HWND(std::ptr::null_mut()))) };
    static FIELDS: RefCell<HashMap<isize, Field>> = RefCell::new(HashMap::new());
    /// 用户真的改过文字（不是只有焦点）。程序写地址不算，见 note_update / replace_address
    static USER_EDIT: Cell<bool> = const { Cell::new(false) };
    static EDITS: RefCell<HashMap<isize, bool>> = RefCell::new(HashMap::new());
    static CURRENT: Cell<isize> = const { Cell::new(0) };
    /// 正在由程序写地址：这次 EN_UPDATE 不算用户输入
    static WRITING: Cell<bool> = const { Cell::new(false) };
}

/// 用户是否正在编辑一段还没提交的地址。后台导航事件不能把它覆盖掉
pub fn user_editing() -> bool {
    USER_EDIT.with(Cell::get)
}

/// 编辑控件通知有更新：只认用户输入；程序写文字时 WRITING 挡着
pub fn note_update() {
    if !WRITING.with(Cell::get) {
        USER_EDIT.with(|slot| slot.set(true));
    }
}

/// 一次编辑结束（提交、切换标签、打开收藏/历史、焦点变化）
pub fn end_edit() {
    USER_EDIT.with(|slot| slot.set(false));
}

/// 程序写地址的前后调用，避免 EN_UPDATE 被当成用户输入
pub fn programmatic(on: bool) {
    WRITING.with(|slot| slot.set(on));
}

/// 多窗口切到某个地址栏：控件句柄按主窗口保存，编辑标记按窗口清除
pub fn set_context(id: isize) {
    let previous = CURRENT.with(|slot| slot.replace(id));
    let field = FIELDS.with_borrow(|fields| fields.get(&id).copied().unwrap_or(Field(HWND(std::ptr::null_mut()))));
    FIELD.with(|slot| slot.set(field));
    // 编辑标记也按窗口保留：另一个窗口的回调切回来时，不能清掉这个窗口正在输入的地址
    EDITS.with_borrow_mut(|states| {
        if previous != 0 {
            states.insert(previous, USER_EDIT.with(Cell::get));
        }
        USER_EDIT.with(|slot| slot.set(states.remove(&id).unwrap_or(false)));
    });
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
                }
                true
            })),
            focus: Some(Rc::new(|on| crate::window::address_focus(on))),
            ..Hooks::default()
        },
    );
    if field.is_valid() {
        // 第一次点进地址栏：整段选中，直接输入就是替换；已经在里面时再点，光标落在点击处（像 Chrome）。
        // 只有地址栏这样，对话框里的输入框点哪儿光标落哪儿
        fields::click_selects_all(field);
    }
    FIELDS.with_borrow_mut(|fields| fields.insert(parent.0 as isize, field));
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

/// 整段选中：接着输入就是替换
pub fn select_all(hwnd: HWND) {
    fields::select_all(Field(hwnd));
}
