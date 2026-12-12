//! 收藏抽屉：两行一项（标题 / 网址）。
//! 默认是浏览模式——没有复选框和行内操作按钮，点击整行打开网页（hover 高亮）；
//! 点右上「编辑」进入编辑模式，才出现勾选、重命名、上移/下移、删除与批量删除。
//! 工具条只保留「添加当前页 / 编辑」；「新标签打开」「悬停展开收藏栏」是全局偏好，
//! 放在设置页，避免窄宽度下工具条文字重叠。

use crate::shell::with_shell;
use lite_core::bookmarks::Bookmark;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use block2::RcBlock;
use objc2_app_kit::{
    NSBezierPath, NSBorderType, NSColor, NSCursor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSScrollView, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

pub const ROW_H: f64 = 56.0;
const BAR_H: f64 = 44.0;
/// 编辑模式下列表顶部的「全选」行
const HEADER_H: f64 = 34.0;
const PAD: f64 = 16.0;
const CHECK: f64 = 16.0;
const ACTION: f64 = 22.0;
const ACTION_GAP: f64 = 6.0;
const BTN_H: f64 = 28.0;
const BTN_W: f64 = 64.0;
const BTN_GAP: f64 = 6.0;
/// 行首网站图标的边长
const ICON_PT: f64 = crate::favicon::ICON_PT;
/// 图标与文字之间的间距
const ICON_TEXT_GAP: f64 = 10.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum RowAction {
    /// 浏览模式：点击整行打开（当前标签）
    Open,
    /// 浏览模式：行尾按钮 / 右键菜单 —— 在新标签页打开
    OpenNewTab,
    Check,
    Edit,
    Up,
    Down,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum BarAction {
    AddCurrent,
    DeleteSelected,
    /// 「编辑」/「完成」
    ToggleEdit,
}

/// 每窗一份面板实例与 UI 状态（多窗口抽屉互不抢视图/状态）
struct BmPanel {
    selected: RefCell<HashSet<String>>,
    list: RefCell<Option<Retained<BookmarksList>>>,
    root: RefCell<Option<Retained<BookmarksRoot>>>,
    scroll: RefCell<Option<Retained<NSScrollView>>>,
    hover_bar: Cell<Option<BarAction>>,
    editing: Cell<bool>,
    context_url: RefCell<String>,
    cursor_hand: Cell<bool>,
    cursor_timer: RefCell<Option<Retained<objc2_foundation::NSTimer>>>,
}
impl Default for BmPanel {
    fn default() -> Self {
        BmPanel {
            selected: RefCell::new(HashSet::new()),
            list: RefCell::new(None),
            root: RefCell::new(None),
            scroll: RefCell::new(None),
            hover_bar: Cell::new(None),
            editing: Cell::new(false),
            context_url: RefCell::new(String::new()),
            cursor_hand: Cell::new(false),
            cursor_timer: RefCell::new(None),
        }
    }
}
thread_local! {
    static PANELS: RefCell<std::collections::HashMap<u64, std::rc::Rc<BmPanel>>> =
        RefCell::new(std::collections::HashMap::new());
    static BM_CTX: Cell<u64> = const { Cell::new(0) };
}
fn ctx_win() -> u64 { BM_CTX.with(|c| c.get()) }
pub fn set_context(win: u64) { BM_CTX.with(|c| c.set(win)); }
fn active_win() -> u64 { crate::shell::with_shell(|sh| sh.id).unwrap_or(0) }
fn with_cur<R>(f: impl FnOnce(&BmPanel) -> R) -> R {
    let rc = PANELS.with(|m| {
        let mut m = m.borrow_mut();
        m.entry(ctx_win()).or_insert_with(|| std::rc::Rc::new(BmPanel::default())).clone()
    });
    f(&rc)
}


fn set_list_cursor(hand: bool) {
    with_cur(|p| p.cursor_hand.set(hand));
    ensure_cursor_timer();
}

fn ensure_cursor_timer() {
    with_cur(|p| { let t = &p.cursor_timer;
        if t.borrow().is_some() {
            return;
        }
        let block = RcBlock::new(|_t: std::ptr::NonNull<objc2_foundation::NSTimer>| {
            let list = with_cur(|p| p.list.borrow().clone());
            let Some(list) = list else {
                stop_cursor_timer();
                return;
            };
            if list.isHiddenOrHasHiddenAncestor() {
                stop_cursor_timer();
                return;
            }
            if crate::shell::with_shell(|sh| sh.pointer_over_resize_strip()).unwrap_or(false) {
                crate::drawer::set_resize_cursor();
                return;
            }
            let want = if with_cur(|p| p.cursor_hand.get()) {
                NSCursor::pointingHandCursor()
            } else {
                NSCursor::arrowCursor()
            };
            // 目标光标已生效就跳过：系统光标是单例，指针比较即可；避免 100Hz 重复 set
            if std::ptr::eq(Retained::as_ptr(&NSCursor::currentCursor()), Retained::as_ptr(&want)) {
                return;
            }
            want.set();
        });
        let timer = unsafe {
            objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                0.01,
                true,
                &block,
            )
        };
        *t.borrow_mut() = Some(timer);
    });
}

fn stop_cursor_timer() {
    with_cur(|p| { let t = &p.cursor_timer;
        if let Some(timer) = t.borrow_mut().take() {
            timer.invalidate();
        }
    });
}

fn editing() -> bool {
    with_cur(|p| p.editing.get())
}

fn rows() -> Vec<Bookmark> {
    with_shell(|sh| sh.bookmarks.all()).unwrap_or_default()
}

/// 行首网站图标的横坐标。编辑模式在前面多一个复选框，图标和文字一起右移。
fn icon_x(editing: bool) -> f64 {
    if editing {
        PAD + CHECK + 10.0
    } else {
        PAD
    }
}

/// 标题、网址的横坐标：图标右侧
fn text_x(editing: bool) -> f64 {
    icon_x(editing) + ICON_PT + ICON_TEXT_GAP
}

/// 第 `row` 行行首网站图标的位置（在行内垂直居中；坐标相对列表，不含全选行等偏移）
fn icon_rect(row: usize, editing: bool) -> NSRect {
    NSRect::new(
        NSPoint::new(
            icon_x(editing),
            row as f64 * ROW_H + (ROW_H - ICON_PT) / 2.0,
        ),
        NSSize::new(ICON_PT, ICON_PT),
    )
}

fn action_area_w() -> f64 {
    4.0 * ACTION + 3.0 * ACTION_GAP
}

fn text_max_width(width: f64, editing: bool) -> f64 {
    let right = if editing { action_area_w() } else { 0.0 };
    (width - text_x(editing) - right - PAD).max(40.0)
}

fn header_check_rect() -> NSRect {
    NSRect::new(
        NSPoint::new(PAD, (HEADER_H - CHECK) / 2.0),
        NSSize::new(CHECK, CHECK),
    )
}

fn check_rect(row: usize) -> NSRect {
    NSRect::new(
        NSPoint::new(PAD, row as f64 * ROW_H + (ROW_H - CHECK) / 2.0),
        NSSize::new(CHECK, CHECK),
    )
}

fn action_rect(row: usize, i: usize, width: f64) -> NSRect {
    let x0 = width - PAD - action_area_w();
    NSRect::new(
        NSPoint::new(
            x0 + i as f64 * (ACTION + ACTION_GAP),
            row as f64 * ROW_H + (ROW_H - ACTION) / 2.0,
        ),
        NSSize::new(ACTION, ACTION),
    )
}

fn add_rect() -> NSRect {
    NSRect::new(NSPoint::new(PAD, 8.0), NSSize::new(118.0, BTN_H))
}

/// 「编辑」/「完成」：最右
fn edit_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - BTN_W, 8.0),
        NSSize::new(BTN_W, BTN_H),
    )
}

/// 编辑模式：「删除所选（N）」
fn bulk_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - BTN_W - BTN_GAP - 130.0, 8.0),
        NSSize::new(130.0, BTN_H),
    )
}

fn offset_y(r: NSRect, dy: f64) -> NSRect {
    NSRect::new(NSPoint::new(r.origin.x, r.origin.y + dy), r.size)
}

fn inside(p: NSPoint, r: NSRect) -> bool {
    p.x >= r.origin.x
        && p.x < r.origin.x + r.size.width
        && p.y >= r.origin.y
        && p.y < r.origin.y + r.size.height
}

fn row_hit(p: NSPoint, rows: &[Bookmark], width: f64, editing: bool) -> Option<(usize, RowAction)> {
    let offset = if editing { HEADER_H } else { 0.0 };
    let y = p.y - offset;
    if y < 0.0 {
        return None;
    }
    let row = (y / ROW_H).floor() as usize;
    if row >= rows.len() {
        return None;
    }
    if !editing {
        // 浏览模式：整行都是「打开」（是否新标签由顶部开关决定）
        return Some((row, RowAction::Open));
    }
    // 编辑模式：行内容整体下移了 HEADER_H，命中测试也要用局部坐标
    let local = NSPoint::new(p.x, y);
    if inside(local, check_rect(row)) {
        return Some((row, RowAction::Check));
    }
    for (i, action) in [
        RowAction::Edit,
        RowAction::Up,
        RowAction::Down,
        RowAction::Delete,
    ]
    .iter()
    .enumerate()
    {
        if inside(local, action_rect(row, i, width)) {
            return Some((row, *action));
        }
    }
    // 编辑模式下点行内空白也算勾选（不用非得点中小方框）
    Some((row, RowAction::Check))
}

fn bar_hit(p: NSPoint, width: f64, editing: bool) -> Option<BarAction> {
    if p.y >= BAR_H {
        return None;
    }
    if inside(p, edit_rect(width)) {
        return Some(BarAction::ToggleEdit);
    }
    if editing {
        if inside(p, bulk_rect(width)) {
            return Some(BarAction::DeleteSelected);
        }
    } else if inside(p, add_rect()) {
        return Some(BarAction::AddCurrent);
    }
    None
}

// ============ 绘制 ============

unsafe fn rgb(r: f64, g: f64, b: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

unsafe fn gray(v: f64) -> Retained<NSColor> {
    rgb(v, v, v)
}

fn text_width(s: &str, size: f64) -> f64 {
    s.chars()
        .map(|c| if c.is_ascii() { size * 0.55 } else { size })
        .sum()
}

fn truncate(s: &str, max_w: f64, size: f64) -> String {
    if text_width(s, size) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0.0;
    for c in s.chars() {
        let cw = if c.is_ascii() { size * 0.55 } else { size };
        if w + cw + size > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let text = NSString::from_str(s);
    let values: [&objc2::runtime::AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}

unsafe fn draw_symbol(name: &str, rect: NSRect, color: &NSColor) {
    let config =
        objc2_app_kit::NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
    let Some(base) = objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    ) else {
        return;
    };
    let Some(icon) = base.imageWithSymbolConfiguration(&config) else {
        return;
    };
    const ICON: f64 = 13.0;
    let icon_rect = NSRect::new(
        NSPoint::new(
            rect.origin.x + (rect.size.width - ICON) / 2.0,
            rect.origin.y + (rect.size.height - ICON) / 2.0,
        ),
        NSSize::new(ICON, ICON),
    );
    icon.drawInRect(icon_rect);
}

unsafe fn draw_checkbox(rect: NSRect, checked: bool) {
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 3.0, 3.0);
    if checked {
        rgb(0.102, 0.451, 0.910).setFill();
        path.fill();
        draw_symbol("checkmark", rect, &NSColor::whiteColor());
    } else {
        NSColor::whiteColor().setFill();
        path.fill();
        path.setLineWidth(1.0);
        gray(0.72).setStroke();
        path.stroke();
    }
}

unsafe fn draw_pill_button(rect: NSRect, label: &str, hover: bool, color: &NSColor) {
    if hover {
        rgb(0.909, 0.941, 0.996).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0).fill();
    }
    let tw = text_width(label, 12.0);
    draw_text(
        label,
        rect.origin.x + (rect.size.width - tw) / 2.0,
        rect.origin.y + 7.0,
        12.0,
        false,
        color,
    );
}

unsafe fn render_bar(
    width: f64,
    selected_count: usize,
    editing: bool,
    hover: Option<BarAction>,
    bounds: NSRect,
) {
    let oy = bounds.origin.y;
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);

    // 「+ 添加当前页」只在浏览模式显示（编辑模式下让位给「删除所选」，窄宽度也不重叠）
    if !editing {
        let add = offset_y(add_rect(), oy);
        let add_active = hover == Some(BarAction::AddCurrent);
        rgb(if add_active { 0.824 } else { 0.909 }, if add_active { 0.886 } else { 0.941 }, 0.992).setFill();
        let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(add, 6.0, 6.0);
        path.fill();
        let add_label = "+ 添加当前页";
        let tw = text_width(add_label, 12.0);
        draw_text(
            add_label,
            add.origin.x + (add.size.width - tw) / 2.0,
            add.origin.y + 5.0,
            12.0,
            false,
            &rgb(0.102, 0.451, 0.910),
        );
    }

    if editing {
        // 编辑模式：删除所选 + 完成
        let bulk = offset_y(bulk_rect(width), oy);
        let enabled = selected_count > 0;
        let bulk_active = hover == Some(BarAction::DeleteSelected) && enabled;
        if enabled {
            rgb(if bulk_active { 0.996 } else { 0.988 }, 0.914, 0.914).setFill();
        } else {
            gray(0.96).setFill();
        }
        let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bulk, 6.0, 6.0);
        path.fill();
        let label = if enabled {
            format!("删除所选（{selected_count}）")
        } else {
            "删除所选".to_string()
        };
        let tw = text_width(&label, 12.0);
        let label_color = if enabled {
            rgb(0.85, 0.20, 0.20)
        } else {
            gray(0.6)
        };
        draw_text(
            &label,
            bulk.origin.x + (bulk.size.width - tw) / 2.0,
            bulk.origin.y + 5.0,
            12.0,
            false,
            &label_color,
        );
        draw_pill_button(
            offset_y(edit_rect(width), oy),
            "完成",
            hover == Some(BarAction::ToggleEdit),
            &rgb(0.102, 0.451, 0.910),
        );
    } else {
        // 浏览模式：只有「编辑」（偏好开关在设置页）
        draw_pill_button(
            offset_y(edit_rect(width), oy),
            "编辑",
            hover == Some(BarAction::ToggleEdit),
            &rgb(0.102, 0.451, 0.910),
        );
    }

    gray(0.90).setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(bounds.origin.x, bounds.origin.y + BAR_H - 1.0),
        NSSize::new(width, 1.0),
    ));
}

unsafe fn render_list(
    rows: &[Bookmark],
    selected: &HashSet<String>,
    editing: bool,
    hover_row: Option<usize>,
    hover_action: Option<RowAction>,
    width: f64,
    bounds: NSRect,
) {
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);
    if rows.is_empty() {
        draw_text(
            "还没有收藏。点上方「添加当前页」，或在网页上按 Cmd+D。",
            bounds.origin.x + PAD,
            bounds.origin.y + 18.0,
            12.0,
            false,
            &gray(0.5),
        );
        return;
    }
    let offset = if editing { HEADER_H } else { 0.0 };
    if editing {
        let hc = offset_y(header_check_rect(), bounds.origin.y);
        let all = rows.iter().all(|b| selected.contains(&b.url));
        draw_checkbox(hc, all);
        draw_text(
            "全选",
            hc.origin.x + CHECK + 10.0,
            hc.origin.y - 1.0,
            12.0,
            false,
            &gray(0.30),
        );
        if !selected.is_empty() {
            let label = format!("已选 {} / {}", selected.len(), rows.len());
            let tw = text_width(&label, 11.0);
            draw_text(
                &label,
                bounds.origin.x + width - PAD - tw,
                hc.origin.y + 1.0,
                11.0,
                false,
                &gray(0.5),
            );
        }
        gray(0.92).setFill();
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(bounds.origin.x + PAD, bounds.origin.y + HEADER_H - 1.0),
            NSSize::new(width - PAD * 2.0, 1.0),
        ));
    }
    for (i, b) in rows.iter().enumerate() {
        let y = bounds.origin.y + offset + i as f64 * ROW_H;
        if hover_row == Some(i) {
            if editing {
                rgb(0.953, 0.957, 0.965).setFill();
            } else {
                // 浏览模式：整行可点，hover 淡蓝底
                rgb(0.929, 0.945, 0.996).setFill();
            }
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(bounds.origin.x, y),
                NSSize::new(width, ROW_H),
            ));
        }
        if editing {
            draw_checkbox(offset_y(check_rect(i), bounds.origin.y + offset), selected.contains(&b.url));
        }
        // 网站图标按需异步取：还没取到、或这个站点没有图标时先画地球
        let r = offset_y(icon_rect(i, editing), bounds.origin.y + offset);
        crate::tabbar::draw_favicon(crate::favicon::site_icon(&b.url).as_deref(), r);
        let tx = text_x(editing);
        let tw = text_max_width(width, editing);
        draw_text(&truncate(&b.title, tw, 13.0), tx, y + 9.0, 13.0, false, &gray(0.14));
        draw_text(&truncate(&b.url, tw, 11.0), tx, y + 31.0, 11.0, false, &gray(0.45));

        if editing {
            // 编辑模式下操作按钮常驻，避免 hover 时才冒出来造成闪烁
            for (j, action) in [
                RowAction::Edit,
                RowAction::Up,
                RowAction::Down,
                RowAction::Delete,
            ]
            .iter()
            .enumerate()
            {
                let r = offset_y(action_rect(i, j, width), bounds.origin.y + offset);
                let active = hover_row == Some(i) && hover_action == Some(*action);
                if active {
                    rgb(0.909, 0.941, 0.996).setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 4.0, 4.0).fill();
                }
                let (name, color) = match action {
                    RowAction::Edit => ("square.and.pencil", rgb(0.28, 0.28, 0.32)),
                    RowAction::Up => ("arrow.up", rgb(0.28, 0.28, 0.32)),
                    RowAction::Down => ("arrow.down", rgb(0.28, 0.28, 0.32)),
                    RowAction::Delete => ("trash", rgb(0.75, 0.20, 0.20)),
                    RowAction::Open | RowAction::OpenNewTab | RowAction::Check => continue,
                };
                let icon_color = if active {
                    rgb(0.102, 0.451, 0.910)
                } else {
                    color
                };
                draw_symbol(name, r, &icon_color);
            }
        }
        gray(0.94).setFill();
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(bounds.origin.x + PAD, y + ROW_H - 1.0),
            NSSize::new(width - PAD * 2.0, 1.0),
        ));
    }
}

// ============ 视图 ============

pub struct RootIvars;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RootIvars]
    pub struct BookmarksRoot;

    impl BookmarksRoot {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let width = self.bounds().size.width;
            let selected_count = with_cur(|p| p.selected.borrow().len());
            let hover = with_cur(|p| p.hover_bar.get());
            render_bar(
                width,
                selected_count,
                editing(),
                hover,
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, BAR_H)),
            );
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(self.bounds().size.width, BAR_H)),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let hit = bar_hit(p, self.bounds().size.width, editing());
            if hit != with_cur(|p| p.hover_bar.get()) {
                with_cur(|p| p.hover_bar.set(hit));
                self.setNeedsDisplay(true);
            }
            crate::shell::set_cursor_after_event(hit.is_some());
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            if with_cur(|p| p.hover_bar.get()).is_some() {
                with_cur(|p| p.hover_bar.set(None));
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            match bar_hit(p, self.bounds().size.width, editing()) {
                Some(BarAction::AddCurrent) => crate::bookmarks_panel::add_current(),
                Some(BarAction::DeleteSelected) => crate::bookmarks_panel::delete_selected(),
                Some(BarAction::ToggleEdit) => crate::bookmarks_panel::toggle_edit(),
                None => {}
            }
        }
    }

    unsafe impl NSObjectProtocol for BookmarksRoot {}
}

impl BookmarksRoot {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = BookmarksRoot::alloc(mtm).set_ivars(RootIvars);
        unsafe { msg_send![super(this), init] }
    }
}

pub struct ListIvars {
    hover_row: Cell<Option<usize>>,
    hover_action: Cell<Option<RowAction>>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ListIvars]
    pub struct BookmarksList;

    impl BookmarksList {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let rows = rows();
            let selected = with_cur(|p| p.selected.borrow().clone());
            render_list(
                &rows,
                &selected,
                editing(),
                self.ivars().hover_row.get(),
                self.ivars().hover_action.get(),
                self.bounds().size.width,
                self.bounds(),
            );
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                self.bounds(),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let rows = rows();
            let edit = editing();
            let hit = row_hit(p, &rows, self.bounds().size.width, edit);
            let (row, action) = match hit {
                Some((r, a)) => (Some(r), Some(a)),
                None => (None, None),
            };
            if row != self.ivars().hover_row.get() || action != self.ivars().hover_action.get() {
                self.ivars().hover_row.set(row);
                self.ivars().hover_action.set(action);
                self.setNeedsDisplay(true);
            }
            // 行/按钮上用手型；每 10ms 锁一次，压住下面网页的光标
            set_list_cursor(row.is_some());
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            stop_cursor_timer();
            if self.ivars().hover_row.get().is_some() {
                self.ivars().hover_row.set(None);
                self.ivars().hover_action.set(None);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let rows = rows();
            let edit = editing();
            if edit && p.y >= 0.0 && p.y < HEADER_H && !rows.is_empty() {
                crate::bookmarks_panel::toggle_all();
                return;
            }
            let Some((row, action)) = row_hit(p, &rows, self.bounds().size.width, edit) else {
                return;
            };
            let url = rows[row].url.clone();
            crate::bookmarks_panel::row_action(&url, action);
        }

        /// 右键：在当前标签页/新标签页打开
        #[unsafe(method(rightMouseDown:))]
        unsafe fn right_mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let rows = rows();
            let offset = if editing() { HEADER_H } else { 0.0 };
            let y = p.y - offset;
            if y < 0.0 {
                return;
            }
            let row = (y / ROW_H).floor() as usize;
            let Some(b) = rows.get(row) else { return };
            with_cur(|p| *p.context_url.borrow_mut() = b.url.clone());

            let mtm = MainThreadMarker::new().unwrap();
            let menu = objc2_app_kit::NSMenu::new(mtm);
            let target: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
            let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                objc2_app_kit::NSMenuItem::alloc(mtm),
                &NSString::from_str("在新标签页打开"),
                Some(sel!(openContextNewTab:)),
                &NSString::from_str(""),
            );
            item.setTarget(Some(target));
            menu.addItem(&item);
            let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                objc2_app_kit::NSMenuItem::alloc(mtm),
                &NSString::from_str("在当前标签页打开"),
                Some(sel!(openContextHere:)),
                &NSString::from_str(""),
            );
            item.setTarget(Some(target));
            menu.addItem(&item);
            // 编辑该条收藏（标题 + 网址），与编辑模式的行内编辑按钮同一个对话框
            let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                objc2_app_kit::NSMenuItem::alloc(mtm),
                &NSString::from_str("编辑收藏…"),
                Some(sel!(editContextBookmark:)),
                &NSString::from_str(""),
            );
            item.setTarget(Some(target));
            menu.addItem(&item);
            objc2_app_kit::NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
        }

        #[unsafe(method(editContextBookmark:))]
        unsafe fn edit_context_bookmark(&self, _sender: Option<&objc2::runtime::AnyObject>) {
            let url = with_cur(|p| p.context_url.borrow().clone());
            let _ = with_shell(|sh| {
                let items = sh.bookmarks.all();
                if let Some(idx) = items.iter().position(|b| b.url == url) {
                    sh.rename_bookmark_dialog(idx);
                }
            });
        }

        #[unsafe(method(openContextNewTab:))]
        unsafe fn open_context_new_tab(&self, _sender: Option<&objc2::runtime::AnyObject>) {
            let url = with_cur(|p| p.context_url.borrow().clone());
            crate::bookmarks_panel::row_action(&url, RowAction::OpenNewTab);
        }

        #[unsafe(method(openContextHere:))]
        unsafe fn open_context_here(&self, _sender: Option<&objc2::runtime::AnyObject>) {
            let url = with_cur(|p| p.context_url.borrow().clone());
            let _ = with_shell(|sh| {
                sh.open_url(&url, false);
                if !sh.drawer_pinned.get() {
                    sh.hide_drawer(crate::drawer::Drawer::Bookmarks);
                }
            });
        }
    }

    unsafe impl NSObjectProtocol for BookmarksList {}
}

impl BookmarksList {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = BookmarksList::alloc(mtm).set_ivars(ListIvars {
            hover_row: Cell::new(None),
            hover_action: Cell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }
}

// ============ 动作 ============

fn row_action(url: &str, action: RowAction) {
    match action {
        RowAction::Open => {
            let _ = with_shell(|sh| {
                let items = sh.bookmarks.all();
                if let Some(idx) = items.iter().position(|b| b.url == url) {
                    sh.open_bookmark_by_pref(idx);
                    // 浮动抽屉挡住页面：打开后收起；固定时保持展开
                    if !sh.drawer_pinned.get() {
                        sh.hide_drawer(crate::drawer::Drawer::Bookmarks);
                    }
                }
            });
            return;
        }
        RowAction::OpenNewTab => {
            let _ = with_shell(|sh| {
                sh.open_url(url, true);
                if !sh.drawer_pinned.get() {
                    sh.hide_drawer(crate::drawer::Drawer::Bookmarks);
                }
            });
            return;
        }
        RowAction::Check => {
            with_cur(|p| { let s = &p.selected;
                let mut s = s.borrow_mut();
                if !s.remove(url) {
                    s.insert(url.to_string());
                }
            });
        }
        RowAction::Edit => {
            with_shell(|sh| {
                let items = sh.bookmarks.all();
                if let Some(idx) = items.iter().position(|b| b.url == url) {
                    sh.rename_bookmark_dialog(idx);
                }
            });
        }
        RowAction::Up => {
            let _ = with_shell(|sh| {
                sh.bookmarks.move_up(url);
                sh.refresh_bookmark_bar();
            });
        }
        RowAction::Down => {
            let _ = with_shell(|sh| {
                sh.bookmarks.move_down(url);
                sh.refresh_bookmark_bar();
            });
        }
        RowAction::Delete => {
            let _ = with_shell(|sh| {
                sh.bookmarks.remove(url);
                sh.refresh_bookmark_bar();
                sh.update_star();
            });
            with_cur(|p| p.selected.borrow_mut().remove(url));
        }
    }
    refresh();
}

fn add_current() {
    let _ = with_shell(|sh| sh.add_bookmark_current());
    refresh();
}

fn delete_selected() {
    let urls: Vec<String> = with_cur(|p| p.selected.borrow().iter().cloned().collect());
    if urls.is_empty() {
        return;
    }
    let _ = with_shell(|sh| {
        sh.bookmarks.remove_many(&urls);
        sh.refresh_bookmark_bar();
        sh.update_star();
    });
    with_cur(|p| p.selected.borrow_mut().clear());
    refresh();
}

fn toggle_all() {
    let rows = rows();
    if rows.is_empty() {
        return;
    }
    let all = rows
        .iter()
        .all(|b| with_cur(|p| p.selected.borrow().contains(&b.url)));
    with_cur(|p| { let s = &p.selected;
        let mut s = s.borrow_mut();
        if all {
            s.clear();
        } else {
            for b in &rows {
                s.insert(b.url.clone());
            }
        }
    });
    refresh();
}

fn toggle_edit() {
    with_cur(|p| p.editing.set(!p.editing.get()));
    if !editing() {
        with_cur(|p| p.selected.borrow_mut().clear());
    }
    refresh();
}

/// 每次打开收藏抽屉都回到浏览模式
fn reset_editing_impl() {
    with_cur(|p| p.editing.set(false));
    with_cur(|p| p.selected.borrow_mut().clear());
}

/// 收藏列表变化后刷新高度与内容
fn refresh_impl() {
    let n = rows().len();
    with_cur(|p| { let l = &p.list;
        if let Some(list) = l.borrow().as_ref() {
            // 按可视区排版：常驻滚动条占掉的那一条不算在列表宽度里
            let (w, h) = with_cur(|p| { let s = &p.scroll;
                s.borrow()
                    .as_ref()
                    .map(|sc| {
                        let visible = crate::drawer::visible_size(sc);
                        (visible.width, visible.height)
                    })
                    .unwrap_or((440.0, 600.0))
            });
            let header = if editing() { HEADER_H } else { 0.0 };
            let height = (n as f64 * ROW_H + header + 10.0).max(h);
            list.setFrame(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(w, height),
            ));
            list.setNeedsDisplay(true);
        }
    });
    with_cur(|p| { let r = &p.root;
        if let Some(root) = r.borrow().as_ref() {
            root.setNeedsDisplay(true);
        }
    });
}

/// 站点图标到了：列表重绘（图标按需异步取，取到前先画地球）
fn icons_changed_impl() {
    with_cur(|p| { let l = &p.list;
        if let Some(list) = l.borrow().as_ref() {
            list.setNeedsDisplay(true);
        }
    });
}

/// 只同步列表宽度（拖拽调宽时用，避免重复构造行数据）
fn relayout_width_impl() {
    let w = with_cur(|p| { let s = &p.scroll;
        s.borrow()
            .as_ref()
            .map(|sc| crate::drawer::visible_size(sc).width)
            .unwrap_or(440.0)
    });
    with_cur(|p| { let l = &p.list;
        if let Some(list) = l.borrow().as_ref() {
            let f = list.frame();
            if (f.size.width - w).abs() > 0.5 {
                list.setFrame(NSRect::new(f.origin, NSSize::new(w, f.size.height)));
                list.setNeedsDisplay(true);
            }
        }
    });
}

/// 由 Shell 创建一次：返回收藏抽屉的内容视图
#[allow(dead_code)]
pub fn build_content(mtm: MainThreadMarker) -> Retained<NSView> {
    build_content_for(mtm, active_win())
}
pub fn build_content_for(mtm: MainThreadMarker, win: u64) -> Retained<NSView> {
    set_context(win);
    // 已有实例直接返回（重复创建会覆盖 p.root 使已挂载视图变 stale）
    let existing = with_cur(|p| p.root.borrow().clone());
    if let Some(r) = existing {
        return r.into_super();
    }
    build_content_impl(mtm)
}
fn build_content_impl(mtm: MainThreadMarker) -> Retained<NSView> {
    {
        let root = BookmarksRoot::new(mtm);
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 600.0)));
        root.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, BAR_H), NSSize::new(440.0, 600.0 - BAR_H)),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&NSColor::whiteColor());
        scroll.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        root.addSubview(&scroll);

        let list = BookmarksList::new(mtm);
        list.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 600.0 - BAR_H)));
        list.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&list));

        with_cur(|p| *p.root.borrow_mut() = Some(root.clone()));
        with_cur(|p| *p.list.borrow_mut() = Some(list));
        with_cur(|p| *p.scroll.borrow_mut() = Some(scroll));
        refresh();
        root.into_super()
    }
}

/// 离屏预览收藏抽屉的两种模式（核对排版与坐标，不需要上屏）：
///   cargo test -p shell-macos -- --ignored render_bookmarks_preview --nocapture
#[cfg(test)]
mod preview {
    use super::*;

    unsafe fn write_png(image: &objc2_app_kit::NSImage, path: &str) {
        use objc2_app_kit::{NSBitmapImageRep, NSBitmapImageFileType};
        #[allow(deprecated)]
        image.unlockFocus();
        let tiff = image.TIFFRepresentation().expect("TIFF");
        let rep = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
        let props: Retained<NSDictionary<_, _>> = NSDictionary::new();
        let png = rep
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
            .expect("PNG");
        assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
        eprintln!("预览图: {path}  {}×{} px", rep.pixelsWide(), rep.pixelsHigh());
    }

    #[test]
    #[ignore]
    fn render_bookmarks_preview() {
        use objc2::AnyThread;
        use objc2_app_kit::NSImage;
        // 网站图标不联网、图标库建在临时 HOME 里：前两条有图标，example.com 没有（画地球）
        let _home = crate::favicon::preview_support::TempHome::new("bookmarks");
        objc2::rc::autoreleasepool(|_| unsafe {
            let rows = vec![
                Bookmark { title: "Rust 程序设计语言（中文版）".into(), url: "https://kaisery.github.io/trpl-zh-cn/".into() },
                Bookmark { title: "GitHub · Where software is built".into(), url: "https://github.com/".into() },
                Bookmark { title: "一个标题特别特别特别长以至于必须截断的网页".into(), url: "https://example.com/a/very/long/path/that/should/be/truncated/with/ellipsis".into() },
            ];
            crate::favicon::preview_support::load_icons(&[
                ("https://kaisery.github.io", [0xCE, 0x42, 0x2B]),
                ("https://github.com", [0x24, 0x29, 0x2E]),
            ]);
            let w = 320.0; // 用最小宽度渲染，专门核查工具条是否重叠
            let panel_h = BAR_H + rows.len() as f64 * ROW_H;
            let h = panel_h * 2.0 + 10.0;
            #[allow(deprecated)]
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, h));
            #[allow(deprecated)]
            image.lockFocusFlipped(true);

            // 上：浏览模式（不带复选框/操作按钮，hover 第二行）
            render_bar(w, 0, false, Some(BarAction::AddCurrent), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, BAR_H)));
            render_list(
                &rows,
                &HashSet::new(),
                false,
                Some(1),
                None,
                w,
                NSRect::new(NSPoint::new(0.0, BAR_H), NSSize::new(w, rows.len() as f64 * ROW_H)),
            );

            // 下：编辑模式（选中第 1、3 项，hover 第 2 行并悬停删除）
            let y0 = panel_h + 10.0;
            let mut selected = HashSet::new();
            selected.insert(rows[0].url.clone());
            selected.insert(rows[2].url.clone());
            render_bar(w, 2, true, Some(BarAction::DeleteSelected), NSRect::new(NSPoint::new(0.0, y0), NSSize::new(w, BAR_H)));
            render_list(
                &rows,
                &selected,
                true,
                Some(1),
                Some(RowAction::Delete),
                w,
                NSRect::new(NSPoint::new(0.0, y0 + BAR_H), NSSize::new(w, rows.len() as f64 * ROW_H)),
            );

            write_png(&image, "/tmp/lite-bookmarks-preview.png");
        });
    }
}

#[cfg(test)]
mod hit_tests {
    use super::*;

    fn sample() -> Vec<Bookmark> {
        vec![Bookmark {
            title: "t".into(),
            url: "https://example.com/".into(),
        }]
    }

    #[test]
    fn browse_row_hits_open() {
        let rows = sample();
        let width = 440.0;
        let mid = NSPoint::new(200.0, ROW_H / 2.0);
        assert_eq!(row_hit(mid, &rows, width, false), Some((0, RowAction::Open)));
    }

    #[test]
    fn row_places_icon_before_text() {
        // 浏览：图标贴左内边距，文字在图标右侧
        assert_eq!((icon_x(false), text_x(false)), (16.0, 42.0));
        // 编辑：前面多一个复选框，图标和文字一起右移
        assert_eq!((icon_x(true), text_x(true)), (42.0, 68.0));
        // 每行的图标在自己的行里垂直居中
        for (row, y) in [(0, 20.0), (1, 20.0 + ROW_H), (2, 20.0 + 2.0 * ROW_H)] {
            let r = icon_rect(row, false);
            assert_eq!((r.origin.x, r.origin.y, r.size.width, r.size.height), (16.0, y, 16.0, 16.0));
        }
        assert_eq!(icon_rect(3, true).origin.x, 42.0);
        // 文字宽度按右移后的位置算，编辑模式下不会伸到操作按钮下面
        for w in [320.0, 440.0] {
            let right_edge = text_x(true) + text_max_width(w, true);
            assert!(right_edge <= w - PAD - action_area_w() + 0.001, "文字伸到操作按钮下面 {w}");
        }
    }

    fn overlaps(a: NSRect, b: NSRect) -> bool {
        a.origin.x < b.origin.x + b.size.width
            && b.origin.x < a.origin.x + a.size.width
            && a.origin.y < b.origin.y + b.size.height
            && b.origin.y < a.origin.y + a.size.height
    }

    #[test]
    fn toolbar_never_overlaps_at_min_width() {
        // 浏览模式：添加 + 编辑
        for w in [320.0, 360.0, 440.0, 900.0] {
            assert!(!overlaps(add_rect(), edit_rect(w)), "浏览模式 {w} 添加/编辑重叠");
        }
        // 编辑模式：删除所选 + 完成（添加按钮已隐藏）
        for w in [320.0, 360.0, 440.0, 900.0] {
            assert!(!overlaps(bulk_rect(w), edit_rect(w)), "编辑模式 {w} 删除/完成重叠");
        }
        // 浏览模式点「添加」位置不会落到别的按钮上
        let p = NSPoint::new(add_rect().origin.x + 10.0, add_rect().origin.y + 10.0);
        assert_eq!(bar_hit(p, 320.0, false), Some(BarAction::AddCurrent));
        // 编辑模式同一位置不再响应「添加」
        assert_eq!(bar_hit(p, 320.0, true), None);
    }

    #[test]
    fn edit_mode_action_buttons_hit_their_actions() {
        let rows = sample();
        let width = 440.0;
        // 第一行的删除按钮（第 4 个操作），点击位置要加上全选行的偏移
        let r = action_rect(0, 3, width);
        let p = NSPoint::new(
            r.origin.x + r.size.width / 2.0,
            HEADER_H + r.origin.y + r.size.height / 2.0,
        );
        assert_eq!(row_hit(p, &rows, width, true), Some((0, RowAction::Delete)));
        // 第一个操作是重命名
        let r = action_rect(0, 0, width);
        let p = NSPoint::new(
            r.origin.x + r.size.width / 2.0,
            HEADER_H + r.origin.y + r.size.height / 2.0,
        );
        assert_eq!(row_hit(p, &rows, width, true), Some((0, RowAction::Edit)));
        // 复选框
        let r = check_rect(0);
        let p = NSPoint::new(
            r.origin.x + r.size.width / 2.0,
            HEADER_H + r.origin.y + r.size.height / 2.0,
        );
        assert_eq!(row_hit(p, &rows, width, true), Some((0, RowAction::Check)));
    }

    #[test]
    fn edit_mode_top_row_is_header_not_bookmark() {
        let rows = sample();
        let p = NSPoint::new(20.0, 8.0);
        assert_eq!(row_hit(p, &rows, 440.0, true), None);
        // 编辑模式下第一行从全选行下方开始
        let p = NSPoint::new(20.0, HEADER_H + ROW_H / 2.0);
        assert!(row_hit(p, &rows, 440.0, true).is_some());
    }
}

// ============ 多窗口入口：原名作用于活动窗，_for 作用于指定窗 ============
#[allow(dead_code)]
pub fn reset_editing() { set_context(active_win()); reset_editing_impl(); }
#[allow(dead_code)]
pub fn reset_editing_for(win: u64) { set_context(win); reset_editing_impl(); }
#[allow(dead_code)]
pub fn refresh() { set_context(active_win()); refresh_impl(); }
#[allow(dead_code)]
pub fn refresh_for(win: u64) { set_context(win); refresh_impl(); }
#[allow(dead_code)]
pub fn icons_changed() { set_context(active_win()); icons_changed_impl(); }
#[allow(dead_code)]
pub fn icons_changed_for(win: u64) { set_context(win); icons_changed_impl(); }
#[allow(dead_code)]
pub fn relayout_width() { set_context(active_win()); relayout_width_impl(); }
#[allow(dead_code)]
pub fn relayout_width_for(win: u64) { set_context(win); relayout_width_impl(); }
