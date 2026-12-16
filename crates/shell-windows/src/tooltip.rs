//! 自绘 tooltip：和系统提示一样的小白框，用现有 GDI+ 画布画，避免依赖 comctl32 的清单。
//! 一个窗口挂一个提示；悬停目标变化时换文字，离开时隐藏。隐藏的自检窗口不会把提示弹到桌面上。
//! 摆法有两种：跟着鼠标（光标右下方），或者贴着一个按钮的正下方（收藏栏用：鼠标偏上时跟着鼠标的提示
//! 正好压在按钮上，见 [`set_text_below`]）。

use crate::gfx::{self, Canvas, Font};
use crate::win::{self, Scale};
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    PAINTSTRUCT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: PCWSTR = w!("X1BrowserTooltip");

/// 提示窗口自己的消息：排队的「收起」轮到了（见 `set_text`）
const WM_SETTLE: u32 = WM_APP + 2;

/// 矩形（逻辑像素，相对 owner 的客户区）：x, y, 宽, 高
pub type Rect = crate::drawer::Rect;

/// 提示摆在哪儿
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    /// 跟着鼠标：光标的右下方
    Cursor,
    /// 贴着一个按钮（屏幕坐标）的正下方、左缘和它对齐；下面放不下就放到正上方
    Below { left: i32, top: i32, bottom: i32 },
}

thread_local! {
    static TIPS: RefCell<HashMap<isize, Tip>> = RefCell::new(HashMap::new());
}

struct Tip {
    hwnd: HWND,
    scale: Scale,
    text: Option<String>,
    /// 上一次是按哪种摆法摆的
    place: Place,
    /// 窗口此刻在屏幕上的（文字, 位置和大小）；没显示时为 None
    on_screen: Option<(String, (i32, i32, i32, i32))>,
    /// 「收起」已经排进消息队列，还没有轮到
    hiding: bool,
}

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCHITTEST => return win::lresult(HTTRANSPARENT),
        WM_PAINT => {
            paint(hwnd);
            return win::OK;
        }
        WM_SETTLE => {
            settle(hwnd);
            return win::OK;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let (w, h) = win::client_size(hwnd);
    let text = TIPS.with_borrow(|tips| tips.get(&(hwnd_owner(hwnd))).and_then(|tip| tip.text.clone()));
    let scale = TIPS.with_borrow(|tips| tips.get(&(hwnd_owner(hwnd))).map_or(Scale(1.0), |tip| tip.scale));
    if let Some(canvas) = Canvas::new(hdc, w, h) {
        canvas.fill_round(0, 0, w, h, 5, gfx::rgb(0xFF, 0xFF, 0xFF));
        canvas.stroke_round(0, 0, w, h, 5, gfx::rgb(0xB8, 0xB8, 0xB8));
        if let Some(text) = text {
            let font = Font::ui(12.0 * scale.0);
            for (i, line) in text.lines().enumerate() {
                canvas.text(line, 8.0 * scale.0, 6.0 * scale.0 + i as f32 * 18.0 * scale.0, font, gfx::rgb(0x20, 0x20, 0x20));
            }
        }
        canvas.bit();
    }
    unsafe {
        let _ = EndPaint(hwnd, &mut ps);
    }
}

/// 记录这个提示窗口属于哪个 owner：创建时存的是 owner 的句柄，画图时按它找文字
fn hwnd_owner(hwnd: HWND) -> isize {
    TIPS.with_borrow(|tips| tips.iter().find(|(_, tip)| tip.hwnd == hwnd).map(|(owner, _)| *owner).unwrap_or(0))
}

/// 给一个窗口挂提示。重复调用只建一次；建不出来时只是没有提示，不影响点击
pub fn attach(owner: HWND) -> bool {
    if owner.is_invalid() {
        return false;
    }
    TIPS.with_borrow_mut(|tips| {
        if tips.contains_key(&(owner.0 as isize)) {
            return true;
        }
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: win::instance(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&class);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                CLASS_NAME,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                Some(win::instance()),
                None,
            )
        }
        .unwrap_or_default();
        if hwnd.is_invalid() {
            return false;
        }
        tips.insert(
            owner.0 as isize,
            Tip { hwnd, scale: Scale::for_window(owner), text: None, place: Place::Cursor, on_screen: None, hiding: false },
        );
        true
    })
}

/// 换悬停目标的文字，提示跟着鼠标（光标右下方）。None = 收起来；同一个目标反复移动不会反复重画
pub fn set_text(owner: HWND, text: Option<String>) {
    set(owner, text, Place::Cursor);
}

/// 把提示贴在 `rect`（owner 客户区的逻辑坐标）的正下方、左缘和它对齐；下面放不下就放到正上方。
/// 收藏栏的按钮用：提示不跟着鼠标走，鼠标偏上偏下都不会挡住按钮
pub fn set_text_below(owner: HWND, text: Option<String>, rect: Rect) {
    let scale = Scale::for_window(owner);
    let (x, _) = win::span(scale, rect.0, rect.0 + rect.2);
    let (y, h) = win::span(scale, rect.1, rect.1 + rect.3);
    let mut origin = POINT::default();
    unsafe {
        let _ = ClientToScreen(owner, &mut origin);
    }
    set(
        owner,
        text,
        Place::Below { left: origin.x + x, top: origin.y + y, bottom: origin.y + y + h },
    );
}

fn set(owner: HWND, text: Option<String>, place: Place) {
    TIPS.with_borrow_mut(|tips| {
        let Some(tip) = tips.get_mut(&(owner.0 as isize)) else { return };
        // 同一个目标、同一种摆法：不用动
        if tip.text == text && tip.place == place {
            return;
        }
        tip.text = text.clone();
        tip.place = place;
        let Some(text) = text else {
            // 收起排到当前这条消息处理完之后（见 settle）：同一条鼠标消息里收藏栏先说「收掉」、面板
            // 接着说「显示」（鼠标在抽屉里时每一下都这样）。真收一下再显示，系统会补发一条原地不动的
            // 移动消息，于是再收再显示——提示就一直闪（2026-12-15 历史抽屉的热力读数）
            if !tip.hiding {
                tip.hiding = true;
                unsafe {
                    if PostMessageW(Some(tip.hwnd), WM_SETTLE, WPARAM(0), LPARAM(0)).is_err() {
                        hide_now(tip);
                    }
                }
            }
            return;
        };
        // 自检的窗口不上屏：只记文字，不弹到用户的桌面上
        if !unsafe { IsWindowVisible(owner).as_bool() } {
            return;
        }
        let scale = tip.scale;
        let lines: Vec<&str> = text.lines().collect();
        let font = Font::ui(12.0 * scale.0);
        let widest = lines.iter().map(|line| gfx::text_width(line, font)).fold(0.0, f32::max);
        let width = (widest + 16.0 * scale.0).ceil() as i32;
        let height = (12.0 * scale.0 + lines.len().max(1) as f32 * 18.0 * scale.0).ceil() as i32;
        let (x, y) = match place {
            Place::Cursor => {
                let mut at = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut at);
                }
                clamp_to_work(at.x + 16, at.y + 18, width, height)
            }
            Place::Below { left, top, bottom } => {
                let gap = scale.px(2.0);
                // 锚点所在的屏幕：多显示器时各屏的工作区不一样
                match work_area(POINT { x: left, y: top }) {
                    Some(work) => below_or_above(left, top, bottom, width, height, gap, work),
                    None => (left, bottom + gap),
                }
            }
        };
        // 刚才那次「收起」还没执行，窗口就已经在屏幕上这个位置、画的就是这段文字：不用动它
        let shown = tip.on_screen.as_ref().filter(|(_, at)| *at == (x, y, width, height)).map(|(shown, _)| shown.as_str());
        if shown == Some(text.as_str()) && unsafe { IsWindowVisible(tip.hwnd).as_bool() } {
            return;
        }
        tip.on_screen = Some((text, (x, y, width, height)));
        unsafe {
            let _ = SetWindowPos(tip.hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            win::invalidate(tip.hwnd);
        }
    });
}

/// 排队的「收起」轮到了：这条消息处理期间没有谁又把文字设回来，才真的收起
fn settle(hwnd: HWND) {
    TIPS.with_borrow_mut(|tips| {
        let Some(tip) = tips.values_mut().find(|tip| tip.hwnd == hwnd) else { return };
        tip.hiding = false;
        if tip.text.is_none() {
            hide_now(tip);
        }
    });
}

fn hide_now(tip: &mut Tip) {
    HIDES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    unsafe {
        let _ = ShowWindow(tip.hwnd, SW_HIDE);
    }
    tip.on_screen = None;
}

/// 真正收起提示窗口的次数（自检查用：原地不动的移动消息不该让它增加）
static HIDES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn hides() -> usize {
    HIDES.load(std::sync::atomic::Ordering::Relaxed)
}

/// 这个点所在屏幕的工作区（不含任务栏）
fn work_area(at: POINT) -> Option<RECT> {
    let mut info = MONITORINFO::default();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let monitor = unsafe { MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST) };
    unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() }.then_some(info.rcWork)
}

fn clamp_to_work(x: i32, y: i32, width: i32, height: i32) -> (i32, i32) {
    match work_area(POINT { x, y }) {
        Some(work) => (
            x.clamp(work.left, (work.right - width).max(work.left)),
            y.clamp(work.top, (work.bottom - height).max(work.top)),
        ),
        None => (x, y),
    }
}

/// 贴着一个按钮的正下方、左缘和它对齐；下面放不下就改放到正上方——两头都不压着按钮。
/// 最后整体夹进工作区
fn below_or_above(left: i32, top: i32, bottom: i32, width: i32, height: i32, gap: i32, work: RECT) -> (i32, i32) {
    let y = if bottom + gap + height <= work.bottom { bottom + gap } else { top - gap - height };
    (
        left.clamp(work.left, (work.right - width).max(work.left)),
        y.clamp(work.top, (work.bottom - height).max(work.top)),
    )
}

/// 自检用：这个窗口的提示此刻是不是「贴着按钮正下方」的摆法
#[doc(hidden)]
pub fn placed_below(owner: HWND) -> bool {
    TIPS.with_borrow(|tips| {
        tips.get(&(owner.0 as isize)).is_some_and(|tip| matches!(tip.place, Place::Below { .. }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 栏在窗口顶上、窗口离屏幕底边远：提示紧贴按钮下沿，左缘和按钮对齐
    #[test]
    fn a_tip_under_a_button_never_covers_it() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        assert_eq!(below_or_above(100, 60, 84, 200, 40, 2, work), (100, 86));
        // 鼠标偏上偏下都不关事：位置只看按钮的矩形
        assert_eq!(below_or_above(100, 60, 84, 200, 58, 2, work), (100, 86));
    }

    #[test]
    fn a_tip_near_a_screen_edge_moves_instead_of_covering_the_button() {
        // 贴着屏幕底边、下面放不下：改放到按钮的正上方
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        assert_eq!(below_or_above(100, 1000, 1024, 200, 40, 2, work), (100, 958));
        // 贴着屏幕右缘：整体左移，右缘顶住工作区
        assert_eq!(below_or_above(1800, 60, 84, 200, 40, 2, work), (1720, 86));
        // 屏幕左缘之外：夹回工作区
        assert_eq!(below_or_above(-50, 60, 84, 200, 40, 2, work), (0, 86));
        // 工作区不是从 0 开始的副屏（任务栏在顶上）
        let second = RECT { left: 1920, top: 40, right: 3840, bottom: 1040 };
        assert_eq!(below_or_above(1920, 50, 74, 200, 40, 2, second), (1920, 76));
    }
}

/// 这个窗口的提示控件是否已经挂上（自检查用）
pub fn attached(owner: HWND) -> bool {
    TIPS.with_borrow(|tips| tips.contains_key(&(owner.0 as isize)))
}

/// 当前挂着的文字（自检查用；界面上是否弹出由系统决定）
pub fn text(owner: HWND) -> Option<String> {
    TIPS.with_borrow(|tips| tips.get(&(owner.0 as isize)).and_then(|tip| tip.text.clone()))
}

/// 窗口销毁时撤掉登记并销毁提示窗口
pub fn detach(owner: HWND) {
    if let Some(tip) = TIPS.with_borrow_mut(|tips| tips.remove(&(owner.0 as isize))) {
        unsafe {
            let _ = DestroyWindow(tip.hwnd);
        }
    }
}

/// 兼容旧的 WM_NOTIFY 入口：自绘提示不需要通知，返回 false 让窗口过程继续
pub fn notify(_owner: HWND, _lp: LPARAM) -> bool {
    false
}
