//! 浮层：一个盖在页面之上的子窗口，画那些要浮在网页前面的界面——收藏栏、右侧抽屉、右下角的状态提示。
//! 页面是 WebView2 的子窗口，主窗口画不到它上面，这些界面只能单独成一个窗口。
//!
//! 命中规则：窗口区域（SetWindowRgn）设成「所有可见部件矩形的并集」。区域之外鼠标落不到浮层上，
//! 直接穿到页面；状态提示条再报 HTTRANSPARENT，连它自己那一块也不挡页面。
//! Z 序：页面的子窗口比浮层建得晚，会压在浮层上面，所以页面接上之后要把浮层再提到最上。
//! 浮层和主窗口客户区左上角对齐、一样大，两边的坐标通用。

use crate::bookmark_bar;
use crate::drawer::{self, Drawer, HeaderHit, Msg};
use crate::gfx::{self, Canvas, Font};
use crate::shell;
use crate::win::{self, Scale};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CombineRgn, CreateRectRgnIndirect, CreateSolidBrush, DeleteObject, EndPaint,
    GetWindowRgn, HDC, HGDIOBJ, PAINTSTRUCT, PtInRegion, RGN_OR, ScreenToClient, SetWindowRgn,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 绑定里没有的消息
const WM_MOUSELEAVE: u32 = 0x02A3;
const CLASS_NAME: PCWSTR = w!("X1BrowserOverlay");
/// 右下角状态提示的大小（逻辑像素）
const STATUS_W: f32 = 270.0;
const STATUS_H: f32 = 22.0;

/// 矩形（逻辑像素，相对主窗口客户区）：x, y, 宽, 高
pub type Rect = crate::drawer::Rect;

/// 正在拖宽：哪一种抽屉、按下时的 x 和宽度，以及示意线此刻指着的宽度
#[derive(Clone, Copy)]
struct Drag {
    kind: Drawer,
    start_x: f32,
    start_w: f32,
    /// 示意线此刻指着的宽度（逻辑像素）：松手就按它改
    target: f32,
}

/// 只跟「鼠标现在指着浮层上什么、按着什么」有关的状态，面板里的悬停由各面板自己管
#[derive(Default)]
struct Mouse {
    /// 标题栏上悬停 / 按着的按钮
    hover: Option<HeaderHit>,
    pressed: Option<HeaderHit>,
    /// 悬停在抽屉左边的调宽带上
    on_edge: bool,
    /// 正在拖宽
    dragging: Option<Drag>,
    /// 按住了收藏栏上的按钮
    bar_pressed: bool,
    /// 「鼠标离开」的监视开着没有
    tracking: bool,
}

struct OverlayState {
    window: HWND,
    parent: HWND,
    mouse: Mouse,
    shown: Option<Drawer>,
    guide: HWND,
}

impl OverlayState {
    fn new(parent: HWND) -> Self {
        OverlayState { window: HWND::default(), parent, mouse: Mouse::default(), shown: None, guide: HWND::default() }
    }
}

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static PARENT: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static MOUSE: RefCell<Mouse> = RefCell::new(Mouse::default());
    /// 面板认为开着的抽屉（已经收到 open、还没收到 close）
    static SHOWN: Cell<Option<Drawer>> = const { Cell::new(None) };
    /// 拖宽时的示意线窗口（见 [`guide_to`]）
    static GUIDE: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static STATES: RefCell<HashMap<isize, OverlayState>> = RefCell::new(HashMap::new());
    static CURRENT: Cell<isize> = const { Cell::new(0) };
}

/// 浮层消息先切到父窗口对应的状态：每个窗口有自己的抽屉、悬停和拖宽状态
pub(crate) fn set_context(id: isize) {
    let previous = CURRENT.with(|slot| slot.replace(id));
    if previous == id {
        return;
    }
    STATES.with_borrow_mut(|states| {
        if previous != 0 {
            let old = OverlayState {
                window: WINDOW.with(Cell::get),
                parent: PARENT.with(Cell::get),
                mouse: MOUSE.with_borrow_mut(|mouse| std::mem::take(mouse)),
                shown: SHOWN.with(Cell::get),
                guide: GUIDE.with(Cell::get),
            };
            states.insert(previous, old);
        }
        let next = states.remove(&id).unwrap_or_else(|| OverlayState::new(HWND(id as *mut c_void)));
        WINDOW.with(|slot| slot.set(next.window));
        PARENT.with(|slot| slot.set(next.parent));
        MOUSE.with_borrow_mut(|mouse| *mouse = next.mouse);
        SHOWN.with(|slot| slot.set(next.shown));
        GUIDE.with(|slot| slot.set(next.guide));
    });
}

/// 新建浮层后把句柄记进这张表；以后切回来恢复
fn save_context() {
    let id = CURRENT.with(Cell::get);
    let state = OverlayState {
        window: WINDOW.with(Cell::get),
        parent: PARENT.with(Cell::get),
        mouse: MOUSE.with_borrow_mut(|mouse| std::mem::take(mouse)),
        shown: SHOWN.with(Cell::get),
        guide: GUIDE.with(Cell::get),
    };
    STATES.with_borrow_mut(|states| states.insert(id, state));
}

/// 此刻浮层上有哪些东西、各在哪儿（逻辑像素）
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// 收藏栏露出来的那一块，和 28 高的栏本身（滑出到一半时上半截在露出来的那块之外）
    pub bar: Option<(Rect, Rect)>,
    /// 开着的抽屉和它的矩形
    pub drawer: Option<(Drawer, Rect)>,
    /// 抽屉左边的调宽带
    pub edge: Option<Rect>,
    /// 右下角的状态提示
    pub status: Option<(Rect, String)>,
}

/// 此刻显示着的抽屉。全屏时界面上只有页面：抽屉先不显示，开关状态留着，退出全屏后原样回来
fn shown_drawer() -> Option<Drawer> {
    if crate::window::fullscreen() {
        None
    } else {
        shell::visible_drawer()
    }
}

pub fn layout() -> Layout {
    let parent = PARENT.with(Cell::get);
    let s = Scale::for_window(parent);
    let (w, h) = win::client_size(parent);
    let (width, height) = (s.logical(w), s.logical(h));
    let mut l = Layout { width, height, bar: None, drawer: None, edge: None, status: None };
    if let Some(clip) = bookmark_bar::visible_rect(width) {
        l.bar = Some((clip, (0.0, clip.1 + clip.3 - bookmark_bar::BAR_H, width, bookmark_bar::BAR_H)));
    }
    if let Some(kind) = shown_drawer() {
        let dw = shell::drawer_width(kind).min(width);
        let top = s.logical(crate::window::content_top());
        let dh = (height - top).max(0.0);
        l.drawer = Some((kind, (width - dw, top, dw, dh)));
        l.edge = Some(((width - dw - drawer::RESIZE_EDGE).max(0.0), top, drawer::RESIZE_EDGE, dh));
    }
    // 网页全屏时界面上只有页面：提示先不显示，还没过期的等退出全屏后接着显示
    if let Some(text) = shell::status().filter(|_| !shell::page_fullscreen()) {
        l.status = Some(((width - STATUS_W - 10.0, height - STATUS_H - 8.0, STATUS_W, STATUS_H), text));
    }
    l
}

fn to_rect(s: Scale, r: Rect) -> RECT {
    let (x, w) = win::span(s, r.0, r.0 + r.2);
    let (y, h) = win::span(s, r.1, r.1 + r.3);
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

/// 建浮层窗口（主窗口的客户区上盖一个一样大的子窗口），建好后是藏着的
pub fn create(parent: HWND) -> HWND {
    set_context(parent.0 as isize);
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
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            PCWSTR::null(),
            WS_CHILD,
            0,
            0,
            0,
            0,
            Some(parent),
            None,
            Some(win::instance()),
            None,
        )
        .unwrap_or_default();
        WINDOW.with(|w| w.set(hwnd));
        PARENT.with(|p| p.set(parent));
        // 面板里要用到的子控件（搜索框之类）挂在浮层上
        if !hwnd.is_invalid() {
            for kind in drawer::ALL {
                kind.panel().controls(hwnd);
            }
        }
        guide_create(parent);
        crate::tooltip::attach(hwnd);
        save_context();
        hwnd
    }
}

/// 主窗口要没了：面板收尾，句柄作废
pub fn shutdown() {
    if let Some(kind) = SHOWN.with(|s| s.replace(None)) {
        kind.panel().close();
    }
    guide_hide();
    crate::tooltip::detach(WINDOW.with(Cell::get));
    STATES.with_borrow_mut(|states| states.remove(&CURRENT.with(Cell::get)));
    CURRENT.with(|slot| slot.set(0));
    WINDOW.with(|w| w.set(HWND::default()));
    PARENT.with(|p| p.set(HWND::default()));
}

/// Z 序上紧挨着浮层上面的那个兄弟窗口；浮层已经在最上面时是 None
fn window_above(hwnd: HWND) -> Option<HWND> {
    unsafe { GetWindow(hwnd, GW_HWNDPREV).ok().filter(|w| !w.is_invalid()) }
}

pub fn hwnd() -> HWND {
    WINDOW.with(Cell::get)
}

/// 这个窗口是不是浮层自己、或者挂在它上面的控件
pub fn owns(target: HWND) -> bool {
    let overlay = WINDOW.with(Cell::get);
    if overlay.is_invalid() {
        return false;
    }
    let parent = unsafe { GetAncestor(target, GA_PARENT) };
    target == overlay || parent == overlay
}

/// 浮层此刻是不是显示着的。只看它自己的 WS_VISIBLE：主窗口不上屏时 IsWindowVisible 永远说没显示
fn is_shown() -> bool {
    let style = unsafe { GetWindowLongPtrW(WINDOW.with(Cell::get), GWL_STYLE) } as u32;
    style & WS_VISIBLE.0 != 0
}

/// 轮询时的两件杂事，主窗口的定时器里调用：
/// 清走开了还留着的悬停高亮；页面的子窗口要是又跑到浮层上面去了，把浮层提回来
pub fn poll() {
    hover_check();
    // 设置抽屉开着：广告过滤的状态行换了文字（更新有了结果）要换掉、重排
    if SHOWN.with(Cell::get) == Some(Drawer::Settings) {
        crate::settings_panel::panel().status_check();
    }
    let hwnd = WINDOW.with(Cell::get);
    if !hwnd.is_invalid() && is_shown() && window_above(hwnd).is_some() {
        raise();
    }
}

/// 提到兄弟窗口的最上面（压在页面的子窗口之上）。已经在最上面就什么都不做
pub fn raise() {
    let hwnd = WINDOW.with(Cell::get);
    if hwnd.is_invalid() || window_above(hwnd).is_none() {
        return;
    }
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// 浮层上的东西变了（抽屉开关、拖宽、提示来去、窗口大小变化）：
/// 面板跟着开 / 关，子控件摆好，窗口区域重算，重画
pub fn update() {
    let (hwnd, parent) = (WINDOW.with(Cell::get), PARENT.with(Cell::get));
    if hwnd.is_invalid() || parent.is_invalid() {
        return;
    }
    // 换了显示的抽屉。先做这一步：面板在 open / close 里改了状态、又触发 update 时，这边已经不在半途
    let shown = shown_drawer();
    if shown != SHOWN.with(Cell::get) {
        let old = SHOWN.with(|s| s.replace(shown));
        if let Some(old) = old {
            old.panel().close();
        }
        if let Some(new) = shown {
            new.panel().open();
        }
        // 抽屉打开时让浮层拿到键盘焦点：设置里的 Enter = 保存、Esc = 取消在浮层处理。
        // 焦点已经落在面板自己的输入控件上时不抢；关闭后焦点不能留在已经藏起来的浮层上
        if shown.is_some() {
            let focused = unsafe { GetFocus() };
            if !owns(focused) {
                win::set_focus(hwnd);
            }
        } else if old.is_some() && owns(unsafe { GetFocus() }) {
            crate::window::focus_page();
        }
    }
    let (w, h) = win::client_size(parent);
    let s = Scale::for_window(parent);
    let l = layout();
    let rects: Vec<RECT> = [
        l.bar.map(|(clip, _)| to_rect(s, clip)),
        l.drawer.map(|(_, r)| to_rect(s, r)),
        l.edge.map(|r| to_rect(s, r)),
        l.status.map(|(r, _)| to_rect(s, r)),
    ]
    .into_iter()
    .flatten()
    .collect();
    unsafe {
        // 大小位置跟着主窗口客户区
        let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    if let Some((kind, r)) = l.drawer {
        kind.panel().resize(drawer::body_rect(r), s);
    }
    if rects.is_empty() {
        unsafe {
            let _ = SetWindowRgn(hwnd, None, false);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return;
    }
    unsafe {
        // 区域 = 各部件的并集。拼好的区域交给系统（SetWindowRgn 之后不能再碰它），临时区域自己删
        let region = CreateRectRgnIndirect(&rects[0]);
        for r in &rects[1..] {
            let part = CreateRectRgnIndirect(r);
            CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
            let _ = DeleteObject(HGDIOBJ(part.0));
        }
        SetWindowRgn(hwnd, Some(region), false);
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
    raise();
    invalidate();
}

/// 浮层重画（面板改了自己的内容之后调用）
pub fn invalidate() {
    let hwnd = WINDOW.with(Cell::get);
    if !hwnd.is_invalid() {
        win::invalidate(hwnd);
    }
}

// ---- 拖宽时的示意线 ----

/// 示意线窗口的类名、它多宽（逻辑像素）
const GUIDE_CLASS: PCWSTR = w!("X1BrowserResizeGuide");
const GUIDE_W: f32 = 2.0;

/// 画布上的颜色（0xAARRGGBB）→ 画刷用的 COLORREF（0x00BBGGRR）
const fn colorref(c: gfx::Color) -> COLORREF {
    COLORREF((c & 0xFF) << 16 | (c & 0xFF00) | ((c >> 16) & 0xFF))
}

extern "system" fn guide_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // 它只是给人看的：鼠标落到它上面一律穿过去
    if msg == WM_NCHITTEST {
        return win::lresult(HTTRANSPARENT);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// 建示意线窗口：主窗口名下的一个弹出窗口，只有一条线那么宽，平时藏着。
/// 它得盖在页面上面，而页面是另一个进程的窗口，画不上去，所以单独开一个窗口。
/// 建不出来就没有示意线（拖宽照样能用，只是拖的时候没线看）
fn guide_create(owner: HWND) {
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(guide_proc),
        hInstance: win::instance(),
        hCursor: unsafe { LoadCursorW(None, IDC_SIZEWE).unwrap_or_default() },
        hbrBackground: unsafe { CreateSolidBrush(colorref(drawer::ACCENT)) },
        lpszClassName: GUIDE_CLASS,
        ..Default::default()
    };
    let hwnd = unsafe {
        if RegisterClassExW(&class) == 0 {
            return;
        }
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            GUIDE_CLASS,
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
        .unwrap_or_default()
    };
    GUIDE.with(|g| g.set(hwnd));
}

/// 把示意线摆到 `x`（逻辑像素，相对主窗口客户区）：抽屉的左缘松手后会落到这儿，线的右缘贴着它；
/// 竖向占满抽屉那么高。主窗口没显示时（自检）只摆位置不显示
fn guide_to(l: &Layout, x: f32) {
    let (guide, parent) = (GUIDE.with(Cell::get), PARENT.with(Cell::get));
    let Some((_, r)) = l.drawer else { return };
    if guide.is_invalid() || parent.is_invalid() {
        return;
    }
    let s = Scale::for_window(parent);
    let shown = unsafe { IsWindowVisible(parent).as_bool() };
    let mut origin = POINT::default();
    unsafe {
        let _ = ClientToScreen(parent, &mut origin);
    }
    let (y, h) = win::span(s, r.1, r.1 + r.3);
    let wide = s.px(GUIDE_W).max(1);
    let flags = SWP_NOZORDER | SWP_NOACTIVATE | if shown { SWP_SHOWWINDOW } else { SET_WINDOW_POS_FLAGS(0) };
    unsafe {
        let _ = SetWindowPos(guide, None, origin.x + s.px(x) - wide, origin.y + y, wide, h, flags);
    }
}

/// 示意线收走（松手了，或者拖动被打断）
fn guide_hide() {
    let guide = GUIDE.with(Cell::get);
    if !guide.is_invalid() {
        unsafe {
            let _ = ShowWindow(guide, SW_HIDE);
        }
    }
}

// ---- 绘制 ----

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let (w, h) = win::client_size(hwnd);
    if let Some(c) = Canvas::new(hdc, w, h) {
        draw(&c, hwnd);
        c.bit();
    }
    unsafe {
        let _ = EndPaint(hwnd, &mut ps);
    }
}

fn draw(c: &Canvas, hwnd: HWND) {
    let s = Scale::for_window(hwnd);
    let l = layout();
    let (hover, hot_edge) = MOUSE.with_borrow(|m| (m.hover, m.on_edge || m.dragging.is_some()));
    // 收藏栏先画：抽屉浮在它上面（自动隐藏的收藏栏和抽屉的顶边一样高）
    if let Some((clip, at)) = l.bar {
        bookmark_bar::render(c, s, at, clip, l.width);
    }
    if let Some((kind, r)) = l.drawer {
        drawer::render(c, s, kind, r, shell::drawer_pinned(), hover);
    }
    if let Some(r) = l.edge {
        // 调宽带的右缘、贴着抽屉的一条线；悬停时粗一倍、变蓝
        let x = s.px(r.0 + r.2);
        let (y, h) = win::span(s, r.1, r.1 + r.3);
        let wide = s.px(if hot_edge { 2.0 } else { 1.0 }).max(1);
        c.fill_at(x - wide, y, wide, h, if hot_edge { drawer::ACCENT } else { drawer::EDGE_LINE });
    }
    if let Some((r, text)) = l.status {
        draw_status(c, s, r, &text);
    }
}

/// 状态提示：右下角一枚浅色药丸
fn draw_status(c: &Canvas, s: Scale, r: Rect, text: &str) {
    let rect = to_rect(s, r);
    let (x, y) = (rect.left, rect.top);
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    c.fill_round(x, y, w, h, h / 2, gfx::rgb(0xF1, 0xF3, 0xF4));
    c.stroke_round(x, y, w, h, h / 2, gfx::rgb(0xD9, 0xDC, 0xDF));
    let font = Font::ui(12.0 * s.0);
    let pad = s.px(12.0);
    let text = c.ellipsis(text, (w - pad * 2) as f32, font);
    c.text_in(
        &text,
        RECT { left: x + pad, top: y, right: x + w - pad, bottom: y + h },
        font,
        gfx::rgb(0x3C, 0x40, 0x43),
        Canvas::CENTER,
    );
}

// ---- 窗口过程 ----

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::window::set_context(PARENT.with(Cell::get));
    if msg == WM_NOTIFY && crate::tooltip::notify(hwnd, lp) {
        return win::OK;
    }
    match msg {
        // 整块画进内存位图再贴上去，背景不用系统擦
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            return win::OK;
        }
        WM_NCHITTEST => return on_hit_test(hwnd, wp, lp),
        WM_SETCURSOR => {
            if let Some(r) = on_set_cursor(hwnd, lp) {
                return r;
            }
        }
        WM_MOUSEMOVE => {
            on_mouse_move(hwnd, Some(logical(hwnd, win::pos(lp))));
            return win::OK;
        }
        WM_MOUSELEAVE => {
            on_mouse_leave(hwnd);
            return win::OK;
        }
        WM_LBUTTONDOWN => {
            on_left_down(hwnd, win::pos(lp));
            return win::OK;
        }
        // 右键：收藏栏上的按钮有菜单；面板里的内容也有（收藏的右键菜单）
        WM_RBUTTONDOWN => {
            let (x, y) = logical(hwnd, win::pos(lp));
            let l = layout();
            if bar_at(&l, x, y) && bookmark_bar::on_right_down(x, y) {
                return win::OK;
            }
            to_panel(&l, Msg::Right, x, y);
            return win::OK;
        }
        WM_LBUTTONUP => {
            on_left_up(hwnd, win::pos(lp));
            return win::OK;
        }
        // 失去鼠标捕获（别处抢走了）：按着的、拖着的都作废
        WM_CAPTURECHANGED => {
            reset_press();
            return win::OK;
        }
        WM_MOUSEWHEEL => {
            on_wheel(hwnd, wp, lp);
            return win::OK;
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if on_key(wp) {
                return win::OK;
            }
        }
        // 面板的子控件（搜索框）问「文字画成什么颜色、背景刷什么」
        WM_CTLCOLOREDIT => {
            let ctrl = HWND(lp.0 as isize as *mut c_void);
            if let Some(brush) = drawer::control_colors(HDC(wp.0 as *mut c_void), ctrl) {
                return LRESULT(brush.0 as isize);
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

// ---- 鼠标 / 键盘 ----

/// 客户区坐标（设备像素）→ 逻辑坐标
fn logical(hwnd: HWND, at: (i32, i32)) -> (f32, f32) {
    let s = Scale::for_window(hwnd);
    (at.0 as f32 / s.0, at.1 as f32 / s.0)
}

/// (x, y) 落在抽屉标题栏的哪个按钮上
fn header_at(l: &Layout, x: f32, y: f32) -> Option<HeaderHit> {
    let (kind, r) = l.drawer?;
    if y < r.1 || y >= r.1 + drawer::HEADER_H {
        return None;
    }
    drawer::header_hit(x - r.0, y - r.1, r.2, kind.has_clear_all())
}

/// (x, y) 是不是点在露出来的收藏栏上。抽屉画在它上面：落在抽屉里的地方归抽屉
fn bar_at(l: &Layout, x: f32, y: f32) -> bool {
    let on_bar = l.bar.is_some_and(|(clip, _)| drawer::contains(clip, x, y));
    let on_drawer = l.drawer.is_some_and(|(_, r)| drawer::contains(r, x, y));
    on_bar && !on_drawer
}

/// 鼠标不在收藏栏上了：悬停清掉。返回有没有东西可清
fn leave_bar(l: &Layout, x: f32, y: f32) -> bool {
    !bar_at(l, x, y) && bookmark_bar::clear_hover()
}

/// 把鼠标事件交给面板；面板变了就重画
fn to_panel(l: &Layout, msg: Msg, x: f32, y: f32) {
    if let Some((kind, r)) = l.drawer {
        if kind.panel().mouse(msg, x, y, drawer::body_rect(r)) {
            invalidate();
        }
    }
}

/// 鼠标离开窗口时要有通知，好把悬停高亮清掉
fn track_leave(hwnd: HWND) {
    MOUSE.with_borrow_mut(|m| {
        if m.tracking {
            return;
        }
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        m.tracking = unsafe { TrackMouseEvent(&mut tme).is_ok() };
    });
}

fn on_mouse_move(hwnd: HWND, at: Option<(f32, f32)>) {
    track_leave(hwnd);
    let Some((x, y)) = at else { return };
    let l = layout();
    let mut changed = false;
    let drag = MOUSE.with_borrow_mut(|m| {
        let header = header_at(&l, x, y);
        let on_edge = m.dragging.is_none() && l.edge.is_some_and(|r| drawer::contains(r, x, y));
        if m.hover != header {
            m.hover = header;
            changed = true;
        }
        if m.on_edge != on_edge {
            m.on_edge = on_edge;
            changed = true;
        }
        m.dragging
    });
    if let Some(drag) = drag {
        // 往左拖是拉宽。拖的过程中只挪示意线，抽屉和页面都不动：鼠标每动一下就重排一遍，
        // 页面跟不上，会拖出一串影子。宽度等松手再改（见 on_left_up）
        let target = shell::clamped_drawer_width(drag.kind, drag.start_w - (x - drag.start_x), l.width) as f32;
        if target != drag.target {
            MOUSE.with_borrow_mut(|m| {
                if let Some(d) = m.dragging.as_mut() {
                    d.target = target;
                }
            });
            guide_to(&l, l.width - target);
        }
    } else {
        // 收藏栏：悬停高亮；鼠标在栏上这件事也告诉它（自动隐藏的靠这个保持展开）
        let on_bar = bar_at(&l, x, y);
        if on_bar {
            changed |= bookmark_bar::on_move(x, y);
        } else {
            changed |= leave_bar(&l, x, y);
        }
        to_panel(&l, Msg::Move, x, y);
    }
    if changed {
        invalidate();
    }
}

fn on_mouse_leave(hwnd: HWND) {
    MOUSE.with_borrow_mut(|m| m.tracking = false);
    clear_hover();
    // 走到了页面的子窗口上：收藏栏的悬停也要清
    if bookmark_bar::clear_hover() {
        invalidate();
    }
    // 「离开」不带坐标：拿鼠标此刻的位置
    if let Some(at) = win::cursor_in(hwnd) {
        let (x, y) = logical(hwnd, at);
        to_panel(&layout(), Msg::Leave, x, y);
    }
}

fn clear_hover() {
    let had = MOUSE.with_borrow_mut(|m| {
        let had = m.hover.is_some() || m.on_edge;
        m.hover = None;
        m.on_edge = false;
        had
    });
    if had {
        invalidate();
    }
}

/// 轮询时的兜底：鼠标移到了页面的子窗口上，浮层收不到移动消息，悬停高亮要靠这里清。
/// 主窗口的轮询定时器里调用
pub fn hover_check() {
    let hwnd = WINDOW.with(Cell::get);
    if hwnd.is_invalid() {
        return;
    }
    let hovering = MOUSE.with_borrow(|m| m.hover.is_some() || m.on_edge);
    if !hovering {
        return;
    }
    // 按住的时候（拖宽、按着标题栏按钮）位置由移动消息跟着走，不动它
    if MOUSE.with_borrow(|m| m.pressed.is_some() || m.dragging.is_some()) {
        return;
    }
    let Some((x, y)) = win::cursor_in(hwnd) else { return };
    let (x, y) = logical(hwnd, (x, y));
    let l = layout();
    let keep = header_at(&l, x, y).is_some() || l.edge.is_some_and(|r| drawer::contains(r, x, y));
    if !keep {
        clear_hover();
    }
    // 收藏栏上的悬停高亮同理
    if leave_bar(&l, x, y) {
        invalidate();
    }
}

/// 按下：`at` 是消息带的客户区坐标（设备像素）
fn on_left_down(hwnd: HWND, at: (i32, i32)) {
    let (x, y) = logical(hwnd, at);
    let l = layout();
    if l.edge.is_some_and(|r| drawer::contains(r, x, y)) {
        let started = MOUSE.with_borrow_mut(|m| {
            m.dragging = shell::begin_drawer_resize().map(|(kind, w)| Drag { kind, start_x: x, start_w: w, target: w });
            m.dragging
        });
        if let Some(drag) = started {
            unsafe {
                SetCapture(hwnd);
            }
            // 示意线先落在抽屉现在的左缘上
            guide_to(&l, l.width - drag.target);
        }
        return;
    }
    if let Some(hit) = header_at(&l, x, y) {
        unsafe {
            SetCapture(hwnd);
        }
        MOUSE.with_borrow_mut(|m| m.pressed = Some(hit));
        invalidate();
        return;
    }
    // 收藏栏的按钮：点没点中由它自己记着，浮层只管按住鼠标（挪出去再松开也不算点击）
    if bar_at(&l, x, y) && bookmark_bar::on_left_down(x, y) {
        unsafe {
            SetCapture(hwnd);
        }
        MOUSE.with_borrow_mut(|m| m.bar_pressed = true);
        return;
    }
    to_panel(&l, Msg::Down, x, y);
}

fn on_left_up(hwnd: HWND, at: (i32, i32)) {
    let (x, y) = logical(hwnd, at);
    let (dragging, pressed, bar_pressed) = MOUSE.with_borrow(|m| (m.dragging, m.pressed, m.bar_pressed));
    if let Some(drag) = dragging {
        // 释放捕获会送来 WM_CAPTURECHANGED，把拖动状态清掉、示意线收走。
        // 捕获本来就不在手上时没有那条消息，自己再收一遍尾（收两遍没有副作用）
        release();
        reset_press();
        // 松手才真的改宽度：抽屉和页面只重排这一次。没挪过就不动它
        if drag.target != drag.start_w {
            shell::resize_drawer(drag.kind, drag.target);
        }
        // 拖完才把宽度写进设置
        shell::save_prefs();
        return;
    }
    if let Some(pressed) = pressed {
        release();
        // 按下和抬起在同一个按钮上才算点击
        if header_at(&layout(), x, y) == Some(pressed) {
            activate(pressed);
        }
        invalidate();
        return;
    }
    if bar_pressed {
        MOUSE.with_borrow_mut(|m| m.bar_pressed = false);
        let click = bookmark_bar::take_click(x, y);
        // 先放开捕获再执行：放开会送来 WM_CAPTURECHANGED，点中的那一下已经取出来了
        release();
        if let Some(hit) = click {
            bookmark_bar::activate(hit);
        }
        invalidate();
        return;
    }
    to_panel(&layout(), Msg::Up, x, y);
}

fn release() {
    unsafe {
        let _ = ReleaseCapture();
    }
}

/// 失去捕获：按着的、拖着的都作废，面板里的拖动也通知到。
/// 拖宽拖到一半断了：宽度不改，示意线收走
fn reset_press() {
    let had = MOUSE.with_borrow_mut(|m| {
        let had = m.pressed.is_some() || m.dragging.is_some() || m.bar_pressed;
        m.pressed = None;
        m.dragging = None;
        m.bar_pressed = false;
        had
    });
    guide_hide();
    bookmark_bar::cancel_press();
    let l = layout();
    let panel_changed = l.drawer.is_some_and(|(kind, r)| kind.panel().mouse(Msg::Cancel, 0.0, 0.0, drawer::body_rect(r)));
    if had || panel_changed {
        invalidate();
    }
}

fn activate(hit: HeaderHit) {
    match hit {
        HeaderHit::Pin => shell::set_drawer_pinned(!shell::drawer_pinned()),
        HeaderHit::Close => shell::hide_drawer(),
        HeaderHit::ClearAll => shell::clear_drawer(),
    }
    // 抽屉的位置、大小可能变了：悬停状态作废，等下一次移动重算
    clear_hover();
}

/// 滚轮消息带的是屏幕坐标，换成客户区的逻辑坐标再交给面板（列表滚动由面板自己管）
fn on_wheel(hwnd: HWND, wp: WPARAM, lp: LPARAM) {
    let (x, y) = win::pos(lp);
    let mut pt = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    let (x, y) = logical(hwnd, (pt.x, pt.y));
    let notches = (wp.0 >> 16) as u16 as i16 as f32 / 120.0;
    to_panel(&layout(), Msg::Wheel(notches), x, y);
}

/// 浮层只在它画了东西的地方挡鼠标：窗口区域之外的，系统已经判给下面的窗口了。
/// 这里只剩状态提示要放行——它只是给人看的一行字，点它应该点到页面
fn on_hit_test(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let base = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, wp, lp) };
    if base.0 != HTCLIENT as isize {
        return base;
    }
    // 这条消息带的是屏幕坐标
    let (x, y) = win::pos(lp);
    let mut pt = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    let (x, y) = logical(hwnd, (pt.x, pt.y));
    if layout().status.is_some_and(|(r, _)| drawer::contains(r, x, y)) {
        return win::lresult(HTTRANSPARENT);
    }
    base
}

/// 鼠标在浮层上时的光标：调宽带是左右箭头，点得着的东西是手形，其余交给缺省处理（普通箭头）
fn on_set_cursor(hwnd: HWND, lp: LPARAM) -> Option<LRESULT> {
    // lParam 低位是命中结果：只有客户区归这里管
    if lp.0 as u32 & 0xFFFF != HTCLIENT as u32 {
        return None;
    }
    let mut pt = POINT::default();
    let at = unsafe {
        let _ = GetCursorPos(&mut pt);
        let _ = ScreenToClient(hwnd, &mut pt);
        logical(hwnd, (pt.x, pt.y))
    };
    let l = layout();
    // 拖宽的时候抽屉不跟着鼠标走：指到页面上了也还是左右箭头
    let on_edge = MOUSE.with_borrow(|m| m.dragging.is_some()) || l.edge.is_some_and(|r| drawer::contains(r, at.0, at.1));
    let on_header = header_at(&l, at.0, at.1).is_some();
    let on_hand = l.drawer.is_some_and(|(kind, r)| kind.panel().hand(at.0, at.1, drawer::body_rect(r)));
    // 收藏栏上的按钮也是点得着的东西
    let on_bar = bar_at(&l, at.0, at.1) && bookmark_bar::hit_test(at.0, at.1).is_some();
    let cursor = if on_edge {
        IDC_SIZEWE
    } else if on_header || on_hand || on_bar {
        IDC_HAND
    } else {
        return None;
    };
    unsafe {
        if let Ok(loaded) = LoadCursorW(None, cursor) {
            SetCursor(Some(loaded));
        }
    }
    Some(LRESULT(1))
}

/// 浮层自己有焦点时的按键。面板的输入框（搜索框）有焦点时由它先处理
fn on_key(wp: WPARAM) -> bool {
    let key = VIRTUAL_KEY(wp.0 as u16);
    if key == VK_ESCAPE {
        shell::hide_drawer();
        return true;
    }
    // 设置抽屉开着：回车 = 保存（焦点在输入框里时由输入框自己转过来）
    if key == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN && shell::visible_drawer() == Some(Drawer::Settings) {
        crate::settings_panel::panel().save();
        return true;
    }
    match crate::window::shortcut(wp.0 as u16 as i32) {
        Some((action, arg)) => {
            shell::post_arg(action, arg);
            true
        }
        None => false,
    }
}

// ---- 给自检程序用的入口（examples/drawer_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    fn overlay() -> HWND {
        WINDOW.with(Cell::get)
    }

    fn mouse(msg: u32, x: f32, y: f32) {
        let s = Scale::for_window(overlay());
        unsafe {
            SendMessageW(overlay(), msg, Some(WPARAM(0)), Some(win::mk_pos(s.px(x), s.px(y))));
        }
    }

    /// 浮层此刻显不显示
    pub fn visible() -> bool {
        is_shown()
    }

    /// Z 序：浮层上面没有别的兄弟窗口（没被页面的子窗口盖住）
    pub fn on_top() -> bool {
        !overlay().is_invalid() && window_above(overlay()).is_none()
    }

    /// 此刻的布局：(抽屉, 它的矩形)、调宽带的矩形、状态提示的矩形（逻辑像素，相对窗口左上角）
    pub fn parts() -> (Option<(Drawer, Rect)>, Option<Rect>, Option<Rect>) {
        let l = layout();
        (l.drawer, l.edge, l.status.map(|(r, _)| r))
    }

    /// 此刻露出来的收藏栏（逻辑坐标，相对窗口左上角）；收着的时候是 None
    pub fn bar() -> Option<Rect> {
        layout().bar.map(|(clip, _)| clip)
    }

    /// (x, y) 在不在浮层的窗口区域里（区域之外鼠标穿到页面）
    pub fn in_region(x: f32, y: f32) -> bool {
        let s = Scale::for_window(overlay());
        unsafe {
            // 先给一个空区域，GetWindowRgn 会把它换成窗口区域的拷贝
            let region = CreateRectRgnIndirect(&RECT::default());
            // 返回 0 = 没设区域
            let kind = GetWindowRgn(overlay(), region).0;
            let inside = kind != 0 && PtInRegion(region, s.px(x), s.px(y)).as_bool();
            let _ = DeleteObject(HGDIOBJ(region.0));
            inside
        }
    }

    /// 问浮层的窗口过程：(x, y) 处算什么（HTCLIENT / HTTRANSPARENT）
    pub fn hit_test(x: f32, y: f32) -> i32 {
        let s = Scale::for_window(overlay());
        let mut pt = POINT { x: s.px(x), y: s.px(y) };
        unsafe {
            let _ = ClientToScreen(overlay(), &mut pt);
            SendMessageW(overlay(), WM_NCHITTEST, Some(WPARAM(0)), Some(win::mk_pos(pt.x, pt.y))).0 as i32
        }
    }

    /// 鼠标移到浮层的 (x, y)（逻辑坐标，相对窗口左上角；和主窗口用的是同一套坐标）
    pub fn move_to(x: f32, y: f32) {
        mouse(WM_MOUSEMOVE, x, y);
    }

    pub fn left_down(x: f32, y: f32) {
        mouse(WM_LBUTTONDOWN, x, y);
    }

    pub fn left_up(x: f32, y: f32) {
        mouse(WM_LBUTTONUP, x, y);
    }

    /// 在浮层的 (x, y) 点一下左键
    pub fn click(x: f32, y: f32) {
        move_to(x, y);
        left_down(x, y);
        left_up(x, y);
    }

    /// 按住左键从 (x, y) 拖到 (x2, y2) 再松开
    pub fn drag(x: f32, y: f32, x2: f32, y2: f32) {
        move_to(x, y);
        left_down(x, y);
        for i in 1..=4 {
            let t = i as f32 / 4.0;
            move_to(x + (x2 - x) * t, y + (y2 - y) * t);
        }
        left_up(x2, y2);
    }

    /// 鼠标捕获被别处抢走了（拖到一半 Alt+Tab 之类）
    pub fn capture_lost() {
        unsafe {
            SendMessageW(overlay(), WM_CAPTURECHANGED, Some(WPARAM(0)), Some(LPARAM(0)));
        }
    }

    /// 把浮层此刻的样子离屏画出来存成 PNG（人工核对用）：和上屏是同一个画法，按此刻的缩放画。
    /// 自检的窗口不上屏，要看它画成什么样只能这样取
    pub fn snapshot(path: &str) -> bool {
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        let hwnd = overlay();
        if hwnd.is_invalid() {
            return false;
        }
        let (w, h) = win::client_size(hwnd);
        let screen = unsafe { GetDC(None) };
        let made = Canvas::new(screen, w, h);
        unsafe {
            let _ = ReleaseDC(None, screen);
        }
        let Some(c) = made else { return false };
        c.clear(gfx::rgb(0xE8, 0xEA, 0xED));
        draw(&c, hwnd);
        c.save_png(path)
    }

    /// 拖宽时的示意线：(线的右缘, 顶边, 高度)（逻辑像素，相对窗口左上角）。没在拖宽是 None
    pub fn guide() -> Option<(f32, f32, f32)> {
        if MOUSE.with_borrow(|m| m.dragging.is_none()) {
            return None;
        }
        let (guide, parent) = (GUIDE.with(Cell::get), PARENT.with(Cell::get));
        if guide.is_invalid() || parent.is_invalid() {
            return None;
        }
        let (mut r, mut origin) = (RECT::default(), POINT::default());
        unsafe {
            let _ = GetWindowRect(guide, &mut r);
            let _ = ClientToScreen(parent, &mut origin);
        }
        let s = Scale::for_window(parent);
        Some((s.logical(r.right - origin.x), s.logical(r.top - origin.y), s.logical(r.bottom - r.top)))
    }

    /// 往浮层发一个按键
    pub fn key(vk: VIRTUAL_KEY) {
        unsafe {
            SendMessageW(overlay(), WM_KEYDOWN, Some(WPARAM(vk.0 as usize)), Some(LPARAM(0)));
        }
    }

    /// 在浮层的 (x, y) 滚滚轮：一格是 120（向上为正）。滚轮消息带的是屏幕坐标，这里换算好
    pub fn wheel(x: f32, y: f32, delta: i32) {
        let s = Scale::for_window(overlay());
        let mut pt = POINT { x: s.px(x), y: s.px(y) };
        unsafe {
            let _ = ClientToScreen(overlay(), &mut pt);
            let wp = WPARAM((delta as u16 as usize) << 16);
            SendMessageW(overlay(), WM_MOUSEWHEEL, Some(wp), Some(win::mk_pos(pt.x, pt.y)));
        }
    }

    /// (标题栏上悬停的按钮, 鼠标在调宽带上)
    pub fn hover() -> (Option<HeaderHit>, bool) {
        MOUSE.with_borrow(|m| (m.hover, m.on_edge))
    }
}
