//! 主窗口：自绘边框（标签栏就是标题栏）、绘制、鼠标与键盘、定时器。
//! 浏览器状态与动作在 shell.rs，这里只管「窗口上发生了什么」和「把状态画出来」。
//!
//! 窗口保留系统的 WS_OVERLAPPEDWINDOW：最小化 / 最大化的动画、贴靠、拖到屏幕顶端最大化都照常，
//! 只是标准边框不再画出来。WM_NCCALCSIZE 让客户区占满窗口矩形（左右下留出看不见的调整边）；
//! WM_NCHITTEST 把标签栏的空白处报成标题栏（HTCAPTION：拖动、贴靠、双击最大化由系统管），
//! 标签和窗口按钮则自己处理。页面由 WebView2 的子窗口显示，自绘的只有标签栏和工具栏。

use crate::address;
use crate::bookmark_bar;
use crate::downloads;
use crate::gfx::{self, Canvas, Font};
use crate::overlay;
use crate::shell::{self, Action};
use crate::tabbar::{self, Target};
use crate::tear_preview;
use crate::toolbar::{self, Hit};
use crate::win::{self, Scale};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM, ERROR_ALREADY_EXISTS};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, GetMonitorInfoW, MonitorFromWindow, HDC, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 定时器：状态轮询
const TIMER_POLL: usize = 1;
/// 定时器：状态提示到期（一次性的，每来一条新提示就重设）
const TIMER_STATUS: usize = 2;
/// 定时器：收藏栏滑出 / 收回的动画（只在滑动期间跑）
const TIMER_BAR: usize = 3;
/// 投递动作用的消息号（shell::Action 从 WebView2 回调、地址栏、快捷键来到窗口过程）
pub const WM_ACTION: u32 = WM_APP + 1;
/// 绑定里没有的消息
const WM_MOUSELEAVE: u32 = 0x02A3;
/// 窗口最小尺寸（逻辑像素）：再窄，右边的按钮就挤到地址栏上了
const MIN_W: f32 = 560.0;
const MIN_H: f32 = 340.0;
const CLASS_NAME: PCWSTR = w!("X1BrowserWindow");
/// 状态提示停留多久
const STATUS_MS: u32 = 3_000;

/// 只跟「鼠标现在指着什么、按着什么」有关的状态，浏览器状态一概不在这里
struct Ui {
    /// 标签栏上悬停 / 按着的点击目标
    hover_tab: Target,
    pressed_tab: Target,
    /// 工具栏上悬停 / 按着的目标
    hover_tool: Hit,
    pressed_tool: Hit,
    /// 按下标签时的位置：(下标, x, y)。移动超过阈值才开始拖
    press_at: Option<(usize, f32, f32)>,
    /// 拖动中的标签：(下标, 左边缘的 x)
    drag: Option<(usize, f32)>,
    /// 拖动时抓住的位置离标签左边缘多远
    drag_grab: f32,
    /// 拖出标签栏上下缘后进入待撕离；回到栏内松手就取消
    tear: bool,
    /// 指针落在另一个窗口的标签栏上：(目标窗口, 插入下标)
    merge_target: Option<(HWND, usize)>,
    /// 标签栏的横向滚动距离（逻辑像素）：标签放不下时用
    scroll: f32,
    /// F11 全屏
    fullscreen: bool,
    /// 进 F11 全屏之前的窗口位置，退出时还原
    saved_placement: Option<WINDOWPLACEMENT>,
    /// 「鼠标离开」的监视开着没有：客户区、非客户区（标签栏空白处报的是标题栏）各一份
    tracking_client: bool,
    tracking_nc: bool,
}

impl Ui {
    fn new() -> Self {
        Ui {
            hover_tab: Target::None,
            pressed_tab: Target::None,
            hover_tool: Hit::None,
            pressed_tool: Hit::None,
            press_at: None,
            drag: None,
            drag_grab: 0.0,
            tear: false,
            merge_target: None,
            scroll: 0.0,
            fullscreen: false,
            saved_placement: None,
            tracking_client: false,
            tracking_nc: false,
        }
    }
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::new());
    /// 每个主窗口的 Ui：切窗时换出当前、换入目标，保持现有绘制和命中代码不用改
    static UIS: RefCell<HashMap<isize, Ui>> = RefCell::new(HashMap::new());
    static ADDRESSES: RefCell<HashMap<isize, HWND>> = RefCell::new(HashMap::new());
    static INSTANCE: Cell<Option<HANDLE>> = const { Cell::new(None) };
    /// 自检用进程专属互斥体，不能碰用户正在运行的正式实例
    static TEST_INSTANCE: Cell<bool> = const { Cell::new(false) };
    static MOUSE_HOOK: Cell<Option<HHOOK>> = const { Cell::new(None) };
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static ADDRESS: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    // 自检定住的「指针底下压着哪个窗口」（None = 问系统），见 testing::pin_cursor_over
    static CURSOR_OVER: Cell<Option<HWND>> = const { Cell::new(None) };
}

/// 窗口过程到现在处理过多少条「离开」通知：自检靠它发现消息风暴（见 start_selftest）
static LEAVE_NOTES: AtomicUsize = AtomicUsize::new(0);

fn hwnd() -> HWND {
    WINDOW.with(Cell::get)
}

/// 当前主窗口的标识（也是各面板按窗口取实例的键）
pub fn context_id() -> isize {
    hwnd().0 as isize
}

/// 主窗口 / 浮层收到消息先切到所属窗口：Ui、地址栏、Shell、浮层和面板都按这个 ID 取。
/// 同一个 UI 线程里只有当前上下文，切走前把当前状态存回各自的表
pub fn set_context(hwnd: HWND) {
    if hwnd.is_invalid() || context_id() == hwnd.0 as isize {
        return;
    }
    let next = hwnd.0 as isize;
    let previous = context_id();
    UI.with_borrow_mut(|current| {
        UIS.with_borrow_mut(|states| {
            if previous != 0 {
                states.insert(previous, std::mem::replace(current, Ui::new()));
            }
            *current = states.remove(&next).unwrap_or_else(Ui::new);
        });
    });
    WINDOW.with(|slot| slot.set(hwnd));
    ADDRESS.with(|slot| slot.set(ADDRESSES.with_borrow(|items| items.get(&next).copied().unwrap_or_default())));
    MAIN_WINDOW.store(hwnd.0, Ordering::Relaxed);
    shell::activate_window(hwnd);
    address::set_context(next);
    bookmark_bar::set_context(next);
    overlay::set_context(next);
}

/// WM_CREATE 里地址栏建好之后登记：以后切回这个窗口时还原它的 EDIT 控件
fn register_address(hwnd: HWND, edit: HWND) {
    ADDRESSES.with_borrow_mut(|items| items.insert(hwnd.0 as isize, edit));
    ADDRESS.with(|slot| slot.set(edit));
}

/// 主窗口的句柄，哪个线程都问得到。thread_local 那一份只有主线程有：后台线程要给主线程捎话
/// （规则编译完了）得靠它
static MAIN_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// 主窗口
pub fn window() -> HWND {
    hwnd()
}

fn address_hwnd() -> HWND {
    ADDRESS.with(Cell::get)
}

/// F11 全屏，或者网页自己进了全屏：界面上只剩页面
pub fn fullscreen() -> bool {
    UI.with_borrow(|ui| ui.fullscreen) || shell::page_fullscreen()
}

/// 浮层上的东西变了（抽屉开关、提示来去）
pub fn overlay_changed() {
    overlay::update();
}

/// 页面的子窗口刚换了显示状态：把它上面的浮层再提到最上
pub fn raise_overlay() {
    overlay::raise();
}

/// 一条状态提示刚出现 / 刚换：到点撤掉
pub fn status_timer() {
    win::set_timer(hwnd(), TIMER_STATUS, STATUS_MS);
}

/// 收藏栏的滑动动画开跑 / 停下。定时器挂在主窗口上，每拍调用 bookmark_bar::tick
pub fn bar_timer(on: bool) {
    if on {
        win::set_timer(hwnd(), TIMER_BAR, 1000 / 60);
    } else {
        win::kill_timer(hwnd(), TIMER_BAR);
    }
}

/// 问一句「要不要做」（系统消息框，是 = 做）。破坏性的操作默认落在「否」上
pub fn confirm(title: &str, text: &str) -> bool {
    let (text, title) = (win::wide(text), win::wide(title));
    unsafe {
        MessageBoxW(Some(hwnd()), PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2)
            == IDYES
    }
}

/// 提示一句（系统消息框，只有「确定」）
pub fn alert(title: &str, text: &str) {
    crate::dialog::alert(hwnd(), title, text);
}

/// 页面区域的顶边（设备像素）。全屏时界面收起来，页面从窗口顶边开始；
/// 收藏栏常显时占着一行，页面在它下面
pub fn content_top() -> i32 {
    if fullscreen() {
        return 0;
    }
    Scale::for_window(hwnd()).px(tabbar::TABBAR_H + toolbar::TOOLBAR_H + bookmark_bar::content_extra())
}

/// 给窗口过程投递一条消息
pub fn post_message(msg: u32, wparam: usize, lparam: isize) -> bool {
    let mut target = hwnd();
    if target.is_invalid() {
        target = HWND(MAIN_WINDOW.load(Ordering::Relaxed));
    }
    if target.is_invalid() {
        return false;
    }
    unsafe { PostMessageW(Some(target), msg, WPARAM(wparam), LPARAM(lparam)).is_ok() }
}

/// 自绘区域（标签栏 + 工具栏）变了：重画这一块
pub fn chrome_changed() {
    let hwnd = hwnd();
    let (w, h) = win::client_size(hwnd);
    let bottom = Scale::for_window(hwnd).px(tabbar::TABBAR_H + toolbar::TOOLBAR_H).min(h);
    win::invalidate_rect(hwnd, Some(&RECT { left: 0, top: 0, right: w, bottom }));
}

/// 布局可能变了（页面全屏进出、页面引擎就绪）：重新摆地址栏和页面，整窗重画
pub fn content_changed() {
    layout(hwnd());
    win::invalidate(hwnd());
}

/// 页面的地址写进地址栏。用户改过、还没提交时不碰
pub fn set_address(text: &str) {
    if address::user_editing() {
        return;
    }
    replace_address(text);
}

/// 不管是不是在输入，地址栏都换成这段文字（还原、切换标签）
pub fn replace_address(text: &str) {
    let edit = address_hwnd();
    if edit.is_invalid() || win::window_text(edit) == text {
        return;
    }
    address::programmatic(true);
    win::set_window_text(edit, text);
    address::programmatic(false);
    // 没有内容时把控件藏起来，底板上画提示
    show_address(edit, !text.is_empty());
    if !address::focused() {
        address::rewind(edit);
    }
    chrome_changed();
}

/// 窗口标题：标题栏上看不见它，任务栏和 Alt+Tab 上显示的是它
pub fn set_title(text: &str) {
    win::set_window_text(hwnd(), text);
}

/// 焦点交给当前标签的页面；页面还没建好就留在窗口上
pub fn focus_page() {
    shell::with_shell(|sh| {
        if let Some(tab) = sh.current_tab() {
            let wv = tab.webview.borrow();
            if let Some(wv) = wv.as_ref() {
                wv.focus();
            }
        }
    });
}

/// 焦点交给地址栏：控件第一次拿到焦点时自己会全选（点地址栏底板、页面里按 Tab 走到头）；
/// 已经聚焦时不动光标位置
pub fn focus_address() {
    focus_address_inner(false);
}

/// 焦点交给地址栏，并且一定全选：新标签、Ctrl+L、刚启动——接着敲的地址是替换而不是接在前面。
/// 焦点本来就在地址栏上时不会再有 WM_SETFOCUS，控件「聚焦时全选」那一下轮不到，得自己补
pub fn focus_address_all() {
    focus_address_inner(true);
}

fn focus_address_inner(select_all_anyway: bool) {
    let edit = address_hwnd();
    if edit.is_invalid() || fullscreen() {
        return;
    }
    // 没有内容时控件是藏着的：藏着的窗口拿不到焦点，先显示
    show_address(edit, true);
    win::set_focus(edit);
    if select_all_anyway && address::focused() {
        address::select_all(edit);
    }
}

/// 地址栏拿到 / 失去焦点（address.rs 调用）
pub fn address_focus(focused: bool) {
    // 焦点进出都是一次新的编辑：聚焦时全选还没输入，失焦后由 address_blur 还原
    address::end_edit();
    chrome_changed();
    if !focused {
        shell::address_blur();
    }
}

/// 关窗口 = 退出
pub fn quit() {
    post_message(WM_CLOSE, 0, 0);
}

fn show_address(edit: HWND, show: bool) {
    unsafe {
        let _ = ShowWindow(edit, if show { SW_SHOWNA } else { SW_HIDE });
    }
}

/// 第二次启动：已有实例就把它的主窗口还原并置前，返回 true；否则留下互斥体，按新实例启动
pub fn activate_existing() -> bool {
    let testing = TEST_INSTANCE.with(Cell::get) || std::env::var_os("LITE_SELFTEST_DIR").is_some();
    let name = if testing {
        format!("Local\\X1Browser-selftest-{}", std::process::id())
    } else {
        "Local\\X1Browser".to_string()
    };
    let name = win::wide(&name);
    let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())).unwrap_or_default() };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // 自检只验证互斥语义，不能 FindWindow 到正式实例，也不能把隐藏窗还原上屏
        if testing {
            return true;
        }
        if let Ok(hwnd) = unsafe { FindWindowW(CLASS_NAME, PCWSTR::null()) } {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return true;
        }
        // 互斥体还在但窗口还没建出来：当作新实例，不抢已有实例的启动过程
        return false;
    }
    INSTANCE.with(|slot| slot.set(Some(handle)));
    false
}

/// 可执行文件里的应用图标（build.rs 写入的 ID 1）。LR_SHARED 由系统管理，不用销毁
fn app_icon(small: bool) -> HICON {
    let (width, height) = if small {
        unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) }
    } else {
        unsafe { (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON)) }
    };
    // MAKEINTRESOURCEW(1)：数值资源 ID 直接放在指针的低位，不是字符串地址
    let id = PCWSTR(1 as *const u16);
    unsafe {
        LoadImageW(Some(win::instance()), id, IMAGE_ICON, width, height, LR_SHARED)
            .map(|handle| HICON(handle.0))
            .unwrap_or_default()
    }
}

/// 建窗口；初始地址（命令行参数）由 shell 打开。失败返回 false。
/// `show`：false = 窗口留在后台不上屏（给自检用）
pub fn create(initial: Option<String>, show: bool) -> bool {
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: win::instance(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hIcon: app_icon(false),
        hIconSm: app_icon(true),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    // 类已经注册过时 RegisterClassExW 返回 0；多窗口要允许继续建，真正建窗失败再由 CreateWindowExW 报
    unsafe {
        let _ = RegisterClassExW(&class);
    }
    let s = Scale(unsafe { GetDpiForSystem() } as f32 / 96.0);
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!("X1 Browser"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            s.px(1200.0),
            s.px(800.0),
            None,
            None,
            Some(win::instance()),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(e) => {
            eprintln!("[window] 建主窗口失败：{e:?}");
            return false;
        }
    };
    // Win11 的圆角窗口。Win10 没有这个属性，设置失败不要紧
    let round = DWMWCP_ROUND.0;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
    shell::start(initial);
    if !show {
        return true;
    }
    win::show_window(hwnd, SW_SHOW);
    // 起始页是空白的：下一步多半是输地址，焦点放地址栏（整段选中，直接敲就是替换）
    focus_address_all();
    true
}

// ---- 窗口过程 ----

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // 每条消息先找回它属于哪个窗口；回调可能在另一个窗口刚操作过之后到达
    set_context(hwnd);
    if log_mouse() > 0 {
        note_mouse_msg(msg, wp, lp);
    }
    match msg {
        WM_NCCALCSIZE => return on_nccalcsize(hwnd, wp, lp),
        WM_NCHITTEST => {
            let hit = on_nchittest(hwnd, wp, lp);
            if log_mouse() == 2 {
                eprintln!("[mouse]    命中测试 -> {:#x}", hit.0);
            }
            return hit;
        }
        WM_CREATE => {
            MAIN_WINDOW.store(hwnd.0, Ordering::Relaxed);
            // 建窗口时客户区已经是最终大小：地址栏一建出来就放在它该在的位置上
            let scale = Scale::for_window(hwnd);
            let (w, _) = win::client_size(hwnd);
            let edit = address::create(hwnd, scale, toolbar::address_edit_rect(scale.logical(w)));
            register_address(hwnd, edit);
            shell::create(hwnd, edit);
            // 浮层盖在页面上面：抽屉、状态提示画在它上面
            overlay::create(hwnd);
            win::set_timer(hwnd, TIMER_POLL, 300);
            if MOUSE_HOOK.with(Cell::get).is_none() {
                MOUSE_HOOK.with(|slot| slot.set(install_mouse_hook()));
            }
            return win::OK;
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return win::OK;
        }
        WM_DESTROY => {
            win::kill_timer(hwnd, TIMER_POLL);
            win::kill_timer(hwnd, TIMER_STATUS);
            win::kill_timer(hwnd, TIMER_BAR);
            // 面板和撕离预览收尾要用到壳，排在壳销毁之前
            tear_preview::cancel();
            overlay::shutdown();
            shell::shutdown();
            // 还有其它窗口时只关自己，不把进程的消息循环退出；最后一个窗口才收钩子和消息循环
            if shell::all_shells().is_empty() {
                if let Some(hook) = MOUSE_HOOK.with(|slot| slot.take()) {
                    unsafe {
                        let _ = UnhookWindowsHookEx(hook);
                    }
                }
                unsafe { PostQuitMessage(0) };
            }
            return win::OK;
        }
        WM_NCDESTROY => {
            let result = unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            ADDRESSES.with_borrow_mut(|items| {
                items.remove(&(hwnd.0 as isize));
            });
            // WM_DESTROY 之后还有这条最后消息。入口的 set_context(hwnd) 已切到无效窗，
            // 必须再交还存活窗；否则下一次 quit 会投给已销毁句柄
            if let Some(next) = shell::all_shells().first() {
                set_context(next.hwnd);
            }
            // set_context 会把 previous 存回 UIS，所以无效窗必须在这之后再删
            UIS.with_borrow_mut(|states| {
                states.remove(&(hwnd.0 as isize));
            });
            return result;
        }
        // 整个窗口画进内存位图再贴上去，背景不用系统擦
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            on_paint(hwnd);
            return win::OK;
        }
        WM_SIZE => {
            if wp.0 != SIZE_MINIMIZED as usize {
                layout(hwnd);
            }
            return win::OK;
        }
        WM_MOVE => {
            shell::notify_moved();
            return win::OK;
        }
        WM_DPICHANGED => {
            on_dpi_changed(hwnd, wp, lp);
            return win::OK;
        }
        WM_GETMINMAXINFO => {
            on_min_max(hwnd, lp);
            return win::OK;
        }
        // 窗口被激活（Alt+Tab 回来、点了工具栏空白处）：焦点回到页面
        WM_SETFOCUS => {
            focus_page();
            return win::OK;
        }
        WM_TIMER => {
            if wp.0 == TIMER_POLL {
                shell::poll();
                hover_check(hwnd);
                overlay::poll();
                // 收藏栏：鼠标停着不动也要能按计划收起；到了时刻就收回
                bookmark_bar::poll_mouse();
                bookmark_bar::poll();
            } else if wp.0 == TIMER_STATUS {
                shell::expire_status();
            } else if wp.0 == TIMER_BAR {
                bookmark_bar::tick();
            }
            return win::OK;
        }
        WM_ACTION => {
            shell::run(wp.0 as u32, lp.0 as i64);
            return win::OK;
        }
        // 地址栏的内容有更新（EN_UPDATE = 0x0400）：用户改过才标记编辑状态，
        // 程序写地址由 replace_address 用 address::programmatic 隔开
        WM_COMMAND if HWND(lp.0 as isize as *mut c_void) == address_hwnd() && (wp.0 >> 16) & 0xFFFF == 0x0400 => {
            address::note_update();
            return win::OK;
        }
        // 地址栏控件问「文字画成什么颜色、背景刷什么」
        WM_CTLCOLOREDIT if HWND(lp.0 as isize as *mut c_void) == address_hwnd() => {
            let brush = address::paint_colors(HDC(wp.0 as *mut c_void), address::focused());
            return LRESULT(brush.0 as isize);
        }
        WM_MOUSEMOVE => {
            // 鼠标在客户区里：监视「离开客户区」
            track_leave(hwnd, false);
            let (x, y) = win::pos(lp);
            on_mouse_move(hwnd, Some(point_logical(hwnd, x, y)));
            return win::OK;
        }
        WM_NCMOUSEMOVE => {
            // 鼠标在非客户区（标签栏空白处报的是标题栏）：监视「离开非客户区」
            track_leave(hwnd, true);
            on_mouse_move(hwnd, Some(screen_logical(hwnd, lp)));
            return win::OK;
        }
        WM_MOUSELEAVE => {
            on_mouse_leave(hwnd, false);
            return win::OK;
        }
        WM_NCMOUSELEAVE => {
            on_mouse_leave(hwnd, true);
            return win::OK;
        }
        // 子窗口上按了鼠标键。页面的窗口是 WebView2 在别的进程的线程里建的，按在它上面的鼠标消息不经过
        // 本线程，系统只通知父窗口一声：浮着的抽屉靠这一声收起来。之后照常交给系统
        WM_PARENTNOTIFY
            if matches!(
                wp.0 as u32 & 0xFFFF,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            ) =>
        {
            on_child_button_down();
        }
        WM_LBUTTONDOWN => {
            on_left_down(hwnd, win::pos(lp));
            return win::OK;
        }
        WM_LBUTTONUP => {
            on_left_up(hwnd, win::pos(lp));
            return win::OK;
        }
        WM_CAPTURECHANGED => {
            reset_press();
            return win::OK;
        }
        // 最大化按钮报的是 HTMAXBUTTON（Win11 悬停时弹贴靠布局），点击走的是非客户区消息
        WM_NCLBUTTONDOWN if wp.0 == HTMAXBUTTON as usize => {
            UI.with_borrow_mut(|ui| ui.pressed_tab = Target::Maximize);
            chrome_changed();
            return win::OK;
        }
        WM_NCLBUTTONUP if wp.0 == HTMAXBUTTON as usize => {
            UI.with_borrow_mut(|ui| ui.pressed_tab = Target::None);
            let (x, y) = screen_logical(hwnd, lp);
            let over = where_is(hwnd, x, y).0 == Target::Maximize;
            chrome_changed();
            if over {
                toggle_maximize(hwnd);
            }
            return win::OK;
        }
        WM_RBUTTONDOWN => {
            on_right_down(hwnd, win::pos(lp));
            return win::OK;
        }
        WM_MBUTTONUP => {
            on_middle_up(hwnd, win::pos(lp));
            return win::OK;
        }
        // 滚轮消息带的是屏幕坐标
        WM_MOUSEWHEEL => {
            on_wheel(hwnd, wp, screen_logical(hwnd, lp));
            return win::OK;
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if let Some((action, arg)) = shortcut(wp.0 as u16 as i32) {
                shell::post_arg(action, arg);
                return win::OK;
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

// ---- 边框 ----

/// 客户区占满窗口矩形，只在左右下留出看不见的调整边。
/// 最大化时窗口矩形比屏幕工作区四周各宽出一条边框，所以上边也要收，否则页签顶到屏幕外
fn on_nccalcsize(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (fx, fy) = win::frame_size(hwnd);
    let zoomed = win::is_zoomed(hwnd);
    let inset = |r: &mut RECT| {
        r.left += fx;
        r.right -= fx;
        r.bottom -= fy;
        if zoomed {
            r.top += fy;
        }
    };
    unsafe {
        if wp.0 == 0 {
            // 建窗口时系统先发一次 wparam = 0 的，只带一个矩形
            inset(&mut *(lp.0 as *mut RECT));
        } else {
            inset(&mut (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0]);
        }
    }
    win::OK
}

/// 鼠标在窗口的哪儿（系统先判一次：边框上的调整大小交给它）
fn on_nchittest(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let base = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, wp, lp) };
    // 边框（HTLEFT..HTBOTTOMRIGHT）、出错（负数）都照系统说的算；HTCLIENT 才轮到自己判
    if base.0 != HTCLIENT as isize {
        return base;
    }
    let (n, width, scroll) = tab_geometry(hwnd);
    let scale = Scale::for_window(hwnd);
    // lParam 给的是屏幕坐标，换成客户区的逻辑坐标
    let (x, y) = win::pos(lp);
    let mut pt = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    let (lx, ly) = (pt.x as f32 / scale.0, pt.y as f32 / scale.0);
    if fullscreen() || ly < 0.0 || ly >= tabbar::TABBAR_H {
        return base;
    }
    let frame = win::frame_size(hwnd).1 as f32 / scale.0;
    if win::is_zoomed(hwnd) {
        // 最大化时不留调整边：标签栏上除了按钮和标签，拖任何一处空白都应该能「拖下来」
        return match tabbar::target_for(lx, ly, n, width, scroll) {
            Target::Maximize => win::lresult(HTMAXBUTTON as i32),
            Target::Tab(_) | Target::Close(_) | Target::Plus | Target::Chevron | Target::Minimize | Target::CloseWindow => {
                win::lresult(HTCLIENT as i32)
            }
            Target::None => win::lresult(HTCAPTION as i32),
        };
    }
    // 顶边两角的斜角排在按钮前面：右上角那 8×8 像素同时落在关闭按钮上，留给斜向调整大小更值
    if ly < frame {
        if lx < frame {
            return win::lresult(HTTOPLEFT as i32);
        }
        if lx > width - frame {
            return win::lresult(HTTOPRIGHT as i32);
        }
    }
    match tabbar::target_for(lx, ly, n, width, scroll) {
        // 标签、关闭 ×、「+」、最小化 / 关闭：普通客户区消息，自己处理
        Target::Tab(_) | Target::Close(_) | Target::Plus | Target::Chevron | Target::Minimize | Target::CloseWindow => {
            win::lresult(HTCLIENT as i32)
        }
        // Win11 悬停在 HTMAXBUTTON 上会弹贴靠布局；点击走非客户区消息，见窗口过程
        Target::Maximize => win::lresult(HTMAXBUTTON as i32),
        // 空白处：最上面一条留给上下调整大小，其余是标题栏（拖动、贴靠、双击最大化由系统管）
        Target::None if ly < frame => win::lresult(HTTOP as i32),
        Target::None => win::lresult(HTCAPTION as i32),
    }
}

fn toggle_maximize(hwnd: HWND) {
    win::show_window(hwnd, if win::is_zoomed(hwnd) { SW_RESTORE } else { SW_MAXIMIZE });
}

// ---- 绘制 ----

fn on_paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let (w, h) = win::client_size(hwnd);
    if let Some(c) = Canvas::new(hdc, w, h) {
        draw(&c, hwnd, w, h);
        c.bit();
    }
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

/// 画一整窗：标签栏、工具栏、内容区（内容区平时被页面的子窗口盖住，只在页面还没出来时露着）
fn draw(c: &Canvas, hwnd: HWND, w: i32, h: i32) {
    c.clear(tabbar::CHROME_BG);
    if fullscreen() {
        return;
    }
    let s = Scale::for_window(hwnd);
    let width = s.logical(w);
    let (hover_tab, pressed_tab, drag, scroll, hover_tool, pressed_tool, tear) = UI.with_borrow(|ui| {
        (ui.hover_tab, ui.pressed_tab, ui.drag, ui.scroll, ui.hover_tool, ui.pressed_tool, ui.tear)
    });
    // 栏外由独立预览卡画；源窗口里不再残留一个被裁剪的标签头
    let drag = if tear { None } else { drag };
    let (titles, icons, current) = shell::tab_views();
    let views: Vec<tabbar::TabView> = titles
        .iter()
        .zip(&icons)
        .map(|(title, icon)| tabbar::TabView { title, icon: icon.as_ref().map(|icon| icon.image()) })
        .collect();
    tabbar::render(
        c,
        s,
        0,
        &views,
        current,
        hover_tab,
        pressed_tab,
        drag,
        scroll,
        width,
        win::is_zoomed(hwnd),
    );

    let st = shell::tool_state();
    let editing = address::focused();
    let placeholder = !editing && win::window_text(address_hwnd()).is_empty();
    toolbar::render(
        c,
        s,
        s.px(tabbar::TABBAR_H),
        width,
        &toolbar::State {
            can_back: st.can_back,
            can_forward: st.can_forward,
            loading: st.loading,
            starred: st.starred,
            address_focused: editing,
            placeholder,
            download_fraction: downloads::total_fraction(),
        },
        hover_tool,
        pressed_tool,
    );

    if let Some(text) = shell::content_message() {
        let pad = s.px(40.0);
        c.text_block(
            &text,
            RECT { left: pad, top: content_top(), right: (w - pad).max(pad), bottom: h },
            Font::ui(14.0 * s.0),
            gfx::rgb(0x66, 0x66, 0x66),
        );
    }
}

// ---- 鼠标 ----

/// 标签栏要的三个数：标签数、窗口的逻辑宽度、标签栏的滚动距离
fn tab_geometry(hwnd: HWND) -> (usize, f32, f32) {
    let (w, _) = win::client_size(hwnd);
    (shell::tab_count(), Scale::for_window(hwnd).logical(w), UI.with_borrow(|ui| ui.scroll))
}

/// 客户区坐标（设备像素）→ 逻辑坐标
fn point_logical(hwnd: HWND, x: i32, y: i32) -> (f32, f32) {
    let s = Scale::for_window(hwnd);
    (x as f32 / s.0, y as f32 / s.0)
}

/// 非客户区的鼠标消息（标签栏空白处报的是 HTCAPTION）带的是屏幕坐标：换成客户区的逻辑坐标
fn screen_logical(hwnd: HWND, lp: LPARAM) -> (f32, f32) {
    let (x, y) = win::pos(lp);
    let mut pt = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    point_logical(hwnd, pt.x, pt.y)
}

/// 鼠标此刻的位置（逻辑坐标）。「离开」一类的消息不带坐标，只能问系统
fn cursor_logical(hwnd: HWND) -> Option<(f32, f32)> {
    let (x, y) = win::cursor_in(hwnd)?;
    Some(point_logical(hwnd, x, y))
}

/// (x, y) 处的点击目标：(标签栏的, 工具栏的)。全屏时界面上什么都没有
fn where_is(hwnd: HWND, x: f32, y: f32) -> (Target, Hit) {
    if fullscreen() {
        return (Target::None, Hit::None);
    }
    if y < tabbar::TABBAR_H {
        let (n, width, scroll) = tab_geometry(hwnd);
        let current = shell::tab_titles().1;
        return (tabbar::target_for_active(x, y, n, width, scroll, current), Hit::None);
    }
    if y < tabbar::TABBAR_H + toolbar::TOOLBAR_H {
        let (_, width, _) = tab_geometry(hwnd);
        return (Target::None, toolbar::hit(x, y - tabbar::TABBAR_H, width));
    }
    (Target::None, Hit::None)
}

fn tool_enabled(tool: toolbar::Tool) -> bool {
    let st = shell::tool_state();
    match tool {
        toolbar::Tool::Back => st.can_back,
        toolbar::Tool::Forward => st.can_forward,
        _ => true,
    }
}

/// 拖出标签栏上下缘多少像素后进入待撕离（macOS 的 TEAR_THRESHOLD 对应值）
const TEAR_THRESHOLD: f32 = 12.0;

/// 客户区的逻辑坐标 → 屏幕坐标。合成自检消息和真实鼠标消息都能走这里
fn screen_point(hwnd: HWND, x: f32, y: f32) -> POINT {
    let s = Scale::for_window(hwnd);
    let mut pt = POINT { x: s.px(x), y: s.px(y) };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    pt
}

/// 拖动中的标签是否落在另一个窗口的标签栏上；返回目标窗口和插入下标
fn merge_target_at(hwnd: HWND, x: f32, y: f32) -> Option<(HWND, usize)> {
    let point = screen_point(hwnd, x, y);
    for sh in shell::all_shells() {
        if sh.hwnd == hwnd {
            continue;
        }
        let s = Scale::for_window(sh.hwnd);
        let (w, _) = win::client_size(sh.hwnd);
        let origin = screen_point(sh.hwnd, 0.0, 0.0);
        let bar_h = s.px(tabbar::TABBAR_H);
        if point.x >= origin.x && point.x < origin.x + w && point.y >= origin.y && point.y < origin.y + bar_h {
            let n = sh.tabs.borrow().len();
            let scroll = 0.0;
            let x = s.logical(point.x - origin.x);
            return Some((sh.hwnd, tabbar::drop_index(x, n, s.logical(w), scroll)));
        }
    }
    None
}

/// 鼠标移动：`at` 是这次事件的位置（逻辑坐标）。「离开」的监视由窗口过程按消息来登记（见 track_leave）
fn on_mouse_move(hwnd: HWND, at: Option<(f32, f32)>) {
    let Some((x, y)) = at else { return };
    // 自动隐藏的收藏栏：鼠标到了地址栏上就滑出来
    let (_, width, _) = tab_geometry(hwnd);
    bookmark_bar::note_mouse(x, y, width);
    let (target, mut tool) = where_is(hwnd, x, y);
    // 不可用的按钮（没有可后退的页面）不亮
    if let Hit::Tool(t) = tool {
        if !tool_enabled(t) {
            tool = Hit::None;
        }
    }
    let (n, width, scroll) = tab_geometry(hwnd);
    let mut changed = false;
    let mut preview = None;
    UI.with_borrow_mut(|ui| {
        if ui.hover_tab != target {
            ui.hover_tab = target;
            changed = true;
        }
        if ui.hover_tool != tool {
            ui.hover_tool = tool;
            changed = true;
        }
        // 按住标签移动超过阈值才算拖；单标签窗没有可撕离的另一张标签
        if let Some((idx, sx, sy)) = ui.press_at {
            let moved = (x - sx) * (x - sx) + (y - sy) * (y - sy);
            if moved >= tabbar::DRAG_THRESHOLD * tabbar::DRAG_THRESHOLD {
                ui.press_at = None;
                if n > 1 {
                    let w = tabbar::tab_width(n, width);
                    let left = tabbar::tab_left(idx, n, width, scroll);
                    ui.drag_grab = (sx - left).clamp(0.0, w - 1.0);
                    ui.drag = Some((idx, left));
                    changed = true;
                }
            }
        }
        if let Some((idx, _)) = ui.drag {
            let left = x - ui.drag_grab;
            ui.drag = Some((idx, left));
            // 先判跨窗合并 / 拖出撕离：进入这两种状态后不再做源窗内的重排
            ui.merge_target = merge_target_at(hwnd, x, y);
            ui.tear = ui.merge_target.is_some() || y < -TEAR_THRESHOLD || y > tabbar::TABBAR_H + TEAR_THRESHOLD;
            if ui.tear {
                preview = Some((idx, screen_point(hwnd, x, y), ui.drag_grab));
            } else {
                // 标签跟着鼠标走；它的中心进了哪个槽位，其余标签就让位
                let w = tabbar::tab_width(n, width);
                let to = tabbar::drop_index(left + w / 2.0, n, width, scroll);
                if to != idx {
                    shell::with_shell(|sh| sh.move_tab(idx, to));
                    ui.drag = Some((to, left));
                }
            }
            changed = true;
        }
    });
    if let Some((index, point, grab)) = preview {
        tear_preview::update(hwnd, index, point, grab);
    } else {
        tear_preview::cancel();
    }
    if changed {
        chrome_changed();
    }
}

/// 鼠标离开窗口时要有通知，好把悬停高亮清掉。客户区和非客户区各监视各的，只能在对应区域的移动消息里登记：
/// 登记时鼠标不在那一块里，系统会立刻补发一条「离开」。早先两块并成一份、离开时又立刻重登记，
/// 结果鼠标一进客户区就成了「补发离开 → 重登记」的死循环：界面线程被自己发的消息塞满，
/// 排在后面的真实鼠标按键永远轮不上，窗口看着是活的却点不了、拖不动
fn track_leave(hwnd: HWND, nonclient: bool) {
    UI.with_borrow_mut(|ui| {
        let armed = if nonclient { &mut ui.tracking_nc } else { &mut ui.tracking_client };
        if *armed {
            return;
        }
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: leave_flags(nonclient),
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        *armed = unsafe { TrackMouseEvent(&mut tme).is_ok() };
    });
}

/// 「离开」监视登记哪一块：客户区，或者非客户区（标签栏空白处报的是标题栏）。两块不能并成一份：
/// 带 TME_NONCLIENT 的那份监视的是非客户区，鼠标在客户区里时登记它，系统会立刻补发「已离开」
fn leave_flags(nonclient: bool) -> TRACKMOUSEEVENT_FLAGS {
    if nonclient {
        TME_LEAVE | TME_NONCLIENT
    } else {
        TME_LEAVE
    }
}

/// 「离开」的通知到了（客户区的或非客户区的）。这里不重新登记：鼠标还在窗口里就只是换了一块区域，
/// 按此刻的位置重算高亮，下一句移动消息会重新开始监视；真走了才清高亮。
/// 「还在窗口里」得连「压在鼠标底下的确实是这个窗口」一起算：窗口藏着、或者这一点被浮层 / 别的窗口盖住时，
/// 坐标落在窗口矩形里，系统却不认为鼠标在这个窗口上
fn on_mouse_leave(hwnd: HWND, nonclient: bool) {
    LEAVE_NOTES.fetch_add(1, Ordering::Relaxed);
    UI.with_borrow_mut(|ui| {
        if nonclient {
            ui.tracking_nc = false;
        } else {
            ui.tracking_client = false;
        }
    });
    let inside = CURSOR_OVER.with(Cell::get).map_or_else(
        || {
            win::cursor_over(hwnd)
                && cursor_logical(hwnd).is_some_and(|(x, y)| {
                    let (w, h) = win::client_size(hwnd);
                    let s = Scale::for_window(hwnd);
                    x >= 0.0 && y >= 0.0 && x < s.logical(w) && y < s.logical(h)
                })
        },
        |under| under == hwnd,
    );
    if inside {
        on_mouse_move(hwnd, cursor_logical(hwnd));
    } else {
        clear_hover();
    }
}

/// 指针底下压着哪个窗口。自检定住了就按定住的算：真实指针在哪儿自检说了不算
fn cursor_window() -> Option<HWND> {
    if let Some(pinned) = CURSOR_OVER.with(Cell::get) {
        return (!pinned.is_invalid()).then_some(pinned);
    }
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).ok()?;
    }
    let under = unsafe { WindowFromPoint(pt) };
    (!under.is_invalid()).then_some(under)
}

/// 子窗口上按了鼠标键（系统通知父窗口的 WM_PARENTNOTIFY）。通知里不带是哪个子窗口，看指针底下压着谁：
/// 只认页面上的。点在浮层、它上面的控件上不算
fn on_child_button_down() {
    if cursor_window().is_some_and(is_page_window) {
        shell::page_clicked();
    }
}

// ---- 诊断 ----

/// 鼠标消息日志的级别（只在 debug 构建里有，release 恒为 0）。`LITE_LOG_MOUSE=1` 打开：窗口过程收到的
/// 鼠标相关消息原样打到标准错误，跟着 start-windows（`.ps1` 或 `.sh`）的「运行（调试版）」看。
/// 隐藏窗口的自检只能投递消息，看不到系统对真实鼠标做了什么，「点不了、拖不动」那一类问题靠它定位
/// （2026-12-11：离开监视的死循环就是这样看见的，见 track_leave）
#[cfg(debug_assertions)]
fn log_mouse() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| match std::env::var("LITE_LOG_MOUSE").as_deref() {
        Ok("2") => 2,
        Ok(_) => 1,
        Err(_) => 0,
    })
}

#[cfg(not(debug_assertions))]
fn log_mouse() -> u8 {
    0
}

/// 1 级记按下 / 抬起 / 捕获 / 激活一类；2 级连命中测试、光标、移动也记。后几样来得多，只记前 400 条——
/// 消息风暴（同一条消息来回不停）在这几百条里就看得出来
fn note_mouse_msg(msg: u32, wp: WPARAM, lp: LPARAM) {
    static CHATTER: AtomicUsize = AtomicUsize::new(0);
    let (name, chatter) = match msg {
        0x0084 => ("WM_NCHITTEST", true),
        0x0020 => ("WM_SETCURSOR", true),
        0x00A0 => ("WM_NCMOUSEMOVE", true),
        0x0200 => ("WM_MOUSEMOVE", true),
        0x0021 => ("WM_MOUSEACTIVATE", false),
        0x0201 => ("WM_LBUTTONDOWN", false),
        0x0202 => ("WM_LBUTTONUP", false),
        0x0203 => ("WM_LBUTTONDBLCLK", false),
        0x00A1 => ("WM_NCLBUTTONDOWN", false),
        0x00A2 => ("WM_NCLBUTTONUP", false),
        0x0215 => ("WM_CAPTURECHANGED", false),
        0x02A2 => ("WM_NCMOUSELEAVE", false),
        0x02A3 => ("WM_MOUSELEAVE", false),
        0x0006 => ("WM_ACTIVATE", false),
        0x0007 => ("WM_SETFOCUS", false),
        0x0008 => ("WM_KILLFOCUS", false),
        0x0112 => ("WM_SYSCOMMAND", false),
        0x0210 => ("WM_PARENTNOTIFY", false),
        0x0086 => ("WM_NCACTIVATE", false),
        _ => return,
    };
    if chatter && log_mouse() < 2 {
        return;
    }
    if chatter && CHATTER.fetch_add(1, Ordering::Relaxed) > 400 {
        return;
    }
    // 命中测试和非客户区消息带的是屏幕坐标，客户区消息带的是客户区坐标
    eprintln!("[mouse] {name} wp={:#x} x={} y={}", wp.0, lp.0 as u16 as i16, (lp.0 as u32 >> 16) as u16 as i16);
}

fn clear_hover() {
    let had = UI.with_borrow_mut(|ui| {
        let had = ui.hover_tab != Target::None || ui.hover_tool != Hit::None;
        ui.hover_tab = Target::None;
        ui.hover_tool = Hit::None;
        had
    });
    if had {
        chrome_changed();
    }
}

/// 轮询时的兜底：鼠标移到了页面的子窗口上，窗口过程收不到移动消息，高亮要靠这里清
fn hover_check(hwnd: HWND) {
    let hovering = UI.with_borrow(|ui| ui.hover_tab != Target::None || ui.hover_tool != Hit::None);
    if hovering {
        let (target, tool) =
            cursor_logical(hwnd).map_or((Target::None, Hit::None), |(x, y)| where_is(hwnd, x, y));
        if target == Target::None && tool == Hit::None {
            clear_hover();
        }
    }
}

/// 按下：`at` 是消息带的客户区坐标（设备像素）
fn on_left_down(hwnd: HWND, at: (i32, i32)) {
    let (x, y) = point_logical(hwnd, at.0, at.1);
    let (target, tool) = where_is(hwnd, x, y);
    if target == Target::None && tool == Hit::None {
        return;
    }
    unsafe {
        SetCapture(hwnd);
    }
    UI.with_borrow_mut(|ui| {
        ui.pressed_tab = target;
        ui.pressed_tool = tool;
        // 标签体要分清「点一下」和「拖走」：记下按下的位置
        ui.press_at = match target {
            Target::Tab(i) => Some((i.max(0) as usize, x, y)),
            _ => None,
        };
    });
    chrome_changed();
}

fn on_left_up(hwnd: HWND, at: (i32, i32)) {
    let (pressed_tab, pressed_tool, dragged, tear, merge) = UI.with_borrow(|ui| (ui.pressed_tab, ui.pressed_tool, ui.drag, ui.tear, ui.merge_target));
    tear_preview::cancel();
    // 释放捕获会送来 WM_CAPTURECHANGED，把按下状态清掉
    unsafe {
        let _ = ReleaseCapture();
    }
    if let Some((index, _)) = dragged {
        // 先合并到另一个窗口的标签栏；其次是栏外撕离。回到栏内松手只保留重排结果
        if let Some((target, _)) = merge {
            shell::merge_tab_into(index, target);
        } else if tear {
            let (_, y) = point_logical(hwnd, at.0, at.1);
            if y < 0.0 || y > tabbar::TABBAR_H {
                shell::tear_off_tab(index);
            }
        }
        chrome_changed();
        return;
    }
    // 按下和抬起在同一个目标上才算点击
    let (x, y) = point_logical(hwnd, at.0, at.1);
    let (target, tool) = where_is(hwnd, x, y);
    if target != Target::None && target == pressed_tab {
        activate_tab_target(hwnd, target);
    } else if tool != Hit::None && tool == pressed_tool {
        activate_tool(tool);
    }
    chrome_changed();
}

fn reset_press() {
    tear_preview::cancel();
    UI.with_borrow_mut(|ui| {
        ui.pressed_tab = Target::None;
        ui.pressed_tool = Hit::None;
        ui.press_at = None;
        ui.drag = None;
        ui.tear = false;
        ui.merge_target = None;
    });
}

fn activate_tab_target(hwnd: HWND, target: Target) {
    match target {
        Target::Tab(i) => {
            shell::with_shell(|sh| sh.switch_tab(i.max(0) as usize));
            focus_page();
        }
        Target::Close(i) => {
            shell::with_shell(|sh| sh.close_tab(i.max(0) as usize));
        }
        Target::Plus => {
            shell::with_shell(|sh| sh.new_tab(lite_core::url::START_URL, true));
        }
        Target::Chevron => popup_tab_overflow(hwnd),
        Target::Minimize => win::show_window(hwnd, SW_MINIMIZE),
        Target::Maximize => toggle_maximize(hwnd),
        Target::CloseWindow => quit(),
        Target::None => {}
    }
}

/// 溢出收纳 chevron：弹出放不下的标签，选中后移到最左并切过去
fn popup_tab_overflow(hwnd: HWND) {
    let (n, width, _) = tab_geometry(hwnd);
    let visible = tabbar::visible_tabs(n, width);
    if visible >= n {
        return;
    }
    let titles = shell::tab_titles().0;
    let nodes: Vec<win::MenuNode> = (visible..n)
        .map(|i| {
            let title = titles.get(i).filter(|t| !t.is_empty()).map_or("新标签页", String::as_str);
            win::MenuNode::item(title, i as u32 + 1)
        })
        .collect();
    let Some((x, _)) = tabbar::chevron_rect(n, width) else { return };
    let s = Scale::for_window(hwnd);
    let mut pt = POINT { x: s.px(x), y: s.px(tabbar::TABBAR_H) };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    if let Some(picked) = win::popup_menu_tree(&nodes, (pt.x, pt.y), hwnd) {
        shell::select_overflow_tab(picked as usize - 1);
    }
}

/// 标签右键：移到新窗口、合并到其它窗口、关闭
fn on_right_down(hwnd: HWND, at: (i32, i32)) {
    let (x, y) = point_logical(hwnd, at.0, at.1);
    let index = match where_is(hwnd, x, y).0 {
        Target::Tab(i) | Target::Close(i) if i >= 0 => i as usize,
        _ => return,
    };
    let mut pt = POINT { x: at.0, y: at.1 };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    let mut nodes = Vec::new();
    // 下面的编号都对应「收到右键的这个窗口」的第 index 个标签
    let others: Vec<(HWND, String)> = shell::all_shells()
        .into_iter()
        .filter(|sh| sh.hwnd != hwnd)
        .map(|sh| {
            // 标题取自那个窗口自己的标签数据，不去问它的窗口：同线程里 GetWindowText 会同步进
            // 它的窗口过程，而窗口过程对每条消息都先切换「当前窗口」，菜单还没弹当前窗口就换了
            let title = {
                let tabs = sh.tabs.borrow();
                tabs.get(sh.current.get()).map_or_else(String::new, |tab| tab.title.borrow().clone())
            };
            (sh.hwnd, if title.is_empty() { "X1 Browser".to_string() } else { title })
        })
        .collect();
    if shell::tab_count() > 1 {
        nodes.push(win::MenuNode::item("移到新窗口", 1));
    }
    if !others.is_empty() {
        let items = others
            .iter()
            .enumerate()
            .map(|(i, (_, title))| win::MenuNode::item(title.clone(), 100 + i as u32))
            .collect();
        nodes.push(win::MenuNode::menu("合并到窗口", items));
    }
    nodes.push(win::MenuNode::item("关闭标签", 2));
    let Some(choice) = win::popup_menu_tree(&nodes, (pt.x, pt.y), hwnd) else {
        return;
    };
    // 菜单是模态的：开着的时候别的窗口的定时器照跑，当前窗口早就不一定是这一个了。
    // 动作必须落在收到右键的窗口上
    set_context(hwnd);
    match choice {
        1 => {
            shell::tear_off_tab(index);
        }
        2 => {
            shell::with_shell(|sh| sh.close_tab(index));
        }
        other => {
            if let Some((target, _)) = others.get((other - 100) as usize) {
                shell::merge_tab_into(index, *target);
            }
        }
    }
}

fn activate_tool(tool: Hit) {
    let Hit::Tool(tool) = tool else {
        // 点的是地址栏底板
        focus_address();
        return;
    };
    let action = match tool {
        toolbar::Tool::Back => Action::Back,
        toolbar::Tool::Forward => Action::Forward,
        // 加载中这个位置是「停止」
        toolbar::Tool::Reload => {
            if shell::tool_state().loading {
                Action::Stop
            } else {
                Action::Reload
            }
        }
        toolbar::Tool::History => Action::ShowHistory,
        // 星标是收藏抽屉的入口（和 macOS 版一致）；收藏当前页是 Ctrl+D
        toolbar::Tool::Star => Action::ShowBookmarks,
        toolbar::Tool::Download => Action::ShowDownloads,
        toolbar::Tool::Stats => Action::ShowStats,
        toolbar::Tool::Gear => Action::ShowSettings,
    };
    shell::post(action);
}

/// 中键点标签：关闭
fn on_middle_up(hwnd: HWND, at: (i32, i32)) {
    let (x, y) = point_logical(hwnd, at.0, at.1);
    if let Target::Tab(i) = where_is(hwnd, x, y).0 {
        shell::with_shell(|sh| sh.close_tab(i.max(0) as usize));
    }
}

/// 标签放不下时，滚轮横向滚动标签栏：一格滚一个标签的宽度。`at` 是鼠标位置（逻辑坐标）
fn on_wheel(hwnd: HWND, wp: WPARAM, at: (f32, f32)) {
    if at.1 >= tabbar::TABBAR_H {
        return;
    }
    let (n, width, scroll) = tab_geometry(hwnd);
    let delta = (wp.0 >> 16) as u16 as i16 as f32;
    let step = delta / 120.0 * tabbar::tab_width(n, width);
    let next = tabbar::clamp_scroll(scroll - step, n, width);
    if next != scroll {
        UI.with_borrow_mut(|ui| ui.scroll = next);
        chrome_changed();
    }
}

/// 把第 idx 个标签滚进可视范围（切换、新建之后）
pub fn ensure_tab_visible(idx: usize) {
    let (n, width, _) = tab_geometry(hwnd());
    UI.with_borrow_mut(|ui| ui.scroll = tabbar::ensure_visible(idx, n, width, ui.scroll));
}

/// 标签变少后滚动距离可能超了：收回来
pub fn tab_scroll_clamp() {
    let (n, width, _) = tab_geometry(hwnd());
    UI.with_borrow_mut(|ui| ui.scroll = tabbar::clamp_scroll(ui.scroll, n, width));
}

// ---- 键盘 ----

/// 按键 → 浏览器动作和它的参数；None = 不是浏览器的组合键（交给输入框、网页或系统）。
/// 窗口本身有焦点、地址栏有焦点、页面有焦点这三处共用
pub fn shortcut(vk: i32) -> Option<(Action, i64)> {
    shortcut_for(
        vk,
        win::key_down(VK_CONTROL.0 as i32),
        win::key_down(VK_SHIFT.0 as i32),
        win::key_down(VK_MENU.0 as i32),
    )
}

/// [`shortcut`] 的判定部分：修饰键按没按由调用方给，所以不用碰键盘就能测
pub fn shortcut_for(vk: i32, ctrl: bool, shift: bool, alt: bool) -> Option<(Action, i64)> {
    let key = u8::try_from(vk).ok()?;
    let is = |k: VIRTUAL_KEY| key == k.0 as u8;
    if alt && !ctrl {
        return match key {
            _ if is(VK_LEFT) => Some((Action::Back, 0)),
            _ if is(VK_RIGHT) => Some((Action::Forward, 0)),
            _ => None,
        };
    }
    if !ctrl {
        return match key {
            _ if is(VK_F5) => Some((Action::Reload, 0)),
            _ if is(VK_F6) => Some((Action::FocusAddress, 0)),
            _ if is(VK_F11) => Some((Action::ToggleFullscreen, 0)),
            _ => None,
        };
    }
    Some(match key {
        // Ctrl+Shift+T 不是新建标签（恢复关闭标签还没实现）；不要把它当成 Ctrl+T
        b'T' if !shift => (Action::NewTab, 0),
        b'Q' => (Action::Quit, 0),
        0xBC => (Action::ShowSettings, 0), // Ctrl+,：打开设置（对应 macOS 的 Cmd+,）
        b'W' => (Action::CloseCurrent, 0),
        b'L' => (Action::FocusAddress, 0),
        b'R' => (Action::Reload, 0),
        _ if is(VK_TAB) => (Action::Cycle, if shift { -1 } else { 1 }),
        b'D' => (Action::ToggleBookmark, 0),
        b'H' => (Action::ShowHistory, 0),
        b'J' => (Action::ShowDownloads, 0),
        _ if is(VK_F5) => (Action::Reload, 0),
        // Ctrl + 加号：主键盘的 = 键和小键盘的 + 键
        0xBB | 0x6B => (Action::Zoom, 1),
        // Ctrl + 减号：主键盘的 - 和小键盘的 -
        0xBD | 0x6D => (Action::Zoom, -1),
        b'0' => (Action::Zoom, 0),
        b'1'..=b'8' => (Action::Select, (key - b'1') as i64),
        b'9' => (Action::Select, -1),
        _ => return None,
    })
}

// ---- 布局 / 全屏 / DPI ----

/// 窗口大小、全屏状态变了：摆地址栏，让 shell 重摆页面，整窗重画
fn layout(hwnd: HWND) {
    let edit = address_hwnd();
    if !edit.is_invalid() {
        if fullscreen() {
            show_address(edit, false);
        } else {
            let s = Scale::for_window(hwnd);
            let (w, _) = win::client_size(hwnd);
            let (x, y, aw, ah) = toolbar::address_edit_rect(s.logical(w));
            address::place(s, (x, tabbar::TABBAR_H + y, aw, ah));
            // 没有内容、也没在输入时控件是藏着的（底板上画提示）
            show_address(edit, address::focused() || !win::window_text(edit).is_empty());
            if !address::focused() {
                address::rewind(edit);
            }
        }
    }
    shell::with_shell(|sh| sh.layout_webviews());
    // 收藏栏按此刻的显示方式摆正（全屏进出、设置改了）
    bookmark_bar::sync();
    // 浮层跟主窗口客户区一样大：窗口变了它也得跟着变
    overlay::update();
    win::invalidate(hwnd);
}

// ---- 鼠标钩子 ----

/// 装上只管本线程的鼠标钩子。装不上不影响别的，只是鼠标滑到地址栏的控件上时收藏栏要等下一次轮询才展开
fn install_mouse_hook() -> Option<HHOOK> {
    unsafe { SetWindowsHookExW(WH_MOUSE, Some(mouse_hook), Some(win::instance()), GetCurrentThreadId()).ok() }
}

/// 鼠标在地址栏的控件上移动时主窗口收不到移动消息：收藏栏的自动展开（鼠标到了地址栏上就滑出来）靠这里
/// 看一眼，其余由 0.3 秒一次的轮询兜底。
/// 「点页面收起抽屉」早先也放在这里，其实从来没收到过：页面的窗口属于 WebView2 的另一个进程，
/// 按在它上面的鼠标消息根本不经过本线程，钩子只看得到本线程窗口上的消息。
/// 现在那一条由主窗口的 WM_PARENTNOTIFY 负责
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_MOUSEMOVE {
        bookmark_bar::poll_mouse();
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// 这个窗口是不是页面那边的。壳自己的窗口（浮层和它上面的控件、地址栏）不算
fn is_page_window(target: HWND) -> bool {
    if target.is_invalid() || target == hwnd() || target == address_hwnd() || overlay::owns(target) {
        return false;
    }
    unsafe { GetAncestor(target, GA_ROOT) == hwnd() }
}

/// F11：全屏（盖住任务栏）。再按一次回到原来的位置和大小
pub fn toggle_fullscreen() {
    let hwnd = hwnd();
    let entering = !UI.with_borrow(|ui| ui.fullscreen);
    if entering {
        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            flags: WINDOWPLACEMENT_FLAGS(0),
            showCmd: 0,
            ptMinPosition: POINT::default(),
            ptMaxPosition: POINT::default(),
            rcNormalPosition: RECT::default(),
        };
        if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_err() {
            return;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
                || info.rcMonitor.right <= info.rcMonitor.left
            {
                return;
            }
            UI.with_borrow_mut(|ui| {
                ui.saved_placement = Some(placement);
                ui.fullscreen = true;
            });
            // 置顶才盖得住任务栏。SWP_FRAMECHANGED：边框按新的客户区重新算
            let r = info.rcMonitor;
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
            );
        }
    } else {
        UI.with_borrow_mut(|ui| ui.fullscreen = false);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
            );
            if let Some(placement) = UI.with_borrow(|ui| ui.saved_placement) {
                let _ = SetWindowPlacement(hwnd, &placement);
            }
        }
    }
    content_changed();
}

fn on_dpi_changed(hwnd: HWND, wp: WPARAM, lp: LPARAM) {
    // 系统给了一个按新 DPI 换算好的窗口矩形，照它调
    let suggested = unsafe { &*(lp.0 as *const RECT) };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            suggested.left,
            suggested.top,
            suggested.right - suggested.left,
            suggested.bottom - suggested.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    address::apply_scale(address_hwnd(), Scale((wp.0 & 0xFFFF) as u32 as f32 / 96.0));
    layout(hwnd);
}

/// 最小尺寸：保证右边的按钮挤不到地址栏上（窗口矩形包含看不见的调整边，要加上）
fn on_min_max(hwnd: HWND, lp: LPARAM) {
    let s = Scale::for_window(hwnd);
    let (fx, fy) = win::frame_size(hwnd);
    let info = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
    info.ptMinTrackSize = POINT { x: s.px(MIN_W) + fx * 2, y: s.px(MIN_H) + fy };
}

/// 给自检程序用的入口（examples/ui_selftest.rs）：不上屏的窗口、合成的鼠标消息、跑消息循环。
/// 正常运行的代码不碰这里
#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 绑定里没有的鼠标键状态位（鼠标消息的 wParam）
    const MK_LBUTTON: usize = 0x0001;
    const MK_MBUTTON: usize = 0x0010;

    fn mouse_msg(msg: u32, x: f32, y: f32, wp: usize) {
        let scale = Scale::for_window(hwnd());
        unsafe {
            SendMessageW(hwnd(), msg, Some(WPARAM(wp)), Some(win::mk_pos(scale.px(x), scale.px(y))));
        }
    }

    fn address() -> HWND {
        address_hwnd()
    }

    /// 把一条鼠标消息投进队列。坐标是逻辑坐标
    fn post_mouse(msg: u32, x: f32, y: f32, wp: usize) {
        let scale = Scale::for_window(hwnd());
        unsafe {
            let _ = PostMessageW(Some(hwnd()), msg, WPARAM(wp), win::mk_pos(scale.px(x), scale.px(y)));
        }
    }

    /// 用进程专属的单实例互斥体，并把激活限制在自检进程内
    pub fn isolate_instance() {
        TEST_INSTANCE.with(|flag| flag.set(true));
    }

    /// 建一个不上屏的窗口，打开初始地址
    pub fn hidden_window(initial: Option<String>) -> bool {
        create(initial, false)
    }

    /// 把窗口挪到屏幕外再显示出来（不激活、不抢焦点、任务栏上不占位置），再 [`hide_window`] 藏回去。
    /// 个别自检用：有的行为（网页全屏）页面引擎只对「显示着的窗口」才肯做。
    /// `transparent`：整扇窗完全透明（还在屏幕上，只是看不见）
    pub fn show_offscreen(transparent: bool) {
        unsafe {
            let hwnd = hwnd();
            let mut style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
            let (x, flags) = if transparent {
                style |= WS_EX_LAYERED.0;
                (0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)
            } else {
                // 负坐标足够大：任何显示器的范围之外
                (-30000, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)
            };
            SetWindowLongW(hwnd, GWL_EXSTYLE, style as i32);
            if transparent {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            }
            let _ = SetWindowPos(hwnd, None, x, x, 0, 0, flags);
            win::show_window(hwnd, SW_SHOWNOACTIVATE);
        }
        shell::with_shell(|sh| sh.layout_webviews());
    }

    /// 把 [`show_offscreen`] 显示出来的窗口再藏起来
    pub fn hide_window() {
        unsafe {
            let _ = ShowWindow(hwnd(), SW_HIDE);
        }
    }

    /// 鼠标移到 (x, y)（逻辑坐标，相对窗口左上角）
    pub fn move_to(x: f32, y: f32) {
        mouse_msg(WM_MOUSEMOVE, x, y, 0);
    }

    pub fn left_down(x: f32, y: f32) {
        mouse_msg(WM_LBUTTONDOWN, x, y, MK_LBUTTON);
    }

    /// 右键点一下（标签右键菜单走这条消息）
    pub fn right_down(x: f32, y: f32) {
        mouse_msg(WM_RBUTTONDOWN, x, y, 0);
    }

    pub fn left_up(x: f32, y: f32) {
        mouse_msg(WM_LBUTTONUP, x, y, 0);
    }

    /// 相当于系统把鼠标捕获交给了别的窗口：撕离预览和按下状态都必须取消
    pub fn capture_changed() {
        mouse_msg(WM_CAPTURECHANGED, 0.0, 0.0, 0);
    }

    /// 在 (x, y) 点一下左键
    pub fn click(x: f32, y: f32) {
        move_to(x, y);
        left_down(x, y);
        left_up(x, y);
    }

    /// 在 (x, y) 按住左键拖到 (x2, y2) 再松开
    pub fn drag(x: f32, y: f32, x2: f32, y2: f32) {
        move_to(x, y);
        left_down(x, y);
        // 分几步走，和真的鼠标一样
        for i in 1..=4 {
            let t = i as f32 / 4.0;
            move_to(x + (x2 - x) * t, y + (y2 - y) * t);
        }
        left_up(x2, y2);
    }

    /// 把一次点击投进消息队列，而不是直接送给窗口过程（[`click`]）。系统处理真实鼠标时走的就是这条路：
    /// 消息排队、先过鼠标钩子、再分发到窗口过程——要跑一会儿消息循环才生效
    pub fn post_click(x: f32, y: f32) {
        post_mouse(WM_MOUSEMOVE, x, y, 0);
        post_mouse(WM_LBUTTONDOWN, x, y, MK_LBUTTON);
        post_mouse(WM_LBUTTONUP, x, y, 0);
    }

    /// [`drag`] 的投递版：按住左键拖过去再松开，全部经消息队列
    pub fn post_drag(x: f32, y: f32, x2: f32, y2: f32) {
        post_mouse(WM_MOUSEMOVE, x, y, 0);
        post_mouse(WM_LBUTTONDOWN, x, y, MK_LBUTTON);
        for i in 1..=4 {
            let t = i as f32 / 4.0;
            post_mouse(WM_MOUSEMOVE, x + (x2 - x) * t, y + (y2 - y) * t, MK_LBUTTON);
        }
        post_mouse(WM_LBUTTONUP, x2, y2, 0);
    }

    /// 中键点一下
    pub fn middle_click(x: f32, y: f32) {
        mouse_msg(WM_MBUTTONDOWN, x, y, MK_MBUTTON);
        mouse_msg(WM_MBUTTONUP, x, y, 0);
    }

    /// 在 (x, y) 滚滚轮：一格是 120（向上为正）。滚轮消息带的是屏幕坐标，这里换算好
    pub fn wheel(x: f32, y: f32, delta: i32) {
        let scale = Scale::for_window(hwnd());
        let mut pt = POINT { x: scale.px(x), y: scale.px(y) };
        unsafe {
            let _ = ClientToScreen(hwnd(), &mut pt);
            let wp = WPARAM((delta as u16 as usize) << 16);
            SendMessageW(hwnd(), WM_MOUSEWHEEL, Some(wp), Some(win::mk_pos(pt.x, pt.y)));
        }
    }

    /// 往地址栏发一个按键，比如回车
    pub fn address_key(vk: VIRTUAL_KEY) {
        unsafe {
            SendMessageW(address(), WM_KEYDOWN, Some(WPARAM(vk.0 as usize)), Some(LPARAM(0)));
        }
    }

    /// 地址栏的编辑控件报了一次 EN_UPDATE：相当于用户刚刚改过文字（不是程序写入）
    pub fn address_user_update() {
        unsafe {
            SendMessageW(hwnd(), WM_COMMAND, Some(WPARAM(0x0400 << 16)), Some(LPARAM(address().0 as isize)));
        }
    }

    /// 往地址栏送一个字符，就是敲键时 TranslateMessage 送出的那种消息：Ctrl+A 送来的是 0x01
    pub fn address_char(c: u32) {
        unsafe {
            SendMessageW(address(), WM_CHAR, Some(WPARAM(c as usize)), Some(LPARAM(0)));
        }
    }

    /// 相当于在地址栏按了 Ctrl+Delete（`right`）或 Ctrl+退格：删掉光标旁边的一个词。
    /// 按键消息里 Ctrl 按没按是问系统的，自检里按不下去，所以直接调删词
    pub fn address_delete_word(right: bool) {
        crate::fields::delete_word(address(), !right);
    }

    /// 直接改地址栏里的文字（相当于用户输入，不触发导航）
    pub fn set_address_text(text: &str) {
        let w = win::wide(text);
        unsafe {
            let _ = SendMessageW(address(), WM_SETTEXT, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
        }
    }

    pub fn address_text() -> String {
        win::window_text(address())
    }

    /// 地址栏的输入控件在窗口客户区里的矩形（设备像素）：left, top, right, bottom
    pub fn address_rect() -> (i32, i32, i32, i32) {
        let (mut r, mut origin) = (RECT::default(), POINT::default());
        unsafe {
            let _ = GetWindowRect(address(), &mut r);
            let _ = ClientToScreen(hwnd(), &mut origin);
        }
        (r.left - origin.x, r.top - origin.y, r.right - origin.x, r.bottom - origin.y)
    }

    /// 地址栏里第 0 个字符离输入框左边多远（设备像素）：内容被滚走了就是负的
    pub fn address_first_char_x() -> i32 {
        // 绑定里没有的 EM_POSFROMCHAR
        const EM_POSFROMCHAR: u32 = 0x00D6;
        let r = unsafe { SendMessageW(address(), EM_POSFROMCHAR, Some(WPARAM(0)), Some(LPARAM(0))) };
        r.0 as u32 as u16 as i32
    }

    /// 地址栏的选区 (起点, 终点)；没有选区时两者相等
    pub fn address_selection() -> (usize, usize) {
        // 绑定里没有的 EM_GETSEL
        const EM_GETSEL: u32 = 0x00B0;
        let (mut start, mut end) = (0u32, 0u32);
        unsafe {
            SendMessageW(
                address(),
                EM_GETSEL,
                Some(WPARAM(&mut start as *mut u32 as usize)),
                Some(LPARAM(&mut end as *mut u32 as isize)),
            );
        }
        (start as usize, end as usize)
    }

    /// 地址栏的输入控件此刻有没有键盘焦点（隐藏的自检窗口里焦点去不了输入框，这时是 false）
    pub fn address_focused() -> bool {
        address::focused()
    }

    /// 相当于在地址栏的输入框里 (x, y)（输入框自己客户区的设备像素）按了一下左键再松开
    pub fn address_click(x: i32, y: i32) {
        let at = win::mk_pos(x, y);
        unsafe {
            SendMessageW(address(), WM_LBUTTONDOWN, Some(WPARAM(MK_LBUTTON)), Some(at));
            SendMessageW(address(), WM_LBUTTONUP, Some(WPARAM(0)), Some(at));
        }
    }

    /// 让地址栏的输入框拿到（`on`）/ 失去焦点：直接给控件送 WM_SETFOCUS / WM_KILLFOCUS。
    /// 隐藏的自检窗口里真的焦点去不了输入框，只能这样模拟
    pub fn address_focus(on: bool) {
        unsafe {
            SendMessageW(
                address(),
                if on { WM_SETFOCUS } else { WM_KILLFOCUS },
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
    }

    /// 标签栏的滚动距离（逻辑像素）
    pub fn tab_scroll() -> f32 {
        UI.with_borrow(|ui| ui.scroll)
    }

    /// 销毁窗口的拖拽 / 悬停 / 全屏状态还留在缓存里没有（句柄复用时不能继承）
    pub fn has_ui_state(window: HWND) -> bool {
        UIS.with_borrow(|states| states.contains_key(&(window.0 as isize)))
    }

    /// 窗口客户区的逻辑宽度
    pub fn window_width() -> f32 {
        let (w, _) = win::client_size(hwnd());
        Scale::for_window(hwnd()).logical(w)
    }

    /// 窗口客户区的大小（设备像素）：和页面的位置比对用
    pub fn client_px() -> (i32, i32) {
        win::client_size(hwnd())
    }

    /// 把窗口客户区改成 `width` × `height`（逻辑像素）
    pub fn resize(width: f32, height: f32) {
        let s = Scale::for_window(hwnd());
        let _ = unsafe {
            SetWindowPos(hwnd(), None, 0, 0, s.px(width), s.px(height), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)
        };
    }

    /// (标签栏上悬停的目标, 按着的标签栏目标, 工具栏上悬停的目标)
    pub fn hover() -> (Target, Target, Hit) {
        UI.with_borrow(|ui| (ui.hover_tab, ui.pressed_tab, ui.hover_tool))
    }

    /// 像快捷键、WebView2 回调那样，把一个动作投递给窗口过程
    pub fn post_action(action: Action, arg: i64) {
        shell::post_arg(action, arg);
    }

    /// 鼠标钩子装上了没有（鼠标滑到地址栏上时收藏栏马上展开靠它）
    pub fn mouse_hook_installed() -> bool {
        MOUSE_HOOK.with(Cell::get).is_some()
    }

    /// 主窗口
    pub fn main_window() -> HWND {
        hwnd()
    }

    /// 主窗口类的大 / 小应用图标都加载到了（不是系统默认图标）
    pub fn has_app_icon() -> bool {
        let mut class = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, ..Default::default() };
        unsafe { GetClassInfoExW(Some(win::instance()), CLASS_NAME, &mut class) }
            .is_ok()
            && !class.hIcon.is_invalid()
            && !class.hIconSm.is_invalid()
    }

    /// 自检用：把「指针底下压着哪个窗口」定住（None = 问系统）。真实指针在哪儿自检说了不算，
    /// 而「离开通知之后又登记」的消息风暴、点页面收抽屉，都取决于指针压在哪个窗口上
    pub fn pin_cursor_over(window: Option<HWND>) {
        CURSOR_OVER.with(|c| c.set(window));
    }

    /// 自检用：登记一块区域的「离开」监视（false 客户区，true 非客户区）
    pub fn arm_leave(nonclient: bool) {
        track_leave(hwnd(), nonclient);
    }

    /// 窗口过程到现在处理过多少条「离开」通知
    pub fn leave_notes() -> usize {
        LEAVE_NOTES.load(Ordering::Relaxed)
    }

    /// 主窗口底下有没有页面那边的子窗口（WebView2 建的）
    pub fn page_window_exists() -> bool {
        page_window().is_some()
    }

    /// 主窗口底下的页面窗口（WebView2 建的子窗口）；还没建出来时是 None
    pub fn page_window() -> Option<HWND> {
        let mut child = unsafe { GetWindow(hwnd(), GW_CHILD) }.unwrap_or_default();
        while !child.is_invalid() {
            if is_page_window(child) {
                return Some(child);
            }
            child = unsafe { GetWindow(child, GW_HWNDNEXT) }.unwrap_or_default();
        }
        None
    }

    /// 相当于在指针底下那个子窗口上按了鼠标键：真实点击时系统就是这样通知父窗口的。
    /// 这条消息系统只让同步发送（投递会报「消息只能与同步操作一起使用」）。
    /// 「点页面收抽屉」只走这一条路——按在页面上时鼠标消息根本不经过本线程
    pub fn child_button_down() {
        unsafe {
            let _ = SendMessageW(hwnd(), WM_PARENTNOTIFY, Some(WPARAM(WM_LBUTTONDOWN as usize)), Some(LPARAM(0)));
        }
    }

    /// 问窗口过程：窗口上 (x, y) 处（逻辑坐标）算什么（HTCAPTION / HTCLIENT / HTMAXBUTTON / HTTOP …）
    pub fn hit_test(x: f32, y: f32) -> i32 {
        let scale = Scale::for_window(hwnd());
        let mut pt = POINT { x: scale.px(x), y: scale.px(y) };
        unsafe {
            let _ = ClientToScreen(hwnd(), &mut pt);
            SendMessageW(hwnd(), WM_NCHITTEST, Some(WPARAM(0)), Some(win::mk_pos(pt.x, pt.y))).0 as i32
        }
    }

    /// 窗口矩形比客户区大出多少：(左, 上, 右, 下)（设备像素）。
    /// 标准边框去掉之后，左、右、下应该只多出看不见的调整边，上边是 0
    pub fn frame_insets() -> (i32, i32, i32, i32) {
        let (mut wr, mut cr) = (RECT::default(), RECT::default());
        let mut origin = POINT::default();
        unsafe {
            let _ = GetWindowRect(hwnd(), &mut wr);
            let _ = GetClientRect(hwnd(), &mut cr);
            let _ = ClientToScreen(hwnd(), &mut origin);
        }
        (
            origin.x - wr.left,
            origin.y - wr.top,
            wr.right - (origin.x + cr.right),
            wr.bottom - (origin.y + cr.bottom),
        )
    }

    /// 关窗口（= 退出），等到消息循环结束。返回是否正常退出
    pub fn close_window() -> bool {
        quit();
        pump_until_quit(3_000)
    }

    /// 跑消息循环直到窗口关掉、程序退出（最多 `timeout_ms`）。返回有没有等到
    pub fn pump_until_quit(timeout_ms: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            if drain(deadline) {
                return true;
            }
            if std::time::Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// 排干排着队的消息；碰到 WM_QUIT 返回 true。
    /// 每次都排到队列空了才回来：紧接着的断言看到的一定是这批消息都处理完之后的状态。
    /// 到点了还在一条接一条地冒消息（系统不停补发的通知那种）就只再排 1 秒：不然永远退不出来
    fn drain(deadline: std::time::Instant) -> bool {
        let give_up = deadline + std::time::Duration::from_secs(1);
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return true;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if std::time::Instant::now() > give_up {
                    return false;
                }
            }
        }
        false
    }

    /// 跑消息循环，直到 `done` 成立或超时（定时器、WebView2 的回调在这期间照常处理）。
    /// 返回有没有等到。窗口关掉（WM_QUIT）时也会停下来，这时再看一次 `done`
    pub fn pump_until(mut done: impl FnMut() -> bool, timeout_ms: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            if drain(deadline) {
                return done();
            }
            if done() {
                return true;
            }
            if std::time::Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 虚拟键码（字母和数字的键码就是它们的 ASCII 码）
    fn key(vk: VIRTUAL_KEY) -> i32 {
        vk.0 as i32
    }

    /// 客户区的「离开」监视不能带 TME_NONCLIENT，非客户区的必须带：两块并成一份，
    /// 真实鼠标一进客户区就点不了、拖不动（见 track_leave）
    #[test]
    fn leave_tracking_is_registered_per_area() {
        assert_eq!(leave_flags(false), TME_LEAVE);
        assert_eq!(leave_flags(true), TME_LEAVE | TME_NONCLIENT);
    }

    #[test]
    fn ctrl_combos_are_browser_actions() {
        let ctrl = |k: i32| shortcut_for(k, true, false, false);
        assert_eq!(ctrl(b'T' as i32), Some((Action::NewTab, 0)));
        assert_eq!(shortcut_for(b'T' as i32, true, true, false), None);
        assert_eq!(ctrl(b'Q' as i32), Some((Action::Quit, 0)));
        assert_eq!(ctrl(0xBC), Some((Action::ShowSettings, 0)));
        assert_eq!(ctrl(b'W' as i32), Some((Action::CloseCurrent, 0)));
        assert_eq!(ctrl(b'L' as i32), Some((Action::FocusAddress, 0)));
        assert_eq!(ctrl(b'R' as i32), Some((Action::Reload, 0)));
        assert_eq!(ctrl(key(VK_TAB)), Some((Action::Cycle, 1)));
        assert_eq!(shortcut_for(key(VK_TAB), true, true, false), Some((Action::Cycle, -1)));
        assert_eq!(ctrl(b'D' as i32), Some((Action::ToggleBookmark, 0)));
        assert_eq!(ctrl(b'H' as i32), Some((Action::ShowHistory, 0)));
        assert_eq!(ctrl(b'J' as i32), Some((Action::ShowDownloads, 0)));
        // 缩放：加号（主键盘的 = 和小键盘的 +）、减号、0 复位
        assert_eq!(ctrl(0xBB), Some((Action::Zoom, 1)));
        assert_eq!(ctrl(0x6B), Some((Action::Zoom, 1)));
        assert_eq!(ctrl(0xBD), Some((Action::Zoom, -1)));
        assert_eq!(ctrl(b'0' as i32), Some((Action::Zoom, 0)));
        // Ctrl+1..8 选第 n 个标签，Ctrl+9 选最后一个
        assert_eq!(ctrl(b'1' as i32), Some((Action::Select, 0)));
        assert_eq!(ctrl(b'8' as i32), Some((Action::Select, 7)));
        assert_eq!(ctrl(b'9' as i32), Some((Action::Select, -1)));
    }

    #[test]
    fn editing_keys_stay_with_the_input() {
        // Ctrl+A/C/V/X/Z/Y 和光标键是编辑控件自己的
        for k in [b'A', b'C', b'V', b'X', b'Z', b'Y', b'N', b'P', b'F'] {
            assert_eq!(shortcut_for(k as i32, true, false, false), None, "Ctrl+{}", k as char);
        }
        for k in [VK_LEFT, VK_RIGHT, VK_HOME, VK_END, VK_BACK, VK_DELETE] {
            assert_eq!(shortcut_for(key(k), true, false, false), None, "{k:?}");
        }
        // 没按 Ctrl 的字母、数字、Tab（在页面里移动焦点）不是浏览器的
        assert_eq!(shortcut_for(b'T' as i32, false, false, false), None);
        assert_eq!(shortcut_for(b'0' as i32, false, false, false), None);
        assert_eq!(shortcut_for(key(VK_TAB), false, false, false), None);
        assert_eq!(shortcut_for(key(VK_TAB), false, true, false), None);
        // Alt+F4、Alt+Tab 交给系统
        assert_eq!(shortcut_for(key(VK_F4), false, false, true), None);
        assert_eq!(shortcut_for(key(VK_TAB), false, false, true), None);
    }

    #[test]
    fn keys_without_ctrl() {
        // F5 刷新、F6 地址栏、F11 全屏；F12 不是浏览器的
        let plain = |k: i32| shortcut_for(k, false, false, false);
        assert_eq!(plain(key(VK_F5)), Some((Action::Reload, 0)));
        assert_eq!(plain(key(VK_F6)), Some((Action::FocusAddress, 0)));
        assert_eq!(plain(key(VK_F11)), Some((Action::ToggleFullscreen, 0)));
        assert_eq!(plain(key(VK_F12)), None);
        // Alt + 方向键：后退 / 前进
        assert_eq!(shortcut_for(key(VK_LEFT), false, false, true), Some((Action::Back, 0)));
        assert_eq!(shortcut_for(key(VK_RIGHT), false, false, true), Some((Action::Forward, 0)));
        assert_eq!(shortcut_for(key(VK_UP), false, false, true), None);
        // 超出字节范围的键码（不是真实的按键）
        assert_eq!(shortcut_for(0x1234, true, false, false), None);
    }
}
