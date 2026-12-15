//! Win32 基础设施：UTF-16 转换、DPI 缩放、窗口与子控件创建、定时器等小包装。
//! 壳的其余部分只跟这些包装打交道，不直接碰裸 API（窗口过程除外）。
//!
//! 界面不依赖 comctl32 v6（那需要嵌入清单）：标签栏、工具栏、抽屉、设置表单都由壳自绘，
//! 文件夹选择用系统的 IFileOpenDialog。

use std::cell::{Cell, RefCell};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 带结尾 0 的 UTF-16
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 → String（到第一个 0 为止）
pub fn from_wide(v: &[u16]) -> String {
    let end = v.iter().position(|c| *c == 0).unwrap_or(v.len());
    String::from_utf16_lossy(&v[..end])
}

/// 从 `&str` 得到 PCWSTR。缓冲区必须由调用方持有（`let w = wide(s); pcw(&w)`），
/// 不能写成 `pcw(&wide(s))`：临时缓冲在函数返回时就被释放了
pub fn pcw(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

/// 窗口（或子控件）上的文字
pub fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 4096];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    from_wide(&buf[..n.min(buf.len())])
}

pub fn set_window_text(hwnd: HWND, s: &str) {
    let w = wide(s);
    unsafe { let _ = SetWindowTextW(hwnd, pcw(&w)); }
}

/// 鼠标相对窗口客户区的位置（设备像素）；取不到返回 None
pub fn cursor_in(hwnd: HWND) -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).ok()?;
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    Some((pt.x, pt.y))
}

/// 鼠标此刻是不是真的压在 `hwnd`（或它的子窗口）上面。只看坐标不算数：窗口藏着（自检就是这样）、
/// 或者那一点被浮层 / 别的窗口盖住时，坐标落在窗口矩形里，系统却不认为鼠标在这个窗口上
pub fn cursor_over(hwnd: HWND) -> bool {
    let mut pt = POINT::default();
    unsafe {
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        let under = WindowFromPoint(pt);
        !under.is_invalid() && (under == hwnd || GetAncestor(under, GA_ROOT) == hwnd)
    }
}

/// 用系统默认的程序打开文件
pub fn open_path(path: &std::path::Path) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    let w = wide(&path.to_string_lossy());
    unsafe {
        let _ = ShellExecuteW(None, windows::core::w!("open"), PCWSTR(w.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

/// 物理内存有多少 MB（缓存容量按它算）。问不到时按 8 GB 算
pub fn total_memory_mb() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok();
    if ok && status.ullTotalPhys > 0 {
        status.ullTotalPhys / 1048576
    } else {
        8192
    }
}

/// 客户区大小（设备像素）
pub fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    (r.right - r.left, r.bottom - r.top)
}

pub fn set_focus(hwnd: HWND) {
    unsafe {
        let _ = SetFocus(Some(hwnd));
    }
}

/// 逻辑坐标 [a, b) 换成设备像素的 (起点, 宽度)：相邻两段共用同一个换算，接缝处不留缝
pub fn span(s: Scale, a: f32, b: f32) -> (i32, i32) {
    (s.px(a), (s.px(b) - s.px(a)).max(0))
}

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default() }
}

/// 进程按每显示器 DPI 感知（v2）：窗口跨不同缩放的显示器时会收到 WM_DPICHANGED。
/// 失败（Win10 1703 以前）就保持系统默认，界面只是会偏大或偏小，不影响功能。
pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 缩放系数：布局一律按 96dpi 的逻辑像素算，绘制和窗口坐标再乘上它
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Scale(pub f32);

impl Scale {
    pub fn for_window(hwnd: HWND) -> Self {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        // 窗口还没建好时问到的是 0：按 96 算
        Scale(if dpi == 0 { 96 } else { dpi } as f32 / 96.0)
    }

    /// 逻辑像素 → 设备像素
    pub fn px(self, v: f32) -> i32 {
        (v * self.0).round() as i32
    }

    /// 设备像素 → 逻辑像素
    pub fn logical(self, v: i32) -> f32 {
        v as f32 / self.0
    }
}

/// 逻辑坐标的矩形 → 设备像素 RECT（相对窗口客户区）
pub fn scaled_rect(s: Scale, x: f32, y: f32, w: f32, h: f32) -> RECT {
    let (x0, y0) = (s.px(x), s.px(y));
    RECT { left: x0, top: y0, right: x0 + s.px(w), bottom: y0 + s.px(h) }
}

/// 矩形是否包含点（设备像素）
pub fn contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub fn set_timer(hwnd: HWND, id: usize, ms: u32) {
    unsafe { let _ = SetTimer(Some(hwnd), id, ms, None); }
}

pub fn kill_timer(hwnd: HWND, id: usize) {
    unsafe { let _ = KillTimer(Some(hwnd), id); }
}

/// 整个客户区重绘（不擦背景：画面一律画进内存位图再整张贴上去）
pub fn invalidate(hwnd: HWND) {
    unsafe { let _ = InvalidateRect(Some(hwnd), None, false); }
}

pub fn invalidate_rect(hwnd: HWND, r: Option<&RECT>) {
    unsafe { let _ = InvalidateRect(Some(hwnd), r.map(|r| r as *const RECT), false); }
}

/// 按键此刻是否按下
pub fn key_down(vk: i32) -> bool {
    unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
}

/// 鼠标消息的坐标（客户区，设备像素）
pub fn pos(lparam: LPARAM) -> (i32, i32) {
    let v = lparam.0 as u32;
    ((v & 0xffff) as i16 as i32, (v >> 16) as i16 as i32)
}

/// 反过来：把客户区坐标打包成鼠标消息的 lParam
pub fn mk_pos(x: i32, y: i32) -> LPARAM {
    LPARAM(((y as u16 as usize) << 16 | x as u16 as usize) as isize)
}

/// 按窗口当前 DPI 算出的不可见调整边框宽度/高度（设备像素）。
/// Win10 起窗口矩形在左右下三边比看得见的部分宽出这一圈，鼠标在那里可以拖动调整大小。
pub fn frame_size(hwnd: HWND) -> (i32, i32) {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let (x, y) = unsafe {
        (
            GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi),
            GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi),
        )
    };
    (x.max(1), y.max(1))
}

pub fn is_zoomed(hwnd: HWND) -> bool {
    unsafe { IsZoomed(hwnd).as_bool() }
}

pub fn show_window(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    unsafe { let _ = ShowWindow(hwnd, cmd); }
}

/// 弹出菜单的一项：(文字, 编号)。文字是 "-" 就是一条分隔线
pub type MenuItem = (&'static str, u32);

/// 弹出菜单里的一个节点（可以带子菜单）。用 [`MenuNode::item`] / [`separator`] / [`menu`] 建
#[derive(Clone, Debug)]
pub struct MenuNode {
    text: String,
    id: u32,
    children: Vec<MenuNode>,
    /// 可选的网站图标（HBITMAP，菜单关闭后由这里释放）
    icon: Option<HBITMAP>,
}

impl MenuNode {
    /// 一行普通的项。编号从 1 起：0 留给「用户没选」
    pub fn item(text: impl Into<String>, id: u32) -> Self {
        MenuNode { text: text.into(), id, children: Vec::new(), icon: None }
    }

    /// 一条分隔线
    pub fn separator() -> Self {
        Self::item("-", 0)
    }

    /// 子菜单（鼠标移上去展开 `children`）。自己没有编号：选中的是子项
    pub fn menu(text: impl Into<String>, children: Vec<MenuNode>) -> Self {
        MenuNode { text: text.into(), id: 0, children, icon: None }
    }

    /// 给这一项配上位图图标（收藏溢出菜单的网站图标）
    pub fn with_icon(mut self, icon: HBITMAP) -> Self {
        self.icon = Some(icon);
        self
    }

    fn is_separator(&self) -> bool {
        self.children.is_empty() && self.text == "-"
    }

    /// 树里有没有这个编号的项（分隔线、子菜单的标题不算）
    fn contains(&self, id: u32) -> bool {
        (self.id == id && id != 0 && !self.is_separator()) || self.children.iter().any(|c| c.contains(id))
    }
}

/// 把节点挂到菜单上。子菜单建好后归这个菜单管（跟着一起销毁）
unsafe fn append_menu(menu: HMENU, nodes: &[MenuNode]) {
    for (position, node) in nodes.iter().enumerate() {
        let text = wide(&node.text);
        if node.children.is_empty() {
            let flags = if node.is_separator() { MF_SEPARATOR } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, node.id as usize, PCWSTR(text.as_ptr()));
        } else if let Ok(sub) = CreatePopupMenu() {
            append_menu(sub, &node.children);
            // MF_POPUP：这一项的「编号」处放的是子菜单的句柄
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(text.as_ptr()));
        }
        if let Some(icon) = node.icon {
            let _ = SetMenuItemBitmaps(menu, position as u32, MF_BYPOSITION, Some(icon), Some(icon));
        }
    }
}

/// 菜单关了之后释放节点带的位图（系统不再使用它们）
fn free_icons(nodes: &[MenuNode]) {
    for node in nodes {
        if let Some(icon) = node.icon {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(icon.0));
            }
        }
        free_icons(&node.children);
    }
}

/// 一行的弹出菜单（没有子菜单）：[`popup_menu_tree`] 的简写
pub fn popup_menu(items: &[MenuItem], at: (i32, i32), owner: HWND) -> Option<u32> {
    let nodes: Vec<MenuNode> = items.iter().map(|(text, id)| MenuNode::item(*text, *id)).collect();
    popup_menu_tree(&nodes, at, owner)
}

thread_local! {
    /// 自检用：设了就不真弹模态菜单，直接当作选了这个编号（0 = 取消）
    static MENU_CHOICE: Cell<Option<u32>> = const { Cell::new(None) };
    /// 自检用：菜单「开着」的那一会儿顺带发生的事（真菜单是模态循环，期间别的窗口照常收消息）
    static MENU_OPENED: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    /// 最近一次菜单的根节点：(完整标题, 有没有图标)，自检用来核对，不用于界面
    static LAST_MENU: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
}

/// 在屏幕坐标 `at` 处弹出一个菜单（系统菜单，可以带子菜单，跑到用户选完为止）。
/// 返回选中的叶子项的编号；按 Esc、点别处关掉、点开的只有子菜单标题是 None。
/// `owner`：负责让菜单正常打开、正常关掉的窗口
pub fn popup_menu_tree(nodes: &[MenuNode], at: (i32, i32), owner: HWND) -> Option<u32> {
    LAST_MENU.with_borrow_mut(|last| {
        *last = nodes.iter().map(|node| (node.text.clone(), node.icon.is_some())).collect();
    });
    if let Some(choice) = MENU_CHOICE.with(Cell::get) {
        free_icons(nodes);
        // 自检用：模拟菜单开着的时候发生了别的事（别的窗口的定时器把当前窗口切走了）
        MENU_OPENED.with_borrow_mut(|hook| {
            if let Some(hook) = hook.as_mut() {
                hook();
            }
        });
        return (choice != 0 && nodes.iter().any(|node| node.contains(choice))).then_some(choice);
    }
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return None };
        append_menu(menu, nodes);
        // TPM_RETURNCMD：选中的编号直接从返回值拿，不发 WM_COMMAND
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTBUTTON | TPM_RIGHTBUTTON;
        let cmd = TrackPopupMenu(menu, flags, at.0, at.1, None, owner, None).0 as u32;
        let _ = DestroyMenu(menu);
        free_icons(nodes);
        Some(cmd).filter(|cmd| nodes.iter().any(|n| n.contains(*cmd)))
    }
}

/// 鼠标此刻的屏幕坐标
pub fn cursor_screen() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).ok()?;
    }
    Some((pt.x, pt.y))
}

/// 返回给窗口过程的值
pub const OK: LRESULT = LRESULT(0);

pub fn lresult(v: i32) -> LRESULT {
    LRESULT(v as isize)
}

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 下一次弹出菜单直接选这个编号（Some(0) = 取消；None = 恢复真弹）。
    /// 菜单是模态的，自检必须走这里，不能真的把它弹出来
    pub fn menu_choice(choice: Option<u32>) {
        MENU_CHOICE.with(|slot| slot.set(choice));
    }

    /// 自检用：接下来每次「弹菜单」都先调用一次 `hook`（模拟菜单开着时发生的事），直到 [`menu_opened_clear`]
    pub fn menu_opened(hook: impl FnMut() + 'static) {
        MENU_OPENED.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
    }

    pub fn menu_opened_clear() {
        MENU_OPENED.with_borrow_mut(|slot| *slot = None);
    }

    /// 最近一次菜单的根节点标题和图标情况
    pub fn last_menu() -> Vec<(String, bool)> {
        LAST_MENU.with_borrow(|last| last.clone())
    }
}
