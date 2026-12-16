//! 单行输入框：系统的 EDIT 控件。输入法、光标、选区、撤销、剪贴板都由系统负责，外壳不自己画文字；
//! 底板（药丸、方框）由各自的模块画，控件自己的背景通过 WM_CTLCOLOREDIT 刷成同一种颜色。
//! 给它的矩形是底板；控件只占一行文字的高度、在底板里上下居中（见 [`control_rect`]）。
//! 地址栏、历史面板的搜索框、设置表单里的输入框都用这一套。
//!
//! 换掉窗口过程只为几件事：回车 / Esc 交给各自的输入框、浏览器快捷键、聚焦时全选、Tab，
//! 以及系统的单行输入控件没有的 Ctrl+A 和 Ctrl+退格 / Ctrl+Delete。
//! 地址栏另外要「第一次点进来也全选」（见 [`click_selects_all`]）。
//! 用 comctl32 的子类接口（SetWindowSubclass）需要 comctl32 v6，那要嵌清单；这里用最老的办法
//! 换 GWLP_WNDPROC，不依赖任何清单。

use crate::gfx;
use crate::shell;
use crate::win::{self, Scale};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DeleteDC,
    DeleteObject, FF_DONTCARE, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FW_NORMAL, GetTextMetricsW,
    HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, SelectObject, SetBkColor, SetTextColor, TEXTMETRICW, VARIABLE_PITCH,
};
use windows::Win32::UI::Input::Ime::{
    GCS_COMPSTR, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 绑定里没有的编辑控件消息
const EM_SETSEL: u32 = 0x00B1;
const EM_GETSEL: u32 = 0x00B0;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_SETMARGINS: u32 = 0x00D3;
const TEXT_COLOR: gfx::Color = gfx::rgb(0x1F, 0x1F, 0x1F);

/// 输入框自己要处理的按键
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Enter,
    Escape,
}

/// 各输入框自己的行为
#[derive(Default, Clone)]
pub struct Hooks {
    /// 回车 / Esc。返回 true = 这个键处理掉了，不再交给编辑控件
    pub key: Option<Rc<dyn Fn(Key) -> bool>>,
    /// 退格。只有设了的输入框才归它管（站点列表的输入处空着时删最后一个标签）；
    /// 没设的照常交给编辑控件。单独成一个回调，不走 `key`：退格是编辑文字的键，
    /// 混在 `key` 里的话每个只管回车 / Esc 的输入框都得记得把它让出去，漏一处就是「按退格等于取消」
    pub backspace: Option<Rc<dyn Fn() -> bool>>,
    /// 拿到 / 失去焦点
    pub focus: Option<Rc<dyn Fn(bool)>>,
    /// 没按 Ctrl / Alt 的 Tab（参数：是不是 Shift+Tab）。不设就是「焦点走进页面」
    pub tab: Option<Rc<dyn Fn(bool)>>,
    /// 打出了分隔符（空格、逗号、分号、制表符，全角的也算）：这一段输入完了。
    /// 设了就交给它，这个字符不进输入框
    pub separator: Option<Rc<dyn Fn()>>,
}

fn is_separator(c: u32) -> bool {
    matches!(c, 0x20 | 0x2C | 0x3B | 0x09 | 0xFF0C | 0xFF1B | 0x3001)
}

/// 一个输入框。克隆得到的是同一个控件的另一份句柄
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Field(pub HWND);

type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

type Id = isize;

fn id_of(hwnd: HWND) -> Id {
    hwnd.0 as Id
}

thread_local! {
    /// 编辑控件原来的窗口过程（有记录的才是这里建的输入框）
    static OLD: RefCell<HashMap<Id, isize>> = RefCell::new(HashMap::new());
    static HOOKS: RefCell<HashMap<Id, Hooks>> = RefCell::new(HashMap::new());
    /// 聚焦时全选的输入框
    static SELECT_ALL: RefCell<HashSet<Id>> = RefCell::new(HashSet::new());
    /// 第一次点进来（原来没有焦点）也全选的输入框。只有地址栏设：对话框里的输入框点哪儿光标落哪儿
    static CLICK_SELECT_ALL: RefCell<HashSet<Id>> = RefCell::new(HashSet::new());
    static FOCUSED: RefCell<HashSet<Id>> = RefCell::new(HashSet::new());
    static FONTS: RefCell<HashMap<Id, HFONT>> = RefCell::new(HashMap::new());
    /// 各输入框的字号（逻辑像素）：摆位置时要知道一行文字有多高
    static TEXT_PX: RefCell<HashMap<Id, f32>> = RefCell::new(HashMap::new());
    /// 一行文字的高度（设备像素），按字体的像素高度缓存
    static LINE_HEIGHTS: RefCell<HashMap<i32, i32>> = RefCell::new(HashMap::new());
    /// 背景画刷，按颜色缓存（WM_CTLCOLOREDIT 每次重绘都要一个）
    static BRUSHES: RefCell<HashMap<gfx::Color, HBRUSH>> = RefCell::new(HashMap::new());
}

/// 0xAARRGGBB → COLORREF（0x00BBGGRR）：这边的红在高字节，COLORREF 的红在低字节，红蓝换位。
/// （早先把低字节当成了红：底色红蓝对调，输入框和四周的底板差着几个色阶）
fn colorref(c: gfx::Color) -> COLORREF {
    let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
    COLORREF(r | (g << 8) | (b << 16))
}

/// 纯色画刷（进程内复用，不删）
pub fn brush(color: gfx::Color) -> HBRUSH {
    BRUSHES.with_borrow_mut(|brushes| {
        *brushes.entry(color).or_insert_with(|| unsafe { CreateSolidBrush(colorref(color)) })
    })
}

fn make_font(s: Scale, text_px: f32) -> HFONT {
    let name = win::wide("Segoe UI");
    unsafe {
        CreateFontW(
            -s.px(text_px),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            VARIABLE_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
            PCWSTR(name.as_ptr()),
        )
    }
}

/// 这种字体下一行文字的高度（设备像素）。问系统，和控件自己排版用的那个数一致
fn line_height(s: Scale, text_px: f32) -> i32 {
    let px = s.px(text_px);
    LINE_HEIGHTS.with_borrow_mut(|heights| {
        *heights.entry(px).or_insert_with(|| {
            let font = make_font(s, text_px);
            // 问不到时按「字高 + 三分之一」估
            let mut height = px + px / 3;
            unsafe {
                let hdc = CreateCompatibleDC(None);
                if !hdc.is_invalid() {
                    let old = SelectObject(hdc, HGDIOBJ(font.0));
                    let mut tm = TEXTMETRICW::default();
                    if GetTextMetricsW(hdc, &mut tm).as_bool() && tm.tmHeight > 0 {
                        height = tm.tmHeight;
                    }
                    if !old.is_invalid() {
                        let _ = SelectObject(hdc, old);
                    }
                    let _ = DeleteDC(hdc);
                }
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            height
        })
    })
}

/// 输入框放进底板 `at`（逻辑坐标的 x, y, 宽, 高）之后实际的矩形（设备像素）。
/// 左右照旧；高度只取一行文字的高，在底板里上下居中——单行编辑控件的文字是贴着控件顶边画的，
/// 控件有多高文字就偏多高，而且会盖住底板上下的边线
fn control_rect(s: Scale, at: (f32, f32, f32, f32), text_px: f32) -> (i32, i32, i32, i32) {
    let frame = s.px(at.3).max(1);
    let line = line_height(s, text_px).min(frame);
    (s.px(at.0), s.px(at.1) + (frame - line) / 2, s.px(at.2), line)
}

/// 输入法正在组字（拼音还没上屏）：这时回车是「上屏」，不是输入框的事
fn composing(hwnd: HWND) -> bool {
    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc.0.is_null() {
            return false;
        }
        let n = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0);
        let _ = ImmReleaseContext(hwnd, himc);
        n > 0
    }
}

/// 全选，光标放在开头：内容比输入框长时，看到的是前半段
pub fn select_all(field: Field) {
    let len = unsafe { GetWindowTextLengthW(field.0) };
    unsafe {
        SendMessageW(field.0, EM_SETSEL, Some(WPARAM(len.max(0) as usize)), Some(LPARAM(0)));
    }
}

/// 鼠标第一次点进这个输入框（原来没有焦点）时整段选中，接着输入就是替换；已经在里面时再点，
/// 光标落在点击处。和「聚焦时全选」是两回事，分开设：地址栏两样都要，对话框里的输入框都不要
pub fn click_selects_all(field: Field) {
    CLICK_SELECT_ALL.with_borrow_mut(|set| {
        set.insert(id_of(field.0));
    });
}

/// 光标挪到开头，内容跟着滚回开头。程序写完文字后用：不然光标在末尾，
/// 控件把内容滚到末尾，输入框里只剩尾巴
pub fn rewind(field: Field) {
    unsafe {
        SendMessageW(field.0, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
    }
}

/// 光标放到末尾，内容滚到末尾：路径这类「尾巴最重要」的文字，只看得到一截时露出最后的目录名
pub fn to_end(field: Field) {
    let len = unsafe { GetWindowTextLengthW(field.0) }.max(0) as usize;
    unsafe {
        SendMessageW(field.0, EM_SETSEL, Some(WPARAM(len)), Some(LPARAM(len as isize)));
    }
}

/// 词的两头：空白和网址里常见的分隔符。汉字不在这里面，另外按「一个字一个词」算
const WORD_BREAKS: [u16; 18] = [
    0x20, 0x09, b'/' as u16, b'\\' as u16, b'.' as u16, b':' as u16, b'?' as u16, b'#' as u16, b'&' as u16,
    b'=' as u16, b'@' as u16, b'%' as u16, b';' as u16, b',' as u16, b'~' as u16, b'-' as u16, b'_' as u16,
    b'+' as u16,
];

/// 从 `caret` 往左（`left`）或往右，到下一个词的边界有多远（UTF-16 的单位）。
/// 光标紧挨着分隔符：删掉这一串分隔符；紧挨着汉字：只删一个字；否则删掉整个词
fn word_edge(text: &[u16], caret: usize, left: bool) -> usize {
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    // 这一个单位是分隔符，或者是汉字这类「一个字算一个词」的
    let is_break = |i: usize| WORD_BREAKS.contains(&at(i)) || at(i) >= 0x2E80;
    // 一个字的两个代理项算一体：`i` 落在低半上的话先挪出去
    let is_low = |i: usize| matches!(at(i), 0xDC00..=0xDFFF);
    let mut i = caret;
    if left {
        if is_low(i) {
            i += 1;
        }
        if i > 0 && is_break(i - 1) {
            let wide = at(i - 1) >= 0x2E80;
            i -= 1;
            if is_low(i) {
                i -= 1;
            }
            // 一串分隔符一起删；汉字一次只删一个
            if !wide {
                while i > 0 && is_break(i - 1) && at(i - 1) < 0x2E80 {
                    i -= 1;
                }
            }
        } else {
            while i > 0 && !is_break(i - 1) {
                i -= 1;
            }
        }
    } else {
        let len = text.len();
        if is_break(i) {
            let wide = at(i) >= 0x2E80;
            i += 1;
            if is_low(i) {
                i += 1;
            }
            if !wide {
                while i < len && is_break(i) && at(i) < 0x2E80 {
                    i += 1;
                }
            }
        } else {
            while i < len && !is_break(i) {
                i += 1;
            }
        }
    }
    i
}

/// Ctrl+退格（`left`）/ Ctrl+Delete：删掉光标旁边的一个词。系统的单行输入控件不认这两个键，
/// 退格照旧只删一个字符，Delete 没反应。有选区时只删选区
pub(crate) fn delete_word(hwnd: HWND, left: bool) {
    let len = unsafe { GetWindowTextLengthW(hwnd) }.max(0) as usize;
    let mut text = vec![0u16; len + 1];
    unsafe {
        GetWindowTextW(hwnd, &mut text);
    }
    text.truncate(len);
    let (mut from, mut to) = (0u32, 0u32);
    unsafe {
        SendMessageW(
            hwnd,
            EM_GETSEL,
            Some(WPARAM(&mut from as *mut u32 as usize)),
            Some(LPARAM(&mut to as *mut u32 as isize)),
        );
    }
    let (from, to) = (from as usize, to as usize);
    let (from, to) = if from == to {
        if left {
            (word_edge(&text, from, true), from)
        } else {
            (to, word_edge(&text, to, false))
        }
    } else {
        (from, to)
    };
    if from != to {
        let empty = [0u16; 1];
        unsafe {
            SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(from)), Some(LPARAM(to as isize)));
            SendMessageW(hwnd, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(empty.as_ptr() as isize)));
        }
    }
}

impl Field {
    /// 建输入框，放在 `at`（逻辑坐标，相对父窗口客户区），建出来是藏着的。
    /// `select_all`：拿到焦点就全选（输完就走的输入框要；表单里逐项编辑的不要）。
    /// 失败时句柄无效
    pub fn create(
        parent: HWND,
        s: Scale,
        at: (f32, f32, f32, f32),
        text_px: f32,
        select_all_on_focus: bool,
        hooks: Hooks,
    ) -> Field {
        let font = make_font(s, text_px);
        let (x, y, w, h) = control_rect(s, at, text_px);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOPARENTNOTIFY,
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WINDOW_STYLE((ES_LEFT | ES_AUTOHSCROLL) as u32),
                x,
                y,
                w,
                h,
                Some(parent),
                None,
                Some(win::instance()),
                None,
            )
        }
        .unwrap_or_default();
        let field = Field(hwnd);
        if hwnd.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            return field;
        }
        let id = id_of(hwnd);
        TEXT_PX.with_borrow_mut(|sizes| {
            sizes.insert(id, text_px);
        });
        unsafe {
            SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            // 调用方给的矩形已经是内容区：去掉控件自带的左右留白
            SendMessageW(
                hwnd,
                EM_SETMARGINS,
                Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                Some(LPARAM(0)),
            );
            let old = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, edit_proc as Proc as usize as isize);
            OLD.with_borrow_mut(|old_map| {
                old_map.insert(id, old);
            });
        }
        FONTS.with_borrow_mut(|fonts| {
            fonts.insert(id, font);
        });
        HOOKS.with_borrow_mut(|slots| {
            slots.insert(id, hooks);
        });
        if select_all_on_focus {
            SELECT_ALL.with_borrow_mut(|set| {
                set.insert(id);
            });
        }
        field
    }

    pub fn is_valid(&self) -> bool {
        !self.0.is_invalid()
    }

    /// 摆到 `at`（逻辑坐标，相对父窗口客户区）。`at` 是底板：控件只占一行文字的高度，上下居中
    /// （见 [`control_rect`]）
    pub fn move_to(&self, s: Scale, at: (f32, f32, f32, f32)) {
        let id = id_of(self.0);
        let (x, y, w, h) = match TEXT_PX.with_borrow(|sizes| sizes.get(&id).copied()) {
            Some(text_px) => control_rect(s, at, text_px),
            None => (s.px(at.0), s.px(at.1), s.px(at.2), s.px(at.3)),
        };
        unsafe {
            let _ = MoveWindow(self.0, x, y, w, h, true);
        }
    }

    pub fn show(&self, on: bool) {
        unsafe {
            let _ = ShowWindow(self.0, if on { SW_SHOWNA } else { SW_HIDE });
        }
    }

    /// 控件自己是不是显示着的（只看它自己的 WS_VISIBLE，不看父窗口）
    pub fn is_shown(&self) -> bool {
        let style = unsafe { GetWindowLongPtrW(self.0, GWL_STYLE) } as u32;
        style & WS_VISIBLE.0 != 0
    }

    pub fn text(&self) -> String {
        win::window_text(self.0)
    }

    pub fn set_text(&self, text: &str) {
        win::set_window_text(self.0, text);
    }

    pub fn focused(&self) -> bool {
        FOCUSED.with_borrow(|set| set.contains(&id_of(self.0)))
    }

    /// 把焦点交给它。藏着的窗口拿不到焦点，调用方先 show
    pub fn focus(&self) {
        win::set_focus(self.0);
    }

    /// DPI 变了：换一个字号合适的字体
    pub fn apply_scale(&self, s: Scale, text_px: f32) {
        let id = id_of(self.0);
        TEXT_PX.with_borrow_mut(|sizes| {
            sizes.insert(id, text_px);
        });
        let font = make_font(s, text_px);
        let old = FONTS.with_borrow_mut(|fonts| fonts.insert(id, font));
        unsafe {
            SendMessageW(self.0, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            if let Some(old) = old {
                let _ = DeleteObject(HGDIOBJ(old.0));
            }
        }
    }
}

    /// 回调在就调用。返回有没有调
    fn call_if<T>(hook: Option<&Rc<dyn Fn(T)>>, arg: T) -> bool {
        match hook {
            Some(f) => {
                f(arg);
                true
            }
            None => false,
        }
    }

/// 输入框问背景色（WM_CTLCOLOREDIT）：文字的底色刷成 `bg`（底板的颜色），底板看起来才是整块的。
/// `control` 不是这里建的输入框时返回 None
pub fn colors(hdc: HDC, control: HWND, bg: gfx::Color) -> Option<HBRUSH> {
    is_field(control).then(|| {
        unsafe {
            SetTextColor(hdc, colorref(TEXT_COLOR));
            SetBkColor(hdc, colorref(bg));
        }
        brush(bg)
    })
}

pub fn is_field(hwnd: HWND) -> bool {
    OLD.with_borrow(|old_map| old_map.contains_key(&id_of(hwnd)))
}

/// 输入框连背景重画一遍。背景色随有没有焦点变的输入框，焦点一变就得这么来一次
/// （不擦背景的话留着的是上一次的底色）
fn repaint(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let id = id_of(hwnd);
    // 原来的窗口过程（建控件时存下的）；取不到就退回系统的缺省处理
    let call = |wp: WPARAM, lp: LPARAM| unsafe {
        match OLD.with_borrow(|old_map| old_map.get(&id).copied()) {
            Some(old) => std::mem::transmute::<isize, Proc>(old)(hwnd, msg, wp, lp),
            None => DefWindowProcW(hwnd, msg, wp, lp),
        }
    };
    // 回调只借出来用：回调里还会回到这几张表（比如回车之后写回文字），不能在借用中调用
    let hooks = HOOKS.with_borrow(|slots| slots.get(&id).cloned());
    let key = VIRTUAL_KEY(wp.0 as u16);
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN if !composing(hwnd) => {
            let pressed = match key {
                k if k == VK_RETURN => Some(Key::Enter),
                k if k == VK_ESCAPE => Some(Key::Escape),
                _ => None,
            };
            if let Some(pressed) = pressed {
                if hooks.as_ref().and_then(|h| h.key.as_ref()).is_some_and(|f| f(pressed)) {
                    return win::OK;
                }
            }
            // 退格只问设了处理的输入框（见 Hooks::backspace）；别的一律留给编辑控件
            if key == VK_BACK && hooks.as_ref().and_then(|h| h.backspace.as_ref()).is_some_and(|f| f()) {
                return win::OK;
            }
            // Ctrl+Delete：删掉光标右边的一个词。Ctrl+退格的按键消息也先吃掉：输入控件把它当普通退格，
            // 会先删掉一个字符；真正删词等 TranslateMessage 跟着送来的字符 0x7F（见下面）
            if win::key_down(VK_CONTROL.0 as i32) {
                if key == VK_DELETE {
                    delete_word(hwnd, false);
                    return win::OK;
                }
                if key == VK_BACK {
                    return win::OK;
                }
            }
            // Ctrl+C/V/X/Z 和光标键留给编辑控件（Ctrl+A 在下面的字符消息里接住）；
            // Ctrl+T/W/L/R/Tab 这些是浏览器的
            if let Some((action, arg)) = crate::window::shortcut(wp.0 as u16 as i32) {
                shell::post_arg(action, arg);
                return win::OK;
            }
            // 没按修饰键的 Tab / Shift+Tab：交给输入框自己的；没设的话焦点走进页面
            if key == VK_TAB && !win::key_down(VK_CONTROL.0 as i32) && !win::key_down(VK_MENU.0 as i32) {
                let shift = win::key_down(VK_SHIFT.0 as i32);
                if !call_if(hooks.as_ref().and_then(|h| h.tab.as_ref()), shift) {
                    crate::window::focus_page();
                }
                return win::OK;
            }
        }
        // 回车在上面吃掉后 TranslateMessage 还会送来一个回车字符：不放进输入框
        WM_CHAR if wp.0 == b'\r' as usize && !composing(hwnd) => return win::OK,
        // Ctrl+A：系统只给多行的输入控件做了全选，单行的收到字符 0x01 没反应，在这里接住
        WM_CHAR if wp.0 == 0x01 && !composing(hwnd) => {
            select_all(Field(hwnd));
            return win::OK;
        }
        // Ctrl+退格：字符 0x7F，删掉光标左边的一个词
        WM_CHAR if wp.0 == 0x7F && !composing(hwnd) => {
            delete_word(hwnd, true);
            return win::OK;
        }
        // 分隔符：输入法正在组字时它是「上屏」之类的，不算
        WM_CHAR if is_separator(wp.0 as u32) && !composing(hwnd) => {
            if let Some(f) = hooks.as_ref().and_then(|h| h.separator.as_ref()) {
                f();
                return win::OK;
            }
        }
        // 鼠标点进原来没有焦点的输入框：系统控件把光标放到点击处，「聚焦时全选」就落空了——点一下文字，
        // 选区反而没了（以前只有点到输入框外面的边沿才全选）。设了「点进来就全选」的输入框（只有地址栏，
        // 见 [`click_selects_all`]）第一次点进来补上整段选中：直接输入就是替换。
        // 已经在里面时的点击照旧，光标落在点击处——不然鼠标没法定位（和 Chrome 一样）。
        // 对话框里的输入框不设这一项：点哪儿光标落哪儿。输入法正在组字时也不动选区
        WM_LBUTTONDOWN
            if !FOCUSED.with_borrow(|set| set.contains(&id))
                && CLICK_SELECT_ALL.with_borrow(|set| set.contains(&id))
                && !composing(hwnd) =>
        {
            let r = call(wp, lp);
            select_all(Field(hwnd));
            return r;
        }
        WM_SETFOCUS => {
            // 先记下「有焦点」，再交给控件：控件在这一步里就会重画、来问背景色，底色得按新的状态给
            // （地址栏、历史搜索框：有焦点白、没焦点浅灰）
            FOCUSED.with_borrow_mut(|set| {
                set.insert(id);
            });
            let r = call(wp, lp);
            // 聚焦时全选：直接输入就是替换
            if SELECT_ALL.with_borrow(|set| set.contains(&id)) {
                select_all(Field(hwnd));
            }
            call_if(hooks.as_ref().and_then(|h| h.focus.as_ref()), true);
            repaint(hwnd);
            return r;
        }
        WM_KILLFOCUS => {
            FOCUSED.with_borrow_mut(|set| {
                set.remove(&id);
            });
            let r = call(wp, lp);
            call_if(hooks.as_ref().and_then(|h| h.focus.as_ref()), false);
            // 底板跟着焦点换了色，控件也得按新的底色重画：不然留着的是上一个状态的颜色，
            // 没焦点之后它就不动了，浅灰的药丸里夹着一条白的
            repaint(hwnd);
            return r;
        }
        // 控件没了：它的记录一并清掉
        WM_NCDESTROY => {
            OLD.with_borrow_mut(|m| {
                m.remove(&id);
            });
            HOOKS.with_borrow_mut(|m| {
                m.remove(&id);
            });
            SELECT_ALL.with_borrow_mut(|m| {
                m.remove(&id);
            });
            CLICK_SELECT_ALL.with_borrow_mut(|m| {
                m.remove(&id);
            });
            FOCUSED.with_borrow_mut(|m| {
                m.remove(&id);
            });
            TEXT_PX.with_borrow_mut(|m| {
                m.remove(&id);
            });
            if let Some(font) = FONTS.with_borrow_mut(|m| m.remove(&id)) {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }
        _ => {}
    }
    call(wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_word_stops_at_separators_and_single_cjk_characters() {
        let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let url = units("https://example.com/path");
        // 光标在末尾：删掉一个词；再删是一串分隔符
        assert_eq!(word_edge(&url, url.len(), true), units("https://example.com/").len());
        let site = units("https://example.com/");
        assert_eq!(word_edge(&site, site.len(), true), units("https://example.com").len());
        // 已经在开头：没有可删的
        assert_eq!(word_edge(&url, 0, true), 0);
        // 往右：词、一个点、一个斜杠
        assert_eq!(word_edge(&url, 8, false), 15);
        assert_eq!(word_edge(&url, 15, false), 16);
        assert_eq!(word_edge(&url, 19, false), 20);
        assert_eq!(word_edge(&url, url.len(), false), url.len());
        // 汉字一个字算一个词；英文单词整个算
        let mixed = units("网址example");
        assert_eq!(word_edge(&mixed, mixed.len(), true), 2);
        assert_eq!(word_edge(&mixed, 2, true), 1);
        // 一个字的两个代理项算一体，光标落在它中间也不拆开
        let emoji = units("\u{1F600}ab");
        assert_eq!(emoji.len(), 4);
        assert_eq!(word_edge(&emoji, 4, true), 2);
        assert_eq!(word_edge(&emoji, 2, true), 0);
        assert_eq!(word_edge(&emoji, 1, true), 0);
        // 一串空格一起删
        let spaced = units("a  b");
        assert_eq!(word_edge(&spaced, 4, true), 3);
        assert_eq!(word_edge(&spaced, 3, true), 1);
    }

    #[test]
    fn control_colors_keep_their_channels() {
        // 0xAARRGGBB → COLORREF（0x00BBGGRR）：这边的红在高字节，COLORREF 的红在低字节。
        // 早先把低字节当成了红，控件底色红蓝对调，和四周底板差着几个色阶
        assert_eq!(colorref(0xF1F3F4).0, 0xF4F3F1);
        assert_eq!(colorref(0xFF0B_57D0).0, 0xD057_0B);
        assert_eq!(colorref(0x00FF_0000).0, 0x0000_FF);
        assert_eq!(colorref(0x0000_00FF).0, 0xFF00_00);
    }

    #[test]
    fn the_control_is_one_text_line_tall_and_centered() {
        // 28 高的底板、13 像素的字：控件只占一行文字的高（十几像素），上下留白相等
        let (x, y, w, h) = control_rect(Scale(1.0), (134.0, 42.0, 840.0, 28.0), 13.0);
        assert_eq!((x, w), (134, 840));
        assert!((14..=20).contains(&h), "一行 13 像素的字高 {h}");
        let (above, below) = (y - 42, 42 + 28 - (y + h));
        assert!((above - below).abs() <= 1, "上留白 {above}、下留白 {below}");
        assert!(above >= 3, "贴顶了：上留白只有 {above}");

        // 底板比一行文字还矮：不超出底板
        assert_eq!(control_rect(Scale(1.0), (0.0, 10.0, 100.0, 12.0), 13.0), (0, 10, 100, 12));

        // 200% 缩放：字和留白一起放大
        let (_, y2, _, h2) = control_rect(Scale(2.0), (134.0, 42.0, 840.0, 28.0), 13.0);
        assert!(h2 >= h * 2 - 1, "200% 时一行文字高 {h2}（100% 时 {h}）");
        let (above, below) = (y2 - 84, 84 + 56 - (y2 + h2));
        assert!((above - below).abs() <= 1, "200%：上留白 {above}、下留白 {below}");
    }
}
