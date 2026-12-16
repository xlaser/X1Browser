//! 拖宽抽屉时的蒙版：拖的过程中不重排抽屉和页面，只用一块半透明的色块指出变化的是哪一条
//! （哪一条、什么色，规则在 lite_core::drawer_resize；鼠标的处理见 overlay）。
//!
//! 色块单独是一个分层的弹出窗口。拉宽时它盖在页面上——页面是另一个进程的子窗口，浮层画不上去、
//! 也是不透明的；只有分层的窗口才能半透明地压在别的东西上面。松手时这里先收起，抽屉和页面才按
//! 最后的宽度重排一次。
//! 自检的窗口不上屏：只记下该盖哪儿，不弹到用户的桌面上

use crate::win::{self, Scale};
use lite_core::drawer_resize::{self, Mask, Strip};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: PCWSTR = w!("X1BrowserResizeMask");

/// 画色块用的一张 32 位位图：行从上往下排，像素是预乘过的 ARGB（UpdateLayeredWindow 要的就是这样）
struct Bitmap {
    dc: HDC,
    bitmap: HBITMAP,
    /// 选进来之前 DC 里原来的位图：删之前得先换回去
    old: HGDIOBJ,
    bits: *mut u32,
    width: i32,
    height: i32,
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// 一个窗口（浮层）的蒙版
struct MaskWindow {
    hwnd: HWND,
    bitmap: Option<Bitmap>,
    /// 此刻盖着什么（逻辑坐标和颜色）。没盖是 None
    shown: Option<(Strip, Mask)>,
}

thread_local! {
    static MASKS: RefCell<HashMap<isize, MaskWindow>> = RefCell::new(HashMap::new());
    /// 到现在为止真正把色块画上屏的次数（自检查用）
    static PAINTS: Cell<usize> = const { Cell::new(0) };
}

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // 它只是给人看的：鼠标落到它上面一律穿过去（拖宽期间鼠标本来就被浮层捕着）
    if msg == WM_NCHITTEST {
        return win::lresult(HTTRANSPARENT);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// 给一个窗口挂上蒙版。重复调用只建一次；建不出来只是没有蒙版（拖宽照样能用）。窗口要没了时 detach
pub fn attach(owner: HWND) -> bool {
    if owner.is_invalid() {
        return false;
    }
    MASKS.with_borrow_mut(|masks| {
        if masks.contains_key(&(owner.0 as isize)) {
            return true;
        }
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: win::instance(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&class);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                // 分层（才能半透明）、不进任务栏和 Alt+Tab、不抢焦点、鼠标穿过去
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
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
        masks.insert(owner.0 as isize, MaskWindow { hwnd, bitmap: None, shown: None });
        true
    })
}

/// 窗口要没了：蒙版窗口一并销毁
pub fn detach(owner: HWND) {
    if let Some(mask) = MASKS.with_borrow_mut(|masks| masks.remove(&(owner.0 as isize))) {
        unsafe {
            let _ = DestroyWindow(mask.hwnd);
        }
    }
}

/// 把蒙版盖到 `strip`（owner 客户区的逻辑坐标）上。宽度没变（该收起）用 [`hide`]
pub fn show(owner: HWND, strip: Strip, mask: Mask) {
    MASKS.with_borrow_mut(|masks| {
        let Some(window) = masks.get_mut(&(owner.0 as isize)) else { return };
        window.shown = Some((strip, mask));
        // 自检的窗口不上屏：只记下，不弹到用户的桌面上
        if !unsafe { IsWindowVisible(owner).as_bool() } {
            return;
        }
        let scale = Scale::for_window(owner);
        let (x, w) = win::span(scale, strip.x, strip.x + strip.w);
        let (y, h) = win::span(scale, strip.y, strip.y + strip.h);
        if w <= 0 || h <= 0 {
            return;
        }
        let screen = unsafe { GetDC(None) };
        if screen.is_invalid() {
            return;
        }
        let Some(bitmap) = take_bitmap(&mut window.bitmap, screen, w, h) else {
            unsafe {
                let _ = ReleaseDC(None, screen);
            }
            return;
        };
        fill(bitmap, w, h, mask, scale.px(drawer_resize::EDGE).max(1));
        let mut at = POINT { x, y };
        unsafe {
            let _ = ClientToScreen(owner, &mut at);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let shown = UpdateLayeredWindow(
                window.hwnd,
                Some(screen),
                Some(&at),
                Some(&SIZE { cx: w, cy: h }),
                Some(bitmap.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = ReleaseDC(None, screen);
            if shown.is_ok() {
                // 跟着主窗口压在页面上；不抢焦点。UpdateLayeredWindow 只负责内容，显示状态自己管
                let _ = SetWindowPos(
                    window.hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                PAINTS.with(|n| n.set(n.get() + 1));
            }
        }
    });
}

/// 收起蒙版。已经收着就什么都不做
pub fn hide(owner: HWND) {
    MASKS.with_borrow_mut(|masks| {
        let Some(window) = masks.get_mut(&(owner.0 as isize)) else { return };
        if window.shown.take().is_some() {
            unsafe {
                let _ = ShowWindow(window.hwnd, SW_HIDE);
            }
        }
    });
}

// ---- 给自检程序用的入口（examples 用）。正常运行的代码不碰这里 ----

/// 此刻盖着的蒙版（逻辑坐标和颜色）；没盖是 None
#[doc(hidden)]
pub fn shown(owner: HWND) -> Option<(Strip, Mask)> {
    MASKS.with_borrow(|masks| masks.get(&(owner.0 as isize)).and_then(|window| window.shown))
}

/// 到现在为止真正把色块画上屏的次数：不上屏的自检里一直是 0
#[doc(hidden)]
pub fn paints() -> usize {
    PAINTS.with(Cell::get)
}

/// 够大就留着用，不够大才重画一张（按 64 像素递增，拖宽时色块一点点变宽不用每一步都重画）
fn take_bitmap(slot: &mut Option<Bitmap>, screen: HDC, width: i32, height: i32) -> Option<&mut Bitmap> {
    if slot.as_ref().is_some_and(|bitmap| bitmap.width >= width && bitmap.height >= height) {
        return slot.as_mut();
    }
    *slot = None;
    // 宽度按 64 像素递增：色块一点点变宽时不用每一步都重画位图
    let width = (width.max(64) + 63) / 64 * 64;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // 负高度 = 从上往下排列的行序，和窗口坐标一致
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0 as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap = unsafe { CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()? };
    let dc = unsafe { CreateCompatibleDC(Some(screen)) };
    if dc.is_invalid() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        return None;
    }
    let old = unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) };
    *slot = Some(Bitmap { dc, bitmap, old, bits: bits as *mut u32, width, height });
    slot.as_mut()
}

/// 整块铺上半透明的蒙版色，靠目标边缘的那一侧（`edge` 个像素宽）铺成不透明的实线
fn fill(bitmap: &Bitmap, width: i32, height: i32, mask: Mask, edge: i32) {
    let color = mask.color();
    let (r, g, b) = ((color >> 16) & 0xFF, (color >> 8) & 0xFF, color & 0xFF);
    // 预乘：颜色分量先乘上不透明度。位图的整数按 ARGB 排列（小端内存里正好是 Windows 要的 BGRA 字节序）
    let argb = |alpha: u32| {
        (alpha << 24) | ((r * alpha / 255) << 16) | ((g * alpha / 255) << 8) | (b * alpha / 255)
    };
    let (faint, solid) = (argb(drawer_resize::ALPHA as u32), argb(0xFF));
    let edge = edge.min(width);
    // 实线在哪几列：拉宽时在左缘，变窄时在右缘
    let (line_from, line_to) = if mask.edge_on_left() { (0, edge) } else { (width - edge, width) };
    unsafe {
        for row in 0..height {
            let line = bitmap.bits.add((row * bitmap.width) as usize);
            for px in 0..width {
                *line.add(px as usize) = if (line_from..line_to).contains(&px) { solid } else { faint };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 位图里的一个像素（设备像素坐标）：预乘过的 ARGB
    fn pixel(bitmap: &Bitmap, x: i32, y: i32) -> u32 {
        unsafe { *bitmap.bits.add((y * bitmap.width + x) as usize) }
    }

    #[test]
    fn the_mask_is_translucent_away_from_the_target_edge_and_solid_on_it() {
        let screen = unsafe { GetDC(None) };
        let mut slot = None;
        let bitmap = take_bitmap(&mut slot, screen, 40, 10).expect("位图");
        unsafe {
            let _ = ReleaseDC(None, screen);
        }
        // 拉宽：整条半透明的蓝（蓝 1A73E8、不透明度 59，预乘后是 09 28 50），最左两列是不透明的实线
        fill(bitmap, 40, 10, Mask::Widen, 2);
        assert_eq!(pixel(bitmap, 20, 5), 0x5909_2850, "中间：预乘过的半透明蓝");
        assert_eq!(pixel(bitmap, 1, 9), 0xFF1A_73E8, "实线");
        assert_eq!(pixel(bitmap, 39, 0), 0x5909_2850, "右缘：没有实线");
        // 变窄：半透明的红（D93025 预乘后是 4B 10 0C），实线换到最右两列
        fill(bitmap, 40, 10, Mask::Narrow, 2);
        assert_eq!(pixel(bitmap, 20, 5), 0x594B_100C, "中间：预乘过的半透明红");
        assert_eq!(pixel(bitmap, 38, 3), 0xFFD9_3025, "实线");
        assert_eq!(pixel(bitmap, 0, 3), 0x594B_100C, "左缘：没有实线");
        // 实线和色块一样宽：整条都是实线
        fill(bitmap, 2, 10, Mask::Narrow, 2);
        assert_eq!(pixel(bitmap, 0, 0), 0xFFD9_3025);
        assert_eq!(pixel(bitmap, 1, 9), 0xFFD9_3025);
    }

    #[test]
    fn a_bitmap_is_reused_while_it_is_big_enough() {
        let screen = unsafe { GetDC(None) };
        let mut slot = None;
        {
            let bitmap = take_bitmap(&mut slot, screen, 10, 10).expect("位图");
            // 宽度按 64 递增
            assert_eq!((bitmap.width, bitmap.height), (64, 10));
        }
        let reused = take_bitmap(&mut slot, screen, 64, 10).is_some();
        let regrown = take_bitmap(&mut slot, screen, 65, 10).is_some_and(|bitmap| bitmap.width >= 65);
        unsafe {
            let _ = ReleaseDC(None, screen);
        }
        assert!(reused && regrown);
    }
}
