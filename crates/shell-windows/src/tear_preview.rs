//! 标签撕离的跟随预览卡：独立、无激活、鼠标穿透的置顶工具窗。
//! 页面快照由 WebView2 异步抓取；取消后到达的旧结果按窗口、标签和代次丢弃。

use crate::favicon::Icon;
use crate::gfx::{Canvas, Image};
use crate::shell;
use crate::tabbar::{self, TabView};
use crate::win::{self, Scale};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WIDTH: f32 = 240.0;
pub const HEIGHT: f32 = tabbar::TABBAR_H + 6.0 + 150.0 + 6.0;
const CLASS_NAME: PCWSTR = w!("X1BrowserTearPreview");

struct Card {
    source: HWND,
    tab_id: u64,
    generation: u64,
    title: String,
    icon: Option<Rc<Icon>>,
    tab_width: f32,
    grab: f32,
    point: POINT,
    hwnd: HWND,
    snapshot: Option<Rc<Image>>,
    requested: bool,
}

thread_local! {
    static CARD: RefCell<Option<Card>> = const { RefCell::new(None) };
    static NEXT_GENERATION: Cell<u64> = const { Cell::new(1) };
}

/// 源窗口的壳。按窗口句柄找：主窗口的窗口过程对每条消息都会切换「当前窗口」，
/// 这个模块不依赖它此刻是谁
fn source_shell(source: HWND) -> Option<Rc<shell::Shell>> {
    shell::all_shells().into_iter().find(|sh| sh.hwnd == source)
}

/// 新建或移动当前拖拽的预览卡。坐标是屏幕设备像素，抓取偏移是逻辑像素。
pub fn update(source: HWND, index: usize, point: POINT, grab: f32) {
    let Some(sh) = source_shell(source) else {
        cancel();
        return;
    };
    let scale = Scale::for_window(source);
    let (width, _) = win::client_size(source);
    let Some((tab_id, title, icon, tab_width)) = ({
        let tabs = sh.tabs.borrow();
        tabs.get(index).map(|tab| {
            (
                tab.id,
                tab.title.borrow().clone(),
                tab.favicon.borrow().clone(),
                tabbar::tab_width(tabs.len(), scale.logical(width)),
            )
        })
    }) else {
        cancel();
        return;
    };
    let generation = CARD.with_borrow_mut(|slot| {
        if let Some(card) = slot.as_mut().filter(|c| c.source == source && c.tab_id == tab_id) {
            card.title = title;
            card.icon = icon;
            card.tab_width = tab_width;
            card.grab = grab;
            card.point = point;
            return card.generation;
        }
        let generation = NEXT_GENERATION.with(|next| next.replace(next.get() + 1));
        *slot = Some(Card {
            source,
            tab_id,
            generation,
            title,
            icon,
            tab_width,
            grab,
            point,
            hwnd: HWND::default(),
            snapshot: None,
            requested: false,
        });
        generation
    });
    ensure_window(source);
    request_snapshot(source, tab_id, generation);
    place();
}

/// 松手、拖回标签栏、捕获丢失或源窗销毁：卡和所有待处理状态一起作废。
pub fn cancel() {
    let hwnd = CARD.with_borrow_mut(|slot| slot.take().map(|card| card.hwnd));
    if let Some(hwnd) = hwnd.filter(|hwnd| !hwnd.is_invalid()) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn ensure_window(source: HWND) {
    if CARD.with_borrow(|slot| slot.as_ref().is_some_and(|card| !card.hwnd.is_invalid())) {
        return;
    }
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DROPSHADOW,
        lpfnWndProc: Some(preview_wndproc),
        hInstance: win::instance(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&class);
    }
    let scale = Scale::for_window(source);
    let created = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            CLASS_NAME,
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            scale.px(WIDTH),
            scale.px(HEIGHT),
            Some(source),
            None,
            Some(win::instance()),
            None,
        )
    };
    let Ok(hwnd) = created else { return };
    let round = DWMWCP_ROUND.0;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
    let keep = CARD.with_borrow_mut(|slot| {
        if let Some(card) = slot.as_mut().filter(|card| card.source == source) {
            card.hwnd = hwnd;
            true
        } else {
            false
        }
    });
    if !keep {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn request_snapshot(source: HWND, tab_id: u64, generation: u64) {
    let should_request = CARD.with_borrow_mut(|slot| {
        slot.as_mut().is_some_and(|card| {
            if card.generation == generation && !card.requested {
                card.requested = true;
                true
            } else {
                false
            }
        })
    });
    if !should_request {
        return;
    }
    let submitted = source_shell(source).and_then(|sh| sh.tab_by_id(tab_id)).is_some_and(|tab| {
        let wv = tab.webview.borrow();
        wv.as_ref().is_some_and(|wv| wv.capture_preview(move |bytes| accept_snapshot(source, tab_id, generation, bytes)))
    });
    if !submitted {
        release_request(generation);
    }
}

/// 截图没能发出去（页面还没接好、CapturePreview 起不来、找不到壳）：把「已发起」撤回，
/// 下一次移动可以重试，不能永久停在占位卡上
fn release_request(generation: u64) {
    CARD.with_borrow_mut(|slot| {
        if let Some(card) = slot.as_mut().filter(|card| card.generation == generation) {
            card.requested = false;
        }
    });
}

fn accept_snapshot(source: HWND, tab_id: u64, generation: u64, bytes: Option<Vec<u8>>) {
    let current = CARD.with_borrow(|slot| {
        slot.as_ref().is_some_and(|card| {
            card.source == source && card.tab_id == tab_id && card.generation == generation
        })
    });
    if !current {
        return;
    }
    let image = bytes.and_then(|bytes| Image::from_png(&bytes)).map(Rc::new);
    let hwnd = CARD.with_borrow_mut(|slot| {
        slot.as_mut().and_then(|card| {
            if card.source == source && card.tab_id == tab_id && card.generation == generation {
                card.snapshot = image;
                Some(card.hwnd)
            } else {
                None
            }
        })
    });
    if let Some(hwnd) = hwnd.filter(|hwnd| !hwnd.is_invalid()) {
        win::invalidate(hwnd);
    }
}

fn place() {
    let Some((source, point, grab, tab_width, hwnd)) = CARD.with_borrow(|slot| {
        slot.as_ref().map(|card| (card.source, card.point, card.grab, card.tab_width, card.hwnd))
    }) else {
        return;
    };
    if hwnd.is_invalid() {
        return;
    }
    // 跨显示器拖动时按预览窗自己的 DPI，而不是源窗 DPI 反复改回尺寸
    let scale = Scale::for_window(hwnd);
    let (width, height) = (scale.px(WIDTH), scale.px(HEIGHT));
    let tab_width = scale.px(tab_width.min(WIDTH));
    let x = point.x - scale.px(grab) - (width - tab_width) / 2;
    let y = point.y - scale.px(tabbar::TABBAR_H / 2.0);
    let visible = unsafe { IsWindowVisible(source).as_bool() };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | if visible { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW },
        );
    }
}

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let data = CARD.with_borrow(|slot| {
        slot.as_ref().filter(|card| card.hwnd == hwnd).map(|card| {
            (card.title.clone(), card.icon.clone(), card.tab_width, card.snapshot.clone())
        })
    });
    if let Some((title, icon, tab_width, snapshot)) = data {
        let (width, height) = win::client_size(hwnd);
        if let Some(canvas) = Canvas::new(hdc, width, height) {
            let tab = TabView {
                title: if title.is_empty() { "新标签页" } else { &title },
                icon: icon.as_ref().map(|icon| icon.image()),
            };
            tabbar::render_tear_preview(
                &canvas,
                Scale::for_window(hwnd),
                &tab,
                snapshot.as_deref(),
                tab_width,
            );
            canvas.bit();
        }
    }
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

extern "system" fn preview_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            win::OK
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED => {
            let rect = unsafe { &*(lp.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            win::OK
        }
        WM_DESTROY => {
            CARD.with_borrow_mut(|slot| {
                if let Some(card) = slot.as_mut().filter(|card| card.hwnd == hwnd) {
                    card.hwnd = HWND::default();
                }
            });
            win::OK
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 自检入口：正常界面只走 update / cancel。
#[doc(hidden)]
pub mod testing {
    use super::*;

    pub fn active() -> bool {
        CARD.with_borrow(|slot| slot.is_some())
    }

    pub fn capture_requested() -> bool {
        CARD.with_borrow(|slot| slot.as_ref().is_some_and(|card| card.requested))
    }

    pub fn snapshot_ready() -> bool {
        CARD.with_borrow(|slot| slot.as_ref().is_some_and(|card| card.snapshot.is_some()))
    }

    pub fn visible() -> bool {
        CARD.with_borrow(|slot| {
            slot.as_ref().is_some_and(|card| {
                !card.hwnd.is_invalid() && unsafe { IsWindowVisible(card.hwnd).as_bool() }
            })
        })
    }

    /// (left, top, right, bottom)，屏幕设备像素
    pub fn rect() -> Option<(i32, i32, i32, i32)> {
        let hwnd = CARD.with_borrow(|slot| slot.as_ref().map(|card| card.hwnd))?;
        if hwnd.is_invalid() {
            return None;
        }
        let mut rect = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut rect).ok()? };
        Some((rect.left, rect.top, rect.right, rect.bottom))
    }

    /// 把当前卡（含真实 WebView2 快照）离屏存成 PNG，不显示隐藏窗口
    pub fn save_png(path: &str) -> bool {
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
        let Some((source, title, icon, tab_width, snapshot)) = CARD.with_borrow(|slot| {
            slot.as_ref().map(|card| {
                (card.source, card.title.clone(), card.icon.clone(), card.tab_width, card.snapshot.clone())
            })
        }) else {
            return false;
        };
        let scale = Scale::for_window(source);
        let screen = unsafe { GetDC(None) };
        let Some(canvas) = Canvas::new(screen, scale.px(WIDTH), scale.px(HEIGHT)) else {
            unsafe { ReleaseDC(None, screen) };
            return false;
        };
        unsafe { ReleaseDC(None, screen) };
        let tab = TabView {
            title: if title.is_empty() { "新标签页" } else { &title },
            icon: icon.as_ref().map(|icon| icon.image()),
        };
        tabbar::render_tear_preview(&canvas, scale, &tab, snapshot.as_deref(), tab_width);
        canvas.save_png(path)
    }
}
