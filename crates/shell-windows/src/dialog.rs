//! 小对话框：带几个输入框的表单（编辑收藏），「确定」「取消」两个按钮。
//! 系统的对话框要资源模板，TaskDialog 要 comctl32 v6（得嵌清单），都不用：自己拼一个普通窗口——
//! 系统的标题栏和关闭按钮，里面是标签 + 输入框（fields.rs）+ 自绘的两个按钮。
//! Enter = 确定，Esc = 取消，Tab / Shift+Tab 在输入框之间走。弹出期间主窗口不可点。

use crate::fields::{self, Field, Hooks, Key};
use crate::gfx::{self, Canvas, Painter};
use crate::win::{self, Scale};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: PCWSTR = w!("X1BrowserDialog");
/// windows 这个版本的绑定里没有它（Controls 里那个同名常量是另一个消息）
const WM_MOUSELEAVE: u32 = 0x02A3;
type Rect = crate::gfx::Rect;

/// 对话框的宽度（逻辑像素）
const WIDTH: f32 = 400.0;
const MARGIN: f32 = 24.0;
/// 标签占的宽度：输入框从它右边开始
const LABEL_W: f32 = 60.0;
const FIELD_H: f32 = 24.0;
/// 输入框之间的行距
const ROW: f32 = 38.0;
const BTN_W: f32 = 72.0;
const BTN_H: f32 = 28.0;
const BTN_GAP: f32 = 8.0;
const TEXT_PX: f32 = 13.0;

const BG: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);
const TEXT: gfx::Color = gfx::rgb(0x20, 0x21, 0x24);
const NOTE: gfx::Color = gfx::rgb(0x5F, 0x63, 0x68);
const ACCENT: gfx::Color = gfx::rgb(0x1A, 0x73, 0xE8);
const ACCENT_HOVER: gfx::Color = gfx::rgb(0x17, 0x66, 0xD2);
const FIELD_BORDER: gfx::Color = gfx::rgb(0xC4, 0xC7, 0xCB);
const CANCEL_BG: gfx::Color = gfx::rgb(0xF1, 0xF3, 0xF4);
const CANCEL_HOVER: gfx::Color = gfx::rgb(0xE8, 0xEA, 0xED);

/// 要填的表单
pub struct Form<'a> {
    pub title: &'a str,
    /// 标题下面的一句说明
    pub text: &'a str,
    /// (标签, 初始内容)
    pub fields: Vec<(&'a str, String)>,
    pub ok: &'a str,
    pub cancel: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Btn {
    Ok,
    Cancel,
}

struct Dialog {
    fields: Vec<Field>,
    text: String,
    labels: Vec<String>,
    ok: String,
    cancel: String,
}

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static DIALOG: RefCell<Option<Dialog>> = const { RefCell::new(None) };
    /// 用户按了确定（true）/ 取消（false）
    static DONE: Cell<Option<bool>> = const { Cell::new(None) };
    static HOVER: Cell<Option<Btn>> = const { Cell::new(None) };
    static PRESSED: Cell<Option<Btn>> = const { Cell::new(None) };
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    /// 自检用：不动窗口，直接把这个答案交回去
    static AUTO: RefCell<Option<Option<Vec<String>>>> = const { RefCell::new(None) };
    /// 自检用：提示不真弹（系统消息框会卡住自检），只把文字记下来
    static SILENT: Cell<bool> = const { Cell::new(false) };
    static ALERTS: RefCell<Vec<String>> = RefCell::new(Vec::new());
}

/// 提示一句（只有「确定」的系统消息框）。和表单一样挂在主窗口上
pub fn alert(owner: HWND, title: &str, text: &str) {
    if SILENT.with(Cell::get) {
        ALERTS.with_borrow_mut(|a| a.push(text.to_string()));
        return;
    }
    let (text, title) = (win::wide(text), win::wide(title));
    unsafe {
        let _ = MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_OK | MB_ICONWARNING);
    }
}

// ---- 几何（相对对话框客户区左上角的逻辑坐标）----

/// 说明文字那一行连下面的间距；没有说明就没有
fn text_height(text: &str) -> f32 {
    if text.is_empty() {
        0.0
    } else {
        30.0
    }
}

/// 第一个输入框的顶边
fn top(text: &str) -> f32 {
    MARGIN + text_height(text)
}

/// 第 i 个输入框（内容区）
fn field_rect(i: usize, text: &str) -> Rect {
    (MARGIN + LABEL_W, top(text) + i as f32 * ROW, WIDTH - MARGIN * 2.0 - LABEL_W, FIELD_H)
}

fn label_rect(i: usize, text: &str) -> Rect {
    (MARGIN, top(text) + i as f32 * ROW, LABEL_W - 8.0, FIELD_H)
}

fn buttons_y(n: usize, text: &str) -> f32 {
    top(text) + n as f32 * ROW + 8.0
}

fn client_height(n: usize, text: &str) -> f32 {
    buttons_y(n, text) + BTN_H + MARGIN
}

fn ok_rect(n: usize, text: &str) -> Rect {
    (WIDTH - MARGIN - BTN_W, buttons_y(n, text), BTN_W, BTN_H)
}

fn cancel_rect(n: usize, text: &str) -> Rect {
    (WIDTH - MARGIN - BTN_W - BTN_GAP - BTN_W, buttons_y(n, text), BTN_W, BTN_H)
}

/// (x, y) 落在哪个按钮上
fn button_at(x: f32, y: f32, n: usize, text: &str) -> Option<Btn> {
    let contains = |r: Rect| crate::drawer::contains(r, x, y);
    if contains(ok_rect(n, text)) {
        Some(Btn::Ok)
    } else if contains(cancel_rect(n, text)) {
        Some(Btn::Cancel)
    } else {
        None
    }
}

// ---- 弹出 ----

/// 弹出表单，跑到用户按了确定 / 取消为止。确定 = 各输入框此刻的内容；取消、点 × 关掉 = None
pub fn form(owner: HWND, form: &Form) -> Option<Vec<String>> {
    if let Some(answer) = AUTO.with_borrow_mut(|auto| auto.take()) {
        return answer;
    }
    let hwnd = open(owner, form)?;
    collect(run(hwnd))
}

/// 用户按了确定 / 取消
fn finish(ok: bool) {
    DONE.with(|done| done.set(Some(ok)));
}

fn invalidate() {
    let hwnd = WINDOW.with(Cell::get);
    if !hwnd.is_invalid() {
        win::invalidate(hwnd);
    }
}

/// Tab / Shift+Tab：焦点挪到下一个 / 上一个输入框，转着圈走
fn move_focus(back: bool) {
    let next = DIALOG.with_borrow(|slot| {
        let d = slot.as_ref()?;
        let n = d.fields.len();
        if n < 2 {
            return None;
        }
        let i = d.fields.iter().position(|f| f.focused()).unwrap_or(usize::MAX);
        // 没有输入框有焦点：从头（倒着走就从尾）
        let j = match i {
            usize::MAX => {
                if back {
                    n - 1
                } else {
                    0
                }
            }
            i => (i + if back { n - 1 } else { 1 }) % n,
        };
        Some(d.fields[j])
    });
    if let Some(field) = next {
        field.focus();
    }
}

/// 建出对话框、显示出来，焦点放进第一个输入框
fn open(owner: HWND, form: &Form) -> Option<HWND> {
    let hwnd = build(owner, form)?;
    unsafe {
        let _ = EnableWindow(owner, false);
    }
    win::show_window(hwnd, SW_SHOW);
    let first = DIALOG.with_borrow(|slot| slot.as_ref().and_then(|d| d.fields.first().copied()));
    if let Some(first) = first {
        first.focus();
    }
    Some(hwnd)
}

/// 对话框结束后收尾：读出各输入框的内容，销毁窗口，主窗口恢复可点。
/// `done` 是 None（取消）或者 Some(false) 时交回 None
fn collect(done: Option<bool>) -> Option<Vec<String>> {
    let values = done.filter(|ok| *ok).and_then(|_| {
        DIALOG.with_borrow(|slot| slot.as_ref().map(|d| d.fields.iter().map(Field::text).collect()))
    });
    let hwnd = WINDOW.with(Cell::get);
    if !hwnd.is_invalid() {
        unsafe {
            // 先问归属再销毁：销毁之后就问不到了
            let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
            let _ = DestroyWindow(hwnd);
            if !owner.is_invalid() {
                let _ = EnableWindow(owner, true);
                let _ = SetForegroundWindow(owner);
            }
        }
    }
    values
}

/// 自己跑消息循环，直到用户按了确定 / 取消、或者关掉了对话框。
/// 中途收到 WM_QUIT（主窗口没了）：原样放回去，让外面的循环也退出
fn run(hwnd: HWND) -> Option<bool> {
    DONE.with(|done| done.set(None));
    unsafe {
        let mut msg = MSG::default();
        loop {
            // -1 是出错，0 是 WM_QUIT
            let got = GetMessageW(&mut msg, None, 0, 0).0;
            if got <= 0 {
                if got == 0 {
                    let _ = PostQuitMessage(msg.wParam.0 as i32);
                }
                return None;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if let Some(done) = DONE.with(Cell::get) {
                return Some(done);
            }
            // 窗口要是被别处销毁了，也照样退出
            if !IsWindow(Some(hwnd)).as_bool() {
                return Some(false);
            }
        }
    }
}

fn build(owner: HWND, form: &Form) -> Option<HWND> {
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(proc),
        hInstance: win::instance(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    let n = form.fields.len();
    let dpi = unsafe { GetDpiForWindow(owner) };
    // 主窗口还没建好时问到的是 0：按 96 算
    let scale = Scale(if dpi == 0 { 96 } else { dpi } as f32 / 96.0);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
    let mut outer = RECT { left: 0, top: 0, right: scale.px(WIDTH), bottom: scale.px(client_height(n, form.text)) };
    unsafe {
        RegisterClassExW(&class);
        // 标题栏和边框按主窗口的 DPI 算：建出来客户区正好是想要的大小
        let _ = AdjustWindowRectExForDpi(&mut outer, style, false, WINDOW_EX_STYLE(0), dpi);
    }
    let (w, h) = (outer.right - outer.left, outer.bottom - outer.top);
    // 摆在主窗口正中
    let mut frame = RECT::default();
    unsafe {
        let _ = GetWindowRect(owner, &mut frame);
    }
    let x = frame.left + (frame.right - frame.left - w) / 2;
    let y = frame.top + (frame.bottom - frame.top - h) / 2;
    let title = win::wide(form.title);
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            PCWSTR(title.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            Some(owner),
            None,
            Some(win::instance()),
            None,
        )
        .ok()?
    };
    WINDOW.with(|slot| slot.set(hwnd));
    let scale = Scale::for_window(hwnd);
    let fields: Vec<Field> = (0..n)
        .map(|i| {
            Field::create(hwnd, scale, field_rect(i, form.text), TEXT_PX, true, Hooks {
                // 只管回车和 Esc；退格这些编辑文字的键不归这里，交给控件
                key: Some(Rc::new(|key| {
                    match key {
                        Key::Enter => finish(true),
                        Key::Escape => finish(false),
                    }
                    true
                })),
                focus: Some(Rc::new(|_| invalidate())),
                tab: Some(Rc::new(|shift| move_focus(shift))),
                ..Hooks::default()
            })
        })
        .collect();
    for (field, (_, value)) in fields.iter().zip(&form.fields) {
        field.set_text(value);
        field.show(true);
    }
    DIALOG.with_borrow_mut(|slot| {
        *slot = Some(Dialog {
            fields,
            text: form.text.to_string(),
            labels: form.fields.iter().map(|(label, _)| label.to_string()).collect(),
            ok: form.ok.to_string(),
            cancel: form.cancel.to_string(),
        });
    });
    Some(hwnd)
}

// ---- 窗口过程 ----

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            return win::OK;
        }
        // 标题栏上的 × = 取消。窗口由 collect() 销毁
        WM_CLOSE => {
            finish(false);
            return win::OK;
        }
        WM_NCDESTROY => {
            WINDOW.with(|slot| slot.set(HWND::default()));
            DIALOG.with_borrow_mut(|slot| slot.take());
        }
        WM_CTLCOLOREDIT => {
            let control = HWND(lp.0 as isize as *mut c_void);
            if let Some(brush) = fields::colors(HDC(wp.0 as *mut c_void), control, BG) {
                return LRESULT(brush.0 as isize);
            }
        }
        // 焦点不在输入框里的时候（窗口自己有焦点）回车 / Esc 也管用
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = VIRTUAL_KEY(wp.0 as u16);
            if key == VK_RETURN {
                finish(true);
                return win::OK;
            }
            if key == VK_ESCAPE {
                finish(false);
                return win::OK;
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = win::pos(lp);
            on_move(hwnd, Some(logical(hwnd, (x, y))));
            return win::OK;
        }
        WM_MOUSELEAVE => {
            TRACKING.with(|t| t.set(false));
            if HOVER.with(|h| h.replace(None)).is_some() {
                invalidate();
            }
            return win::OK;
        }
        WM_LBUTTONDOWN => {
            let (x, y) = win::pos(lp);
            let hit = hit_button(logical(hwnd, (x, y)));
            if hit.is_some() {
                unsafe {
                    SetCapture(hwnd);
                }
            }
            PRESSED.with(|p| p.set(hit));
            invalidate();
            return win::OK;
        }
        WM_LBUTTONUP => {
            let (x, y) = win::pos(lp);
            let hit = hit_button(logical(hwnd, (x, y)));
            let pressed = PRESSED.with(Cell::get);
            // 释放捕获会送来 WM_CAPTURECHANGED，把按下的状态清掉
            unsafe {
                let _ = ReleaseCapture();
            }
            // 按下和抬起在同一个按钮上才算点击
            if hit.is_some() && hit == pressed {
                finish(hit == Some(Btn::Ok));
            }
            invalidate();
            return win::OK;
        }
        WM_CAPTURECHANGED => {
            PRESSED.with(|p| p.set(None));
            invalidate();
            return win::OK;
        }
        WM_SETCURSOR => {
            if hand_cursor(hwnd, lp) {
                return LRESULT(1);
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// 客户区坐标（设备像素）→ 逻辑坐标
fn logical(hwnd: HWND, at: (i32, i32)) -> (f32, f32) {
    let s = Scale::for_window(hwnd);
    (at.0 as f32 / s.0, at.1 as f32 / s.0)
}

/// (x, y)（逻辑坐标）落在哪个按钮上
fn hit_button(at: (f32, f32)) -> Option<Btn> {
    DIALOG.with_borrow(|slot| slot.as_ref().and_then(|d| button_at(at.0, at.1, d.fields.len(), &d.text)))
}

fn on_move(hwnd: HWND, at: Option<(f32, f32)>) {
    track_leave(hwnd);
    let Some(at) = at else { return };
    let hit = hit_button(at);
    if hit != HOVER.with(|h| h.replace(hit)) {
        invalidate();
    }
}

/// 鼠标离开窗口时要有通知，好把悬停高亮清掉
fn track_leave(hwnd: HWND) {
    if TRACKING.with(Cell::get) {
        return;
    }
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    let ok = unsafe { TrackMouseEvent(&mut tme).is_ok() };
    TRACKING.with(|t| t.set(ok));
}

/// 鼠标在按钮上时用手形光标。返回是不是归这里管
fn hand_cursor(hwnd: HWND, lp: LPARAM) -> bool {
    // lParam 低位是命中结果：只有客户区归这里管
    if lp.0 as u32 & 0xFFFF != HTCLIENT as u32 {
        return false;
    }
    let Some(at) = win::cursor_in(hwnd) else { return false };
    if hit_button(logical(hwnd, at)).is_none() {
        return false;
    }
    unsafe {
        if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
            SetCursor(Some(cursor));
        }
    }
    true
}

// ---- 绘制 ----

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let (w, h) = win::client_size(hwnd);
    if let Some(c) = Canvas::new(hdc, w, h) {
        c.clear(BG);
        let p = Painter::new(&c, Scale::for_window(hwnd), (0.0, 0.0));
        let (hover, pressed) = (HOVER.with(Cell::get), PRESSED.with(Cell::get));
        DIALOG.with_borrow(|slot| {
            let Some(d) = slot.as_ref() else { return };
            let n = d.fields.len();
            if !d.text.is_empty() {
                let text = p.ellipsis(&d.text, WIDTH - MARGIN * 2.0, 12.5);
                p.text_in(&text, (MARGIN, MARGIN, WIDTH - MARGIN * 2.0, 20.0), 12.5, false, NOTE, Canvas::LEFT);
            }
            for (i, field) in d.fields.iter().enumerate() {
                p.text_in(&d.labels[i], label_rect(i, &d.text), TEXT_PX, false, TEXT, Canvas::LEFT);
                draw_field(&p, field_rect(i, &d.text), field.focused());
            }
            draw_button(&p, ok_rect(n, &d.text), &d.ok, hover == Some(Btn::Ok), pressed == Some(Btn::Ok), true);
            draw_button(
                &p,
                cancel_rect(n, &d.text),
                &d.cancel,
                hover == Some(Btn::Cancel),
                pressed == Some(Btn::Cancel),
                false,
            );
        });
        c.bit();
    }
    unsafe {
        let _ = EndPaint(hwnd, &mut ps);
    }
}

/// 输入框的边框：有焦点时是蓝的。输入控件自己没有边，嵌在边框里面。
/// 铺完边框色要把里面盖回底色，四边才是 1 像素的一圈：控件只有一行文字高、
/// 在框里上下居中（见 fields::control_rect），只铺不盖的话上下会各露出几像素的粗边
fn draw_field(p: &Painter, r: Rect, focused: bool) {
    let border = if focused { ACCENT } else { FIELD_BORDER };
    p.fill((r.0 - 1.0, r.1 - 1.0, r.2 + 2.0, r.3 + 2.0), border);
    p.fill(r, BG);
}

/// 「确定」是蓝底白字，「取消」是浅灰底深字
fn draw_button(p: &Painter, r: Rect, label: &str, hot: bool, down: bool, primary: bool) {
    let bg = match (primary, hot || down) {
        (true, true) => ACCENT_HOVER,
        (true, false) => ACCENT,
        (false, true) => CANCEL_HOVER,
        (false, false) => CANCEL_BG,
    };
    p.fill_round(r, 6.0, bg);
    let label = p.ellipsis(label, r.2 - 8.0, TEXT_PX);
    p.text_in(&label, r, TEXT_PX, false, if primary { BG } else { TEXT }, Canvas::CENTER);
}

// ---- 给自检程序用的入口。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 接下来的一次弹窗不真弹，直接交回这个答案（None = 取消）
    pub fn auto_answer(answer: Option<Vec<String>>) {
        AUTO.with_borrow_mut(|auto| *auto = Some(answer));
    }

    /// 提示不真弹，只把文字记下来（见 [`alerts`]）
    pub fn silence_alerts(on: bool) {
        SILENT.with(|s| s.set(on));
    }

    /// 到现在为止记下来的提示（按顺序）。取走就清空
    pub fn alerts() -> Vec<String> {
        ALERTS.with_borrow_mut(|a| std::mem::take(&mut *a))
    }

    /// 建出对话框（不上屏、不跑消息循环），自检里好往输入框里写、再按确定。
    /// 已经有一个开着时先关掉它
    pub fn open_dialog(owner: HWND, form: &Form) -> bool {
        if !WINDOW.with(Cell::get).is_invalid() {
            super::collect(None);
        }
        super::build(owner, form).is_some()
    }

    pub fn set_field(index: usize, text: &str) {
        DIALOG.with_borrow(|slot| {
            if let Some(field) = slot.as_ref().and_then(|d| d.fields.get(index)) {
                field.set_text(text);
            }
        });
    }

    /// 往第 index 个输入框送一个按键，就是敲键时控件收到的那几个消息：按下、TranslateMessage
    /// 送出的字符、抬起。送之前先把光标放到末尾：藏着、没焦点的控件光标停在开头，退格没东西可删。
    /// 回车送 \r，退格送 0x08，Esc 没有字符
    pub fn field_key(index: usize, vk: VIRTUAL_KEY) {
        let field = DIALOG.with_borrow(|slot| slot.as_ref().and_then(|d| d.fields.get(index).copied()));
        let Some(field) = field else { return };
        fields::to_end(field);
        let ch = match vk {
            k if k == VK_RETURN => Some(b'\r' as u32),
            k if k == VK_BACK => Some(0x08),
            _ => None,
        };
        unsafe {
            SendMessageW(field.0, WM_KEYDOWN, Some(WPARAM(vk.0 as usize)), Some(LPARAM(0)));
            if let Some(ch) = ch {
                SendMessageW(field.0, WM_CHAR, Some(WPARAM(ch as usize)), Some(LPARAM(0)));
            }
            SendMessageW(field.0, WM_KEYUP, Some(WPARAM(vk.0 as usize)), Some(LPARAM(0)));
        }
    }

    /// 相当于在第 index 个输入框里 (x, y)（控件自己客户区的设备像素）按了一下左键再松开
    pub fn field_click(index: usize, x: i32, y: i32) {
        let field = DIALOG.with_borrow(|slot| slot.as_ref().and_then(|d| d.fields.get(index).copied()));
        let Some(field) = field else { return };
        let at = crate::win::mk_pos(x, y);
        unsafe {
            SendMessageW(field.0, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at));
            SendMessageW(field.0, WM_LBUTTONUP, Some(WPARAM(0)), Some(at));
        }
    }

    /// 第 index 个输入框的选区 (起点, 终点)；没有选区时两者相等
    pub fn field_selection(index: usize) -> Option<(usize, usize)> {
        // 绑定里没有的 EM_GETSEL
        const EM_GETSEL: u32 = 0x00B0;
        let field = DIALOG.with_borrow(|slot| slot.as_ref().and_then(|d| d.fields.get(index).copied()))?;
        let (mut from, mut to) = (0u32, 0u32);
        unsafe {
            SendMessageW(
                field.0,
                EM_GETSEL,
                Some(WPARAM(&mut from as *mut u32 as usize)),
                Some(LPARAM(&mut to as *mut u32 as isize)),
            );
        }
        Some((from as usize, to as usize))
    }

    /// 各输入框此刻的内容
    pub fn fields() -> Vec<String> {
        DIALOG.with_borrow(|slot| {
            slot.as_ref().map_or_else(Vec::new, |d| d.fields.iter().map(Field::text).collect())
        })
    }

    /// 相当于按了「确定」/「取消」：收尾并交回结果
    pub fn finish_dialog(ok: bool) -> Option<Vec<String>> {
        super::collect(Some(ok))
    }

    /// 对话框客户区的大小（逻辑像素）
    pub fn client_size() -> (f32, f32) {
        let hwnd = WINDOW.with(Cell::get);
        let (w, h) = win::client_size(hwnd);
        let s = Scale::for_window(hwnd);
        (s.logical(w), s.logical(h))
    }

    /// 「确定」「取消」按钮的中心（逻辑坐标，相对对话框客户区）
    pub fn button(ok: bool) -> (f32, f32) {
        DIALOG.with_borrow(|slot| {
            let d = slot.as_ref()?;
            let r = if ok { ok_rect(d.fields.len(), &d.text) } else { cancel_rect(d.fields.len(), &d.text) };
            Some((r.0 + r.2 / 2.0, r.1 + r.3 / 2.0))
        })
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_fits_inside_the_dialog() {
        for (text, n) in [("", 0), ("可以修改标题和网址", 2), ("说明", 1)] {
            let (w, h) = (WIDTH, client_height(n, text));
            assert!(w > 0.0 && h > 0.0);
            if !text.is_empty() {
                assert!(MARGIN + 20.0 <= top(text), "说明压到第一个输入框");
            }
            for i in 0..n {
                let f = field_rect(i, text);
                let l = label_rect(i, text);
                // 标签在输入框左边，同一行，都不出界
                assert!(l.0 + l.2 <= f.0 && l.1 == f.1, "第 {i} 行");
                assert!(f.0 + f.2 <= w - MARGIN + 0.001, "输入框出界");
                if i > 0 {
                    assert!(f.1 >= field_rect(i - 1, text).1 + FIELD_H, "输入框叠在一起");
                }
            }
            // 两个按钮在最下面一行，取消在确定左边，都不出界
            let (ok, cancel) = (ok_rect(n, text), cancel_rect(n, text));
            assert!(cancel.0 + cancel.2 <= ok.0 && ok.0 + ok.2 <= w - MARGIN + 0.001);
            assert!(ok.1 + ok.3 <= h - MARGIN + 0.001, "按钮出界");
            let first = if n == 0 { MARGIN } else { field_rect(n - 1, text).1 + FIELD_H };
            assert!(ok.1 >= first, "按钮压到输入框");
        }
    }

    #[test]
    fn buttons_are_hit_where_they_are_drawn() {
        let (text, n) = ("说明", 2);
        let ok = ok_rect(n, text);
        assert_eq!(button_at(ok.0 + ok.2 / 2.0, ok.1 + ok.3 / 2.0, n, text), Some(Btn::Ok));
        let cancel = cancel_rect(n, text);
        assert_eq!(
            button_at(cancel.0 + cancel.2 / 2.0, cancel.1 + cancel.3 / 2.0, n, text),
            Some(Btn::Cancel)
        );
        // 按钮之间的缝、输入框上、空白处都算没有
        assert_eq!(button_at(cancel.0 + cancel.2 + BTN_GAP / 2.0, ok.1 + 5.0, n, text), None);
        assert_eq!(button_at(30.0, 30.0, n, text), None);
        // 没有说明文字时整体上移
        assert!(ok_rect(n, "").1 < ok.1);
    }

    #[test]
    fn the_field_border_is_one_pixel_on_every_side() {
        // 控件只有一行文字高、在框里上下居中：边框要是铺满整块的，上下会各露出几个像素的粗边。
        // 铺完边框色得把里面盖回底色，四边都只剩 1 像素
        gfx::startup();
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, 200, 60).expect("离屏画布");
        unsafe {
            ReleaseDC(None, screen);
        }
        c.clear(BG);
        let p = Painter::new(&c, Scale(1.0), (0.0, 0.0));
        // 框在 (10, 10, 100, 24)：边线落在第 9 / 34 行、第 9 / 110 列
        draw_field(&p, (10.0, 10.0, 100.0, 24.0), true);
        for (x, y) in [(60, 9), (60, 34), (9, 22), (110, 22)] {
            assert_eq!(c.pixel(x, y), Some(ACCENT), "边线 ({x},{y})");
        }
        // 边线内侧（上下那两处是控件够不着的留白）和外侧都是底色
        for (x, y) in [(60, 10), (60, 33), (10, 22), (109, 22), (60, 8), (60, 35), (8, 22), (111, 22)] {
            assert_eq!(c.pixel(x, y), Some(BG), "边线内外 ({x},{y})");
        }
    }
}
