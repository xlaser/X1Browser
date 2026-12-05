//! 收藏抽屉：两行一项（标题 / 网址）。
//! 默认是浏览模式——没有复选框和行内操作按钮，点击整行打开网页（hover 高亮）；
//! 点右上「编辑」进入编辑模式，才出现勾选、重命名、上移/下移、删除与批量删除。
//! 「收藏栏」开关控制横向书签栏的显示（隐藏不删数据）。

use crate::shell::with_shell;
use lite_core::bookmarks::Bookmark;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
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
const PAD: f64 = 16.0;
const CHECK: f64 = 16.0;
const ACTION: f64 = 22.0;
const ACTION_GAP: f64 = 6.0;
const BTN_H: f64 = 28.0;
const BTN_W: f64 = 64.0;
const BTN_GAP: f64 = 6.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum RowAction {
    /// 浏览模式：点击整行打开
    Open,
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
    /// 显示/隐藏横向收藏栏
    ToggleBar,
}

thread_local! {
    static SELECTED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static LIST: RefCell<Option<Retained<BookmarksList>>> = const { RefCell::new(None) };
    static ROOT: RefCell<Option<Retained<BookmarksRoot>>> = const { RefCell::new(None) };
    static SCROLL: RefCell<Option<Retained<NSScrollView>>> = const { RefCell::new(None) };
    static HOVER_BAR: Cell<Option<BarAction>> = const { Cell::new(None) };
    /// 编辑模式（默认关闭：单纯浏览/点击打开）
    static EDITING: Cell<bool> = const { Cell::new(false) };
}

fn editing() -> bool {
    EDITING.with(|e| e.get())
}

fn rows() -> Vec<Bookmark> {
    with_shell(|sh| sh.bookmarks.all()).unwrap_or_default()
}

fn text_x(editing: bool) -> f64 {
    if editing {
        PAD + CHECK + 10.0
    } else {
        PAD
    }
}

fn action_area_w() -> f64 {
    4.0 * ACTION + 3.0 * ACTION_GAP
}

fn text_max_width(width: f64, editing: bool) -> f64 {
    let right = if editing {
        action_area_w()
    } else {
        0.0
    };
    (width - text_x(editing) - right - PAD).max(40.0)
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

/// 浏览模式：「收藏栏」显示开关
fn bar_toggle_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - BTN_W - BTN_GAP - 88.0, 8.0),
        NSSize::new(88.0, BTN_H),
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
    if p.y < 0.0 {
        return None;
    }
    let row = (p.y / ROW_H).floor() as usize;
    if row >= rows.len() {
        return None;
    }
    if !editing {
        // 浏览模式：整行都是「打开」
        return Some((row, RowAction::Open));
    }
    if inside(p, check_rect(row)) {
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
        if inside(p, action_rect(row, i, width)) {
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
    if inside(p, add_rect()) {
        return Some(BarAction::AddCurrent);
    }
    if inside(p, edit_rect(width)) {
        return Some(BarAction::ToggleEdit);
    }
    if editing {
        if inside(p, bulk_rect(width)) {
            return Some(BarAction::DeleteSelected);
        }
    } else if inside(p, bar_toggle_rect(width)) {
        return Some(BarAction::ToggleBar);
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
    bar_visible: bool,
    hover: Option<BarAction>,
    bounds: NSRect,
) {
    let oy = bounds.origin.y;
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);

    // 「+ 添加当前页」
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
        // 浏览模式：收藏栏开关 + 编辑
        let toggle = offset_y(bar_toggle_rect(width), oy);
        if hover == Some(BarAction::ToggleBar) {
            rgb(0.909, 0.941, 0.996).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(toggle, 6.0, 6.0).fill();
        }
        let cb = NSRect::new(
            NSPoint::new(toggle.origin.x + 9.0, toggle.origin.y + (BTN_H - 14.0) / 2.0),
            NSSize::new(14.0, 14.0),
        );
        draw_checkbox(cb, bar_visible);
        draw_text(
            "收藏栏",
            cb.origin.x + 14.0 + 6.0,
            toggle.origin.y + 7.0,
            12.0,
            false,
            &gray(0.30),
        );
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
    for (i, b) in rows.iter().enumerate() {
        let y = bounds.origin.y + i as f64 * ROW_H;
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
            draw_checkbox(offset_y(check_rect(i), bounds.origin.y), selected.contains(&b.url));
        }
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
                let r = offset_y(action_rect(i, j, width), bounds.origin.y);
                let active = hover_row == Some(i) && hover_action == Some(*action);
                if active {
                    rgb(0.909, 0.941, 0.996).setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 4.0, 4.0).fill();
                }
                let (name, color) = match action {
                    RowAction::Edit => ("pencil", rgb(0.28, 0.28, 0.32)),
                    RowAction::Up => ("arrow.up", rgb(0.28, 0.28, 0.32)),
                    RowAction::Down => ("arrow.down", rgb(0.28, 0.28, 0.32)),
                    RowAction::Delete => ("trash", rgb(0.75, 0.20, 0.20)),
                    RowAction::Open | RowAction::Check => continue,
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
            let selected_count = SELECTED.with(|s| s.borrow().len());
            let hover = HOVER_BAR.with(|h| h.get());
            let bar_visible = with_shell(|sh| sh.prefs.borrow().bookmark_bar_visible).unwrap_or(true);
            render_bar(
                width,
                selected_count,
                editing(),
                bar_visible,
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
            if hit != HOVER_BAR.with(|h| h.get()) {
                HOVER_BAR.with(|h| h.set(hit));
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            if HOVER_BAR.with(|h| h.get()).is_some() {
                HOVER_BAR.with(|h| h.set(None));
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
                Some(BarAction::ToggleBar) => crate::bookmarks_panel::toggle_bar(),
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
            let selected = SELECTED.with(|s| s.borrow().clone());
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
            // 浏览模式下整行可点：手型光标提示
            if !edit && row.is_some() {
                NSCursor::pointingHandCursor().set();
            } else {
                NSCursor::arrowCursor().set();
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &objc2_app_kit::NSEvent) {
            NSCursor::arrowCursor().set();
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
            let Some((row, action)) = row_hit(p, &rows, self.bounds().size.width, editing()) else {
                return;
            };
            let url = rows[row].url.clone();
            crate::bookmarks_panel::row_action(&url, action);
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
                    sh.open_bookmark(idx, false);
                    // 浮动抽屉挡住页面：打开后收起；固定时保持展开
                    if !sh.drawer_pinned.get() {
                        sh.hide_drawer(crate::drawer::Drawer::Bookmarks);
                    }
                }
            });
            return;
        }
        RowAction::Check => {
            SELECTED.with(|s| {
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
            SELECTED.with(|s| s.borrow_mut().remove(url));
        }
    }
    refresh();
}

fn add_current() {
    let _ = with_shell(|sh| sh.add_bookmark_current());
    refresh();
}

fn delete_selected() {
    let urls: Vec<String> = SELECTED.with(|s| s.borrow().iter().cloned().collect());
    if urls.is_empty() {
        return;
    }
    let _ = with_shell(|sh| {
        sh.bookmarks.remove_many(&urls);
        sh.refresh_bookmark_bar();
        sh.update_star();
    });
    SELECTED.with(|s| s.borrow_mut().clear());
    refresh();
}

fn toggle_edit() {
    EDITING.with(|e| e.set(!e.get()));
    if !editing() {
        SELECTED.with(|s| s.borrow_mut().clear());
    }
    refresh();
}

fn toggle_bar() {
    let _ = with_shell(|sh| {
        let visible = sh.prefs.borrow().bookmark_bar_visible;
        sh.set_bookmark_bar_visible(!visible);
    });
    refresh();
}

/// 每次打开收藏抽屉都回到浏览模式
pub fn reset_editing() {
    EDITING.with(|e| e.set(false));
    SELECTED.with(|s| s.borrow_mut().clear());
}

/// 收藏列表变化后刷新高度与内容
pub fn refresh() {
    let n = rows().len();
    LIST.with(|l| {
        if let Some(list) = l.borrow().as_ref() {
            let (w, h) = SCROLL.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|sc| (sc.bounds().size.width, sc.bounds().size.height))
                    .unwrap_or((440.0, 600.0))
            });
            let height = (n as f64 * ROW_H + 10.0).max(h);
            list.setFrame(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(w, height),
            ));
            list.setNeedsDisplay(true);
        }
    });
    ROOT.with(|r| {
        if let Some(root) = r.borrow().as_ref() {
            root.setNeedsDisplay(true);
        }
    });
}

/// 由 Shell 创建一次：返回收藏抽屉的内容视图
pub fn build_content(mtm: MainThreadMarker) -> Retained<NSView> {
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

        ROOT.with(|r| *r.borrow_mut() = Some(root.clone()));
        LIST.with(|l| *l.borrow_mut() = Some(list));
        SCROLL.with(|sc| *sc.borrow_mut() = Some(scroll));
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
        objc2::rc::autoreleasepool(|_| unsafe {
            let rows = vec![
                Bookmark { title: "Rust 程序设计语言（中文版）".into(), url: "https://kaisery.github.io/trpl-zh-cn/".into() },
                Bookmark { title: "GitHub · Where software is built".into(), url: "https://github.com/".into() },
                Bookmark { title: "一个标题特别特别特别长以至于必须截断的网页".into(), url: "https://example.com/a/very/long/path/that/should/be/truncated/with/ellipsis".into() },
            ];
            let w = 440.0;
            let h = BAR_H + rows.len() as f64 * ROW_H;

            let panel_h = BAR_H + rows.len() as f64 * ROW_H;
            let h = panel_h * 2.0 + 10.0;
            #[allow(deprecated)]
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, h));
            #[allow(deprecated)]
            image.lockFocusFlipped(true);

            // 上：浏览模式（不带复选框/操作按钮，hover 第二行）
            render_bar(w, 0, false, true, Some(BarAction::ToggleBar), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, BAR_H)));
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
            render_bar(w, 2, true, true, Some(BarAction::DeleteSelected), NSRect::new(NSPoint::new(0.0, y0), NSSize::new(w, BAR_H)));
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
