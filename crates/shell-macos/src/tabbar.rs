//! 自绘标签栏：标签（网站图标 + 标题 + 关闭 ×）+ 尾随 "+"。
//! 标签栏同时充当标题栏（窗口标题栏透明、内容顶到窗口上沿）：左侧给红黄绿按钮
//! 留出 LEFT_INSET，空白处可拖动窗口、双击缩放。
//! 宽度策略（首版）：固定最大 200px，装不下均分收缩，下限 80px；
//! 弹性区间/拖拽重排为后续迭代。
//! hover：× 与 "+" 悬停变系统蓝，非激活标签悬停底色提亮。hover 目标每次绘制
//! 都按鼠标实时位置重算（不只信缓存），标签增减/窗口缩放后不会错位。
//! 标签外形是"页签"：顶部两角圆、底部直角。激活标签更高、向两侧微微展开，颜色
//! 与工具栏相同，和工具栏连成一体；非激活标签矮一截、左右内缩。

use crate::shell::{shell_for_window, Shell};
use std::rc::Rc;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{
    sel,
    define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSBezierPath, NSCursor, NSColor, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImage, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSCopying, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};

pub const TABBAR_H: f64 = 36.0;
/// 左侧留给窗口红黄绿按钮的宽度（三个按钮约占 x 7–61）
const LEFT_INSET: f64 = 78.0;
const PLUS_W: f64 = 36.0;
/// 溢出收纳按钮（Chrome 式 chevron）宽度
const CHEVRON_W: f64 = 28.0;
const CLOSE_W: f64 = 22.0;
const ICON_SIZE: f64 = 16.0;
const ICON_GAP: f64 = 6.0;
const TEXT_INSET: f64 = 10.0;
const TAB_MAX: f64 = 200.0;
const TAB_MIN: f64 = 120.0;

/// 标签栏底色 #E3E6EB
const BAR_BG: (f64, f64, f64) = (0.89, 0.90, 0.92);
/// 非激活标签 #D6D9E0；悬停提亮到 #E8EBF0
const TAB_IDLE: (f64, f64, f64) = (0.84, 0.85, 0.88);
const TAB_HOVER: (f64, f64, f64) = (0.91, 0.92, 0.94);
/// 激活标签的标题：深蓝 #0B57D0
const TITLE_ACTIVE: (f64, f64, f64) = (0.043, 0.341, 0.816);
const TITLE_IDLE: (f64, f64, f64) = (0.4, 0.4, 0.4);
/// 工具栏 / 收藏栏的背景，也是激活标签的颜色——两者必须同色，标签才和工具栏连成一体
pub const CHROME_BG: (f64, f64, f64) = (1.0, 1.0, 1.0);

/// 鼠标所在的点击目标（同时也是绘制 hover 的依据）
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    None,
    /// 标签栏最左侧的窗口拖动手柄
    Grip,
    /// 尾随 "+"
    Plus,
    /// 溢出收纳 chevron（隐藏标签下拉菜单）
    Chevron,
    /// 第 i 个标签的关闭 ×
    Close(i32),
    /// 第 i 个标签的标签体
    Tab(i32),
}

pub struct Ivars {
    target: Cell<Target>,
    /// 左键按在标签上：(标签下标, 按下点)
    press: Cell<Option<(i32, f64, f64)>>,
    /// 是否已越过拖拽阈值
    dragging: Cell<bool>,
    /// 拖动中标签的当前鼠标位置
    drag_pos: Cell<Option<NSPoint>>,
    /// 按下点相对标签左边缘的偏移
    grab_dx: Cell<f64>,
    /// 撕离待定：拖出标签栏下方阈值，松手在栏外即成独立窗口
    tear: Cell<bool>,
    /// 撕离跟随幽灵（独立小窗，跨窗口可见）
    ghost: RefCell<Option<Retained<objc2_app_kit::NSPanel>>>,
    /// 合并待定：(目标窗 id, 插入下标)；松手落在别的窗口标签栏上
    merge_target: Cell<Option<(u64, usize)>>,
    /// 插入指示线下标（由拖拽源跨窗写入，本窗 render 读取）
    merge_hover: Cell<Option<usize>>,
    /// 右键命中的标签下标（子菜单动作取它，子菜单项 tag 是窗口 id）
    context_idx: Cell<i32>,
    /// 可见窗起始下标（溢出时滚动偏移；render 自动归一化含 current）
    scroll: Cell<usize>,
}

const GRIP_W: f64 = 18.0;
/// 标签从拖动手柄右侧开始（LEFT_INSET 右侧留出红黄绿按钮与手柄）
pub const TAB_START: f64 = LEFT_INSET + GRIP_W;
const DRAG_THRESHOLD: f64 = 4.0;
/// 拖出标签栏下缘这么多像素进入撕离待定
const TEAR_THRESHOLD: f64 = 24.0;
/// 撕离/合并待定态跟随的页面预览卡尺寸
const PREVIEW_W: f64 = 240.0;
const PREVIEW_H: f64 = 150.0;
const GHOST_GAP: f64 = 6.0;

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    pub struct TabBar;

    impl TabBar {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        /// 关键：不要因为标题栏背景可拖动而让窗口抢走标签拖拽事件。
        /// 空白处拖动窗口由 handle_click 里显式 performWindowDragWithEvent 处理。
        #[unsafe(method(mouseDownCanMoveWindow))]
        unsafe fn mouse_down_can_move_window(&self) -> Bool {
            Bool::NO
        }

        /// 不活跃窗口的首次点击也要进 handle_click：默认 NO 时首击只被
        /// AppKit 用于激活窗口，mouseDown 不送达视图 → 按下即拖拖不动，
        /// 必须松开再点一次。YES 后首击即设 press，可直接拖拽/撕离。
        #[unsafe(method(acceptsFirstMouse:))]
        unsafe fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> Bool {
            Bool::YES
        }

        /// 整个标签栏一个 tracking area（含 MouseMoved，用于 hover）
        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &AnyObject = &*(self as *const Self as *const AnyObject);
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
        unsafe fn mouse_moved(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            self.set_hover(self.target_at(p));
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &NSEvent) {
            self.set_hover(Target::None);
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _rect: NSRect) {
            let Some((titles, icons, current)) = self.own_shell().map(|sh| {
                let tabs = sh.tabs.borrow();
                let titles: Vec<String> = tabs.iter().map(|t| t.title.borrow().clone()).collect();
                let icons: Vec<Option<Retained<NSImage>>> = tabs
                    .iter()
                    .map(|t| t.favicon.borrow().clone())
                    .collect();
                (titles, icons, sh.current.get())
            }) else { return };
            let hover = self.current_target();
            let drag = if self.ivars().dragging.get() && !self.ivars().tear.get() {
                self.ivars().press.get().and_then(|(i, _, _)| {
                    self.ivars()
                        .drag_pos
                        .get()
                        .map(|p| (i as usize, p.x, self.ivars().grab_dx.get()))
                })
            } else {
                None
            };
            self.sync_scroll();
            let sc = self.ivars().scroll.get();
            render(
                &titles,
                &icons,
                current,
                hover,
                drag,
                self.ivars().merge_hover.get(),
                sc,
                self.bounds(),
            );
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &NSEvent) {
            self.handle_click(event);
        }

        /// macOS 只把左键交给 mouseDown:（右键 → rightMouseDown:，中键 → otherMouseDown:），
        /// 所以"中键关闭标签"必须在这里接——写在 mouseDown: 里永远执行不到
        #[unsafe(method(otherMouseDown:))]
        unsafe fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                self.handle_click(event);
            } else {
                let _: () = msg_send![super(self), otherMouseDown: event];
            }
        }

        /// 左键拖拽：在标签上拖动时重排标签
        #[unsafe(method(mouseDragged:))]
        unsafe fn mouse_dragged(&self, event: &NSEvent) {
            let Some((from, sx, sy)) = self.ivars().press.get() else { return };
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            if !self.ivars().dragging.get() {
                if (p.x - sx).abs() < DRAG_THRESHOLD && (p.y - sy).abs() < DRAG_THRESHOLD {
                    return;
                }
                self.ivars().dragging.set(true);
                NSCursor::closedHandCursor().set();
            }
            self.ivars().drag_pos.set(Some(p));
            self.setNeedsDisplay(true);
            let n = self.own_shell().map(|sh| sh.tabs.borrow().len()).unwrap_or(0);
            if n == 0 {
                return;
            }
            // 跨窗口合并检测：屏幕点落在别的窗口标签栏上 → 合并待定
            let own_id = self.own_shell().map(|sh| sh.id).unwrap_or(0);
            // 事件坐标→屏幕坐标（真机等价于鼠标位置；自检合成事件可驱动）
            let m = self
                .window()
                .map(|w| w.convertPointToScreen(event.locationInWindow()))
                .unwrap_or_else(|| NSEvent::mouseLocation());
            let mut hit_target: Option<(u64, usize)> = None;
            for other in crate::shell::all_shells() {
                if other.id == own_id {
                    continue;
                }
                let Some(root) = other.window.contentView() else { continue };
                let wp = other.window.convertPointFromScreen(m);
                let rp = root.convertPoint_fromView(wp, None);
                let f = other.tabbar.frame();
                if rp.x >= f.origin.x
                    && rp.x < f.origin.x + f.size.width
                    && rp.y >= f.origin.y
                    && rp.y < f.origin.y + f.size.height
                {
                    let n_other = other.tabs.borrow().len();
                    hit_target = Some((other.id, drop_index(rp.x, n_other, f.size.width, other.tabbar.scroll_get())));
                    break;
                }
            }
            // 插入指示线状态单一来源：拖拽源每帧先清所有窗再设当前目标
            for other in crate::shell::all_shells() {
                other.tabbar.set_merge_hover(None);
            }
            if let Some((tid, idx)) = hit_target {
                if !self.ivars().tear.get() {
                    self.request_preview();
                }
                self.ivars().merge_target.set(Some((tid, idx)));
                self.ivars().tear.set(true);
                if let Some(t) = crate::shell::all_shells().into_iter().find(|s| s.id == tid) {
                    t.tabbar.set_merge_hover(Some(idx));
                }
                self.update_ghost(m);
                return;
            }
            self.ivars().merge_target.set(None);
            // 拖出标签栏下缘/上缘 → 撕离待定：幽灵小窗跟随，不再条内重排
            if p.y > TABBAR_H + TEAR_THRESHOLD || p.y < -TEAR_THRESHOLD {
                if !self.ivars().tear.get() {
                    self.request_preview();
                }
                self.ivars().tear.set(true);
                self.update_ghost(m);
                return;
            }
            if self.ivars().tear.get() {
                self.ivars().tear.set(false);
                self.hide_ghost();
            }
            let to = drop_index(p.x, n, self.bounds().size.width, self.ivars().scroll.get());
            if to as i32 != from {
                self.own_shell().map(|sh| sh.move_tab(from as usize, to));
                self.ivars().press.set(Some((to as i32, sx, sy)));
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseUp:))]
        unsafe fn mouse_up(&self, event: &NSEvent) {
            let tear = self.ivars().tear.get();
            let merge = self.ivars().merge_target.get();
            let idx = self.ivars().press.get().map(|(i, _, _)| i);
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            self.ivars().press.set(None);
            self.ivars().dragging.set(false);
            self.ivars().drag_pos.set(None);
            self.ivars().tear.set(false);
            self.ivars().merge_target.set(None);
            for other in crate::shell::all_shells() {
                other.tabbar.set_merge_hover(None);
            }
            self.hide_ghost();
            NSCursor::arrowCursor().set();
            self.setNeedsDisplay(true);
            // 松手在别的窗口标签栏上 → 合并进去
            if let Some((tid, at)) = merge {
                if let Some(i) = idx {
                    self.own_shell().map(|sh| sh.merge_tab_into(i as usize, tid, at));
                }
                return;
            }
            // 栏外松手才撕离（栏下或栏上）；回到栏内松手 = 取消（保留重排结果）
            if tear && (p.y > TABBAR_H || p.y < 0.0) {
                if let Some(i) = idx {
                    let grab = self.ivars().grab_dx.get();
                    let at = self
                        .window()
                        .map(|w| w.convertPointToScreen(event.locationInWindow()));
                    if let Some(at) = at {
                        self.own_shell().map(|sh| sh.tear_off_tab(i as usize, grab, at));
                    }
                }
            }
        }

        /// 右键标签：移到新窗口 / 关闭
        #[unsafe(method(rightMouseDown:))]
        unsafe fn right_mouse_down(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let n = self.own_shell().map(|sh| sh.tabs.borrow().len()).unwrap_or(0);
            let Target::Tab(i) = target_for(p.x, n, self.bounds().size.width, self.ivars().scroll.get()) else {
                let _: () = msg_send![super(self), rightMouseDown: event];
                return;
            };
            self.ivars().context_idx.set(i);
            let mtm = MainThreadMarker::new().unwrap();
            let menu = objc2_app_kit::NSMenu::new(mtm);
            let target: &objc2::runtime::AnyObject =
                &*(self as *const Self as *const objc2::runtime::AnyObject);
            let mk = |title: &str, action: objc2::runtime::Sel| {
                let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                    objc2_app_kit::NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(""),
                );
                item.setTag(i as isize);
                item.setTarget(Some(target));
                menu.addItem(&item);
            };
            mk("移到新窗口", sel!(menuTearOff:));
            mk("关闭标签", sel!(menuCloseTab:));
            // 合并到窗口（兜底入口，覆盖单标签窗整窗并入）
            let own_id = self.own_shell().map(|sh| sh.id).unwrap_or(0);
            let sub = objc2_app_kit::NSMenu::new(mtm);
            for other in crate::shell::all_shells() {
                if other.id == own_id {
                    continue;
                }
                let title = other.window.title().to_string();
                let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                    objc2_app_kit::NSMenuItem::alloc(mtm),
                    &NSString::from_str(if title.is_empty() { "窗口" } else { &title }),
                    Some(sel!(menuMergeInto:)),
                    &NSString::from_str(""),
                );
                item.setTag(other.id as isize);
                item.setTarget(Some(target));
                sub.addItem(&item);
            }
            if sub.numberOfItems() > 0 {
                let mi = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
                    objc2_app_kit::NSMenuItem::alloc(mtm),
                    &NSString::from_str("合并到窗口"),
                    None,
                    &NSString::from_str(""),
                );
                mi.setSubmenu(Some(&sub));
                menu.addItem(&mi);
            }
            objc2_app_kit::NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
        }

        #[unsafe(method(menuTearOff:))]
        unsafe fn menu_tear_off(&self, sender: Option<&objc2_app_kit::NSMenuItem>) {
            if let Some(item) = sender {
                let i = item.tag();
                if i >= 0 {
                    let grab = self
                        .own_shell()
                        .map(|sh| {
                            let n = sh.tabs.borrow().len();
                            tab_width(n, self.bounds().size.width) / 2.0
                        })
                        .unwrap_or(100.0);
                    let at = NSEvent::mouseLocation();
                    self.own_shell().map(|sh| sh.tear_off_tab(i as usize, grab, at));
                }
            }
        }

        #[unsafe(method(menuMergeInto:))]
        unsafe fn menu_merge_into(&self, sender: Option<&objc2_app_kit::NSMenuItem>) {
            if let Some(item) = sender {
                let tid = item.tag() as u64;
                let idx = self.ivars().context_idx.get();
                let at = crate::shell::all_shells()
                    .into_iter()
                    .find(|s| s.id == tid)
                    .map(|s| s.tabs.borrow().len())
                    .unwrap_or(0);
                self.own_shell().map(|sh| sh.merge_tab_into(idx as usize, tid, at));
            }
        }

        /// 溢出菜单选中：切换到该标签（render 会自动把它滚进可见范围）
        #[unsafe(method(overflowSelect:))]
        unsafe fn overflow_select(&self, sender: Option<&objc2_app_kit::NSMenuItem>) {
            if let Some(item) = sender {
                let i = item.tag();
                if i >= 0 {
                    // 从溢出菜单选中：移到标签栏最左，其余右移一位（左锚定下保证可见）
                    self.own_shell().map(|sh| {
                        sh.move_tab(i as usize, 0);
                        sh.switch_tab(0);
                    });
                }
            }
        }

        #[unsafe(method(menuCloseTab:))]
        unsafe fn menu_close_tab(&self, sender: Option<&objc2_app_kit::NSMenuItem>) {
            if let Some(item) = sender {
                let i = item.tag();
                if i >= 0 {
                    self.own_shell().map(|sh| sh.close_tab(i as usize));
                }
            }
        }
    }
}

impl TabBar {
    /// 本标签栏所属窗口的壳：点老窗口的标签必须作用于老窗口，
    /// 不能取活动窗（撕离后活动窗是新窗，点击瞬间 becomeKey 通知可能还没到）
    fn own_shell(&self) -> Option<Rc<Shell>> {
        self.window().and_then(|w| shell_for_window(&w))
    }

    /// 撕离跟随幽灵：独立 borderless 小窗（跨窗口/跨桌面可见），画单个标签
    fn update_ghost(&self, m: NSPoint) {
        let Some((idx, _, _)) = self.ivars().press.get() else { return };
        let Some((title, icon, w)) = self.own_shell().map(|sh| {
            let tabs = sh.tabs.borrow();
            let t = tabs.get(idx as usize).cloned()?;
            let title = t.title.borrow().to_string();
            let icon = t.favicon.borrow().as_ref().cloned();
            let w = tab_width(tabs.len(), self.bounds().size.width);
            Some((title, icon, w))
        })
        .flatten()
        else {
            return;
        };
        let mtm = MainThreadMarker::new().unwrap();
        let panel_h = TABBAR_H + GHOST_GAP + PREVIEW_H + GHOST_GAP;
        let mut slot = self.ivars().ghost.borrow_mut();
        if slot.is_none() {
            let panel: Retained<objc2_app_kit::NSPanel> = unsafe {
                msg_send![
                    objc2_app_kit::NSPanel::alloc(mtm),
                    initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PREVIEW_W, panel_h)),
                    styleMask: objc2_app_kit::NSWindowStyleMask::Borderless
                        | objc2_app_kit::NSWindowStyleMask::NonactivatingPanel,
                    backing: objc2_app_kit::NSBackingStoreType::Buffered,
                    defer: false,
                ]
            };
            panel.setLevel(objc2_app_kit::NSFloatingWindowLevel);
            panel.setIgnoresMouseEvents(true);
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
            panel.setHasShadow(true);
            let view = GhostTabView::new(mtm);
            view.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PREVIEW_W, panel_h)));
            panel.setContentView(Some(&view));
            *slot = Some(panel);
        }
        if let Some(panel) = slot.as_ref() {
            if let Some(view) = panel.contentView() {
                let view: &GhostTabView = unsafe { &*(Retained::as_ptr(&view) as *const GhostTabView) };
                *view.ivars().title.borrow_mut() = title;
                *view.ivars().icon.borrow_mut() = icon;
                view.ivars().tab_w.set(w);
                view.setNeedsDisplay(true);
            }
            // tab 头抓取点对准鼠标：预览卡垂在 tab 头下方
            panel.setFrameOrigin(NSPoint::new(
                m.x - self.ivars().grab_dx.get() - (PREVIEW_W - w) / 2.0,
                m.y - (panel_h - TABBAR_H / 2.0),
            ));
            // 源窗不上屏（自检）时幽灵也不上屏
            if self.window().map(|w| w.isVisible()).unwrap_or(false) {
                panel.orderFrontRegardless();
            }
        }
    }

    /// 进入撕离/合并待定态时抓一张页面快照作预览卡（异步；未返回前画占位）
    fn request_preview(&self) {
        let Some((idx, _, _)) = self.ivars().press.get() else { return };
        let Some(wv) = self
            .own_shell()
            .and_then(|sh| sh.tabs.borrow().get(idx as usize).cloned())
            .and_then(|t| t.webview())
        else {
            return;
        };
        let mtm = MainThreadMarker::new().unwrap();
        let cfg = unsafe { objc2_web_kit::WKSnapshotConfiguration::new(mtm) };
        unsafe {
            cfg.setSnapshotWidth(Some(&objc2_foundation::NSNumber::numberWithDouble(PREVIEW_W)));
        }
        let tb: Retained<TabBar> = unsafe { objc2::rc::Retained::retain(self as *const Self as *mut Self) }.unwrap();
        let block = block2::RcBlock::new(move |img: *mut objc2_app_kit::NSImage, _err: *mut objc2_foundation::NSError| {
            let image = unsafe { img.as_ref() }.map(|i| unsafe { objc2::rc::Retained::retain(i as *const _ as *mut _) }.unwrap());
            let slot = tb.ivars().ghost.borrow();
            if let Some(panel) = slot.as_ref() {
                if let Some(view) = panel.contentView() {
                    let view: &GhostTabView = unsafe { &*(Retained::as_ptr(&view) as *const GhostTabView) };
                    *view.ivars().preview.borrow_mut() = image;
                    view.setNeedsDisplay(true);
                }
            }
        });
        unsafe {
            wv.takeSnapshotWithConfiguration_completionHandler(Some(&cfg), &block);
        }
    }

    /// 插入指示线状态（拖拽源跨窗写入）
    pub fn set_merge_hover(&self, v: Option<usize>) {
        if self.ivars().merge_hover.get() != v {
            self.ivars().merge_hover.set(v);
            self.setNeedsDisplay(true);
        }
    }

    /// 归一化滚动偏移（含 current）；render 与自检共用
    pub fn sync_scroll(&self) {
        let (n, current) = self.own_shell().map(|sh| (sh.tabs.borrow().len(), sh.current.get())).unwrap_or((0,0));
        let lay = tab_layout(n, self.bounds().size.width);
        let sc = normalize_scroll(n, lay.visible, current, self.ivars().scroll.get());
        self.ivars().scroll.set(sc);
    }

    /// 可见窗起始下标（跨窗合并命中判定用）
    pub fn scroll_get(&self) -> usize {
        self.ivars().scroll.get()
    }

    /// 自检用：(宽度, 可见数, 是否溢出, 滚动偏移)
    #[allow(dead_code)]
    pub fn debug_tab_layout(&self) -> (f64, usize, bool, usize) {
        let n = self.own_shell().map(|sh| sh.tabs.borrow().len()).unwrap_or(0);
        let lay = tab_layout(n, self.bounds().size.width);
        (lay.w, lay.visible, lay.overflow, self.ivars().scroll.get())
    }

    /// 自检用：溢出菜单（不弹出，避免模态阻塞）
    #[allow(dead_code)]
    pub fn debug_overflow_menu(&self) -> Retained<objc2_app_kit::NSMenu> {
        let (titles, icons) = self.own_shell().map(|sh| {
            let tabs = sh.tabs.borrow();
            (
                tabs.iter().map(|t| t.title.borrow().clone()).collect::<Vec<String>>(),
                tabs.iter().map(|t| t.favicon.borrow().clone()).collect::<Vec<Option<Retained<NSImage>>>>(),
            )
        }).unwrap_or_default();
        let lay = tab_layout(titles.len(), self.bounds().size.width);
        let cur = self.own_shell().map(|sh| sh.current.get()).unwrap_or(0);
        build_overflow_menu(MainThreadMarker::new().unwrap(), &titles, &icons, self.ivars().scroll.get(), lay.visible, cur)
    }

    /// 自检用：插入指示线下标（bin 内 render 直接读 ivars）
    #[allow(dead_code)]
    pub fn merge_hover(&self) -> Option<usize> {
        self.ivars().merge_hover.get()
    }

    /// 自检用：幽灵面板高度（预览卡结构断言）
    #[allow(dead_code)]
    pub fn debug_ghost_height(&self) -> Option<f64> {
        self.ivars()
            .ghost
            .borrow()
            .as_ref()
            .map(|p| p.frame().size.height)
    }

    fn hide_ghost(&self) {
        if let Some(panel) = self.ivars().ghost.borrow_mut().take() {
            panel.orderOut(None);
        }
    }

    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = TabBar::alloc(mtm).set_ivars(Ivars {
            target: Cell::new(Target::None),
            press: Cell::new(None),
            dragging: Cell::new(false),
            drag_pos: Cell::new(None),
            grab_dx: Cell::new(0.0),
            tear: Cell::new(false),
            ghost: RefCell::new(None),
            merge_target: Cell::new(None),
            merge_hover: Cell::new(None),
            context_idx: Cell::new(0),
            scroll: Cell::new(0),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// 左键：命中处动作（新建 / 关闭 / 切换），空白处拖动窗口、双击缩放；
    /// 中键：点在标签上即关闭。mouseDown: 与 otherMouseDown: 都走这里
    unsafe fn handle_click(&self, event: &NSEvent) {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        let middle = event.buttonNumber() == 2;
        self.ivars().press.set(None);
        self.ivars().dragging.set(false);
        match self.target_at(p) {
            Target::Plus => {
                let _ = self.own_shell().map(|sh| {
                    let home = sh.prefs.borrow().homepage.clone();
                    sh.new_tab_focused(&home);
                });
            }
            Target::Chevron => {
                let (titles, icons) = self.own_shell().map(|sh| {
                    let tabs = sh.tabs.borrow();
                    (
                        tabs.iter().map(|t| t.title.borrow().clone()).collect::<Vec<String>>(),
                        tabs.iter().map(|t| t.favicon.borrow().clone()).collect::<Vec<Option<Retained<NSImage>>>>(),
                    )
                }).unwrap_or_default();
                let lay = tab_layout(titles.len(), self.bounds().size.width);
                let sc = self.ivars().scroll.get();
                let cur = self.own_shell().map(|sh| sh.current.get()).unwrap_or(0);
                let menu = build_overflow_menu(MainThreadMarker::new().unwrap(), &titles, &icons, sc, lay.visible, cur);
                objc2_app_kit::NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
            }
            Target::Close(i) => {
                let _ = self.own_shell().map(|sh| sh.close_tab(i as usize));
            }
            // 中键点标签体也关闭
            Target::Tab(i) => {
                if middle {
                    let _ = self.own_shell().map(|sh| sh.close_tab(i as usize));
                } else {
                    let n = self.own_shell().map(|sh| sh.tabs.borrow().len()).unwrap_or(0);
                    if n == 1 {
                        // 只有一个标签：拖标签 = 拖窗体（Chrome 语义），不撕离、不关窗。
                        // 真机走系统原生拖拽循环（平滑、带贴靠/调度集成）；手动
                        // setFrameOrigin 的坐标会随窗口移动形成反馈振荡→剧烈抖动。
                        // 离屏（自检）系统拖拽循环无法驱动，保留手动路径。
                        if let Some(win) = self.window() {
                            // 原生系统拖拽循环（movable=false 下仍可用，探针验证）；
                            // 离屏自检无法驱动系统循环，不驱动窗体拖动
                            if win.isVisible() {
                                win.performWindowDragWithEvent(event);
                            }
                        }
                    } else {
                        let lay = tab_layout(n, self.bounds().size.width);
                        let sc = self.ivars().scroll.get();
                        self.ivars().grab_dx.set(p.x - (TAB_START + (i as usize - sc) as f64 * lay.w));
                        self.ivars().press.set(Some((i, p.x, p.y)));
                        let _ = self.own_shell().map(|sh| sh.switch_tab(i as usize));
                    }
                }
            }
            Target::Grip | Target::None => {
                // 空白处（含左侧按钮位）：拖动移动窗口，双击缩放——标签栏
                // 顶着透明标题栏，窗口得靠这里来拖
                if let Some(win) = self.window() {
                    if event.clickCount() == 2 {
                        win.zoom(None);
                    } else if win.isVisible() {
                        win.performWindowDragWithEvent(event);
                    }
                }
            }
        };
        // 新建/关闭后布局已变：按鼠标实时位置刷新 hover
        self.set_hover(self.current_target());
    }

    /// 点 p（视图坐标）对应的点击目标
    unsafe fn target_at(&self, p: NSPoint) -> Target {
        let n = self.own_shell().map(|sh| sh.tabs.borrow().len()).unwrap_or(0);
        target_for(p.x, n, self.bounds().size.width, self.ivars().scroll.get())
    }

    /// 鼠标实时位置 → hover 目标，并写回缓存。视图未入窗口 / 鼠标在栏外 → None
    unsafe fn current_target(&self) -> Target {
        let t = match self.window() {
            Some(win) => {
                let p = self.convertPoint_fromView(win.mouseLocationOutsideOfEventStream(), None);
                let b = self.bounds();
                if p.x >= 0.0 && p.y >= 0.0 && p.x < b.size.width && p.y < b.size.height {
                    self.target_at(p)
                } else {
                    Target::None
                }
            }
            None => Target::None,
        };
        self.ivars().target.set(t);
        t
    }

    /// hover 目标有变化才触发重绘
    unsafe fn set_hover(&self, t: Target) {
        if self.ivars().target.get() != t {
            self.ivars().target.set(t);
            self.setNeedsDisplay(true);
        }
    }
}

/// 页签的外形尺寸
#[derive(Clone, Copy, PartialEq, Debug)]
struct Shape {
    /// 相对自己槽位的左右内缩
    inset: f64,
    /// 顶边距标签栏顶边
    top: f64,
    radius: f64,
}

/// 激活页签更高、向两侧微微展开（内缩更少），像从标签栏里凸出来的一个页签。
/// 非激活页签只内缩 1pt：用户嫌标签间距大、浪费空间
fn shape(active: bool) -> Shape {
    if active {
        Shape { inset: 0.0, top: 3.0, radius: 8.0 }
    } else {
        Shape { inset: 1.0, top: 6.0, radius: 6.0 }
    }
}

/// 页签路径：顶部两角圆、底部直角（底边贴着工具栏；激活时两者同色，看不出分界）。
/// 坐标是 flipped 的（y 向下），圆角用三次贝塞尔手画，不依赖角度方向约定
unsafe fn tab_shape(rect: NSRect, radius: f64) -> Retained<NSBezierPath> {
    let (x0, y0) = (rect.origin.x, rect.origin.y);
    let (x1, y1) = (x0 + rect.size.width, y0 + rect.size.height);
    let r = radius.min(rect.size.width / 2.0).min(rect.size.height);
    // 三次贝塞尔近似 1/4 圆时，控制点到圆弧端点的距离
    let k = 0.5522847498 * r;
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(x0, y1));
    path.lineToPoint(NSPoint::new(x0, y0 + r));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(x0 + r, y0),
        NSPoint::new(x0, y0 + r - k),
        NSPoint::new(x0 + r - k, y0),
    );
    path.lineToPoint(NSPoint::new(x1 - r, y0));
    path.curveToPoint_controlPoint1_controlPoint2(
        NSPoint::new(x1, y0 + r),
        NSPoint::new(x1 - r + k, y0),
        NSPoint::new(x1, y0 + r - k),
    );
    path.lineToPoint(NSPoint::new(x1, y1));
    path.closePath();
    path
}

/// 标题相对页签左边缘的位置，以及当前宽度能容纳的字符预算。
/// 图标永远占位，加载中也一样，避免图标到达时标题左右跳动。
fn title_metrics(width: f64, inset: f64) -> (f64, usize) {
    let title_offset = TEXT_INSET + ICON_SIZE + ICON_GAP;
    let available = width - 2.0 * inset - CLOSE_W - title_offset;
    (title_offset, (available / 12.0).max(1.0) as usize)
}

/// 标签栏的全部绘制（背景、各标签、"+"）。不依赖 Shell；bounds.origin 可以不为 0，
/// 离屏预览时借此把几个场景排进同一张图
unsafe fn render(
    titles: &[String],
    icons: &[Option<Retained<NSImage>>],
    current: usize,
    hover: Target,
    drag: Option<(usize, f64, f64)>,
    merge_hover: Option<usize>,
    scroll: usize,
    bounds: NSRect,
) {
    let (ox, oy) = (bounds.origin.x, bounds.origin.y);
    rgb(BAR_BG).setFill();
    NSBezierPath::fillRect(bounds);

    // 左侧窗口拖动手柄：两列三行小圆点，视觉上在红绿灯与第一个标签之间居中
    const TRAFFIC_END: f64 = 67.0;
    let gx = ox + (TRAFFIC_END + TAB_START) / 2.0;
    let gy = oy + TABBAR_H / 2.0;
    let dot = NSColor::colorWithSRGBRed_green_blue_alpha(
        if hover == Target::Grip { 0.25 } else { 0.55 },
        if hover == Target::Grip { 0.45 } else { 0.55 },
        if hover == Target::Grip { 0.85 } else { 0.55 },
        1.0,
    );
    dot.setFill();
    for row in 0..3 {
        for col in 0..2 {
            let c = NSPoint::new(gx + col as f64 * 5.0 - 2.5, gy + row as f64 * 5.0 - 5.0);
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(c.x - 1.3, c.y - 1.3),
                NSSize::new(2.6, 2.6),
            ))
            .fill();
        }
    }

    let n = titles.len();
    let lay = tab_layout(n, bounds.size.width);
    let w = lay.w;
    let end = (scroll + lay.visible).min(n);
    for i in scroll..end {
        let title = &titles[i];
        if drag.map(|(d, _, _)| d) == Some(i) {
            continue; // 被拖的标签画在最上层，原位留空
        }
        let active = i == current;
        let on_tab = matches!(hover, Target::Tab(j) | Target::Close(j) if j == i as i32);
        let s = shape(active);
        let x = ox + TAB_START + (i - scroll) as f64 * w;
        // 页签底色：激活 = 工具栏色；非激活悬停提亮；其余浅灰
        let color = if active {
            rgb(CHROME_BG)
        } else if on_tab {
            rgb(TAB_HOVER)
        } else {
            rgb(TAB_IDLE)
        };
        color.setFill();
        tab_shape(
            NSRect::new(
                NSPoint::new(x + s.inset, oy + s.top),
                NSSize::new(w - 2.0 * s.inset, TABBAR_H - s.top),
            ),
            s.radius,
        )
        .fill();

        // 图标、标题（截断适配宽度）与关闭 ×，各自在页签内垂直居中
        let (title_offset, max_chars) = title_metrics(w, s.inset);
        let icon_rect = NSRect::new(
            NSPoint::new(
                x + s.inset + TEXT_INSET,
                oy + s.top + (TABBAR_H - s.top - ICON_SIZE) / 2.0,
            ),
            NSSize::new(ICON_SIZE, ICON_SIZE),
        );
        draw_favicon(icons.get(i).and_then(|icon| icon.as_deref()), icon_rect);
        let shown: String = if title.is_empty() {
            "新标签页".into()
        } else {
            title.chars().take(max_chars).collect()
        };
        draw_text(
            &shown,
            x + s.inset + title_offset,
            oy + s.top + (TABBAR_H - s.top - 15.0) / 2.0,
            12.0,
            &rgb(if active { TITLE_ACTIVE } else { TITLE_IDLE }),
        );
        // 关闭 ×：悬停变系统蓝
        let close = if hover == Target::Close(i as i32) {
            NSColor::systemBlueColor()
        } else {
            gray(0.5)
        };
        draw_text(
            "×",
            x + w - s.inset - CLOSE_W + 5.0,
            oy + s.top + (TABBAR_H - s.top - 16.0) / 2.0,
            13.0,
            &close,
        );
    }
    // 溢出收纳 chevron（Chrome 式 »）：悬停提亮底
    if lay.overflow {
        if hover == Target::Chevron {
            rgb(TAB_HOVER).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(NSPoint::new(ox + lay.chevron_x + 2.0, oy + 6.0), NSSize::new(CHEVRON_W - 4.0, TABBAR_H - 10.0)),
                6.0, 6.0,
            ).fill();
        }
        let cc = if hover == Target::Chevron { NSColor::systemBlueColor() } else { gray(0.4) };
        draw_text("»", ox + lay.chevron_x + 8.0, oy + 7.0, 16.0, &cc);
    }
    // "+"：悬停变系统蓝
    let plus = if hover == Target::Plus {
        NSColor::systemBlueColor()
    } else {
        gray(0.4)
    };
    draw_text("+", ox + lay.plus_x + 12.0, oy + 8.0, 16.0, &plus);

    // 合并插入指示线：外部拖拽悬停时目标槽位边界的蓝色竖线
    if let Some(mi) = merge_hover {
        if mi < scroll || mi >= end {
            // 指示线在可见范围外不画
        } else {
        let x = ox + TAB_START + (mi - scroll) as f64 * w;
        NSColor::systemBlueColor().setFill();
        NSBezierPath::fillRect(NSRect::new(
            NSPoint::new(x - 1.0, oy + 4.0),
            NSSize::new(2.0, TABBAR_H - 8.0),
        ));
        }
    }

    // 拖动中的标签：跟随鼠标、浮起、带阴影
    if let Some((di, drag_x, grab_dx)) = drag {
        if di < n {
            let rect = NSRect::new(
                NSPoint::new(drag_x - grab_dx, oy + 1.0),
                NSSize::new(w, TABBAR_H - 1.0),
            );
            draw_drag_ghost(&titles[di], icons.get(di).and_then(|i| i.as_deref()), rect);
        }
    }
}

/// 单个浮起标签（条内拖拽幽灵与撕离跟随小窗共用）
unsafe fn draw_drag_ghost(title: &str, icon: Option<&NSImage>, rect: NSRect) {
    let shadow = NSRect::new(
        NSPoint::new(rect.origin.x + 1.0, rect.origin.y + 2.0),
        rect.size,
    );
    NSColor::colorWithSRGBRed_green_blue_alpha(0.1, 0.12, 0.18, 0.18).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shadow, 8.0, 8.0).fill();
    NSColor::colorWithSRGBRed_green_blue_alpha(CHROME_BG.0, CHROME_BG.1, CHROME_BG.2, 0.97).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 8.0, 8.0).fill();
    let (title_offset, max_chars) = title_metrics(rect.size.width, 0.0);
    draw_favicon(
        icon,
        NSRect::new(
            NSPoint::new(
                rect.origin.x + TEXT_INSET,
                rect.origin.y + (rect.size.height - ICON_SIZE) / 2.0,
            ),
            NSSize::new(ICON_SIZE, ICON_SIZE),
        ),
    );
    let shown: String = if title.is_empty() {
        "新标签页".into()
    } else {
        title.chars().take(max_chars).collect()
    };
    draw_text(
        &shown,
        rect.origin.x + title_offset,
        rect.origin.y + (rect.size.height - 15.0) / 2.0,
        12.0,
        &rgb(TITLE_ACTIVE),
    );
}

/// 撕离跟随小窗的内容视图：只画一个浮起标签
pub struct GhostIvars {
    title: RefCell<String>,
    icon: RefCell<Option<Retained<NSImage>>>,
    /// 页面快照预览（异步回调写入；None 画占位）
    preview: RefCell<Option<Retained<NSImage>>>,
    /// 被拖标签原宽（tab 头居中用）
    tab_w: Cell<f64>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = GhostIvars]
    struct GhostTabView;

    impl GhostTabView {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }
        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let title = self.ivars().title.borrow().clone();
            let icon = self.ivars().icon.borrow().clone();
            let tab_w = self.ivars().tab_w.get().min(b.size.width);
            // 顶部 tab 头（居中）
            draw_drag_ghost(
                &title,
                icon.as_deref(),
                NSRect::new(
                    NSPoint::new((b.size.width - tab_w) / 2.0, 0.0),
                    NSSize::new(tab_w, TABBAR_H),
                ),
            );
            // 下方页面预览卡：圆角白边 + 快照（未返回前灰色占位）
            let card = NSRect::new(
                NSPoint::new(0.0, TABBAR_H + GHOST_GAP),
                NSSize::new(b.size.width, PREVIEW_H),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(card, 8.0, 8.0);
            NSColor::whiteColor().setFill();
            path.fill();
            let preview = self.ivars().preview.borrow().clone();
            match preview {
                Some(img) => {
                    img.drawInRect(NSRect::new(
                        NSPoint::new(card.origin.x + 2.0, card.origin.y + 2.0),
                        NSSize::new(card.size.width - 4.0, card.size.height - 4.0),
                    ));
                }
                None => {
                    gray(0.93).setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        NSRect::new(
                            NSPoint::new(card.origin.x + 2.0, card.origin.y + 2.0),
                            NSSize::new(card.size.width - 4.0, card.size.height - 4.0),
                        ),
                        6.0,
                        6.0,
                    )
                    .fill();
                }
            }
            path.setLineWidth(1.0);
            gray(0.80).setStroke();
            path.stroke();
        }
    }

    unsafe impl NSObjectProtocol for GhostTabView {}
}

impl GhostTabView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = GhostTabView::alloc(mtm).set_ivars(GhostIvars {
            title: RefCell::new(String::new()),
            icon: RefCell::new(None),
            preview: RefCell::new(None),
            tab_w: Cell::new(0.0),
        });
        unsafe { msg_send![super(this), init] }
    }
}

/// 网站图标等比缩放；没有图标时用系统 globe，且只创建一次。
pub(crate) fn draw_favicon(icon: Option<&NSImage>, rect: NSRect) {
    let fallback;
    let image = if let Some(icon) = icon {
        icon
    } else {
        fallback = default_favicon();
        &fallback
    };
    let size = image.size();
    if size.width <= 0.0 || size.height <= 0.0 {
        return;
    }
    let scale = (rect.size.width / size.width).min(rect.size.height / size.height);
    let scaled = NSSize::new(size.width * scale, size.height * scale);
    let target = NSRect::new(
        NSPoint::new(
            rect.origin.x + (rect.size.width - scaled.width) / 2.0,
            rect.origin.y + (rect.size.height - scaled.height) / 2.0,
        ),
        scaled,
    );
    image.drawInRect(target);
}

pub(crate) fn default_favicon() -> Retained<NSImage> {
    thread_local! {
        static GLOBE: RefCell<Option<Retained<NSImage>>> = const { RefCell::new(None) };
    }
    GLOBE.with(|icon| {
        let mut icon = icon.borrow_mut();
        if icon.is_none() {
            let globe = crate::shell::sf_icon("globe");
            // 固定成 16pt：收藏栏用地球给还没到的图标占位，图片换了宽度也不能变
            globe.setSize(NSSize::new(ICON_SIZE, ICON_SIZE));
            *icon = Some(globe);
        }
        icon.as_ref().unwrap().clone()
    })
}

/// 标签宽度：n×max ≤ 可用（扣除左侧按钮位和 +）→ 全用 max；否则均分 clamp[min,max]
/// 溢出标签下拉菜单（Chrome 式）：列出可见范围外的标签；NSMenu 超高时
/// 原生自动出滚动箭头，不会超出屏幕下端。
fn build_overflow_menu(
    mtm: MainThreadMarker,
    titles: &[String],
    icons: &[Option<Retained<NSImage>>],
    scroll: usize,
    visible: usize,
    current: usize,
) -> Retained<objc2_app_kit::NSMenu> {
    let menu = objc2_app_kit::NSMenu::new(mtm);
    let n = titles.len();
    let end = (scroll + visible).min(n);
    unsafe {
    for i in 0..n {
        if i >= scroll && i < end {
            continue;
        }
        let title = if titles[i].is_empty() { "新标签页".to_string() } else { titles[i].clone() };
        let item = objc2_app_kit::NSMenuItem::initWithTitle_action_keyEquivalent(
            objc2_app_kit::NSMenuItem::alloc(mtm),
            &NSString::from_str(&title),
            Some(sel!(overflowSelect:)),
            &NSString::from_str(""),
        );
        item.setTag(i as isize);
        if i == current {
            item.setState(objc2_app_kit::NSControlStateValueOn);
        }
        if let Some(icon) = icons.get(i).and_then(|x| x.as_ref()) {
            let img = icon.copy();
            img.setSize(NSSize::new(16.0, 16.0));
            item.setImage(Some(&img));
        }
        menu.addItem(&item);
    }
    }
    menu
}

/// 标签条布局：可见数/宽度/溢出/chevron 与 plus 位置。
/// 装得下就均分（clamp 到 TAB_MIN..TAB_MAX）；装不下时可见标签用最小宽度，
/// 其余收进 chevron 菜单——标签不会无限变窄，也不会被窗体右端截断。
#[derive(Clone, Copy, Debug)]
struct TabLayout {
    w: f64,
    visible: usize,
    overflow: bool,
    chevron_x: f64,
    plus_x: f64,
}
fn tab_layout(n: usize, total: f64) -> TabLayout {
    let avail0 = (total - TAB_START - PLUS_W).max(TAB_MIN);
    if n == 0 {
        return TabLayout { w: TAB_MAX, visible: 0, overflow: false, chevron_x: TAB_START, plus_x: TAB_START };
    }
    if avail0 / n as f64 >= TAB_MIN {
        let w = (avail0 / n as f64).clamp(TAB_MIN, TAB_MAX);
        let end = TAB_START + n as f64 * w;
        return TabLayout { w, visible: n, overflow: false, chevron_x: end, plus_x: end };
    }
    let avail1 = (avail0 - CHEVRON_W).max(TAB_MIN);
    let visible = ((avail1 / TAB_MIN) as usize).max(1).min(n);
    let w = (avail1 / visible as f64).clamp(TAB_MIN, TAB_MAX);
    let chevron_x = TAB_START + visible as f64 * w;
    TabLayout { w, visible, overflow: true, chevron_x, plus_x: chevron_x + CHEVRON_W }
}
fn tab_width(n: usize, total: f64) -> f64 {
    tab_layout(n, total).w
}
/// 左锚定：可见窗恒为最左的 visible 个标签，溢出只收右侧超出的新标签。
/// 不做「把 current 滚进可见」的偏移——那会把最左标签顶出视野（用户明确不要）。
fn normalize_scroll(_n: usize, _visible: usize, _current: usize, _scroll: usize) -> usize {
    0
}

/// 拖拽时 x 对应要插入的标签槽位（0..n-1）
fn drop_index(x: f64, n: usize, total: f64, scroll: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let lay = tab_layout(n, total);
    let x = x - TAB_START;
    if x <= 0.0 {
        return scroll;
    }
    let local = ((x / lay.w) as usize).min(lay.visible.saturating_sub(1));
    (scroll + local).min(n - 1)
}

/// 横坐标 x 处的点击目标：n 个标签、标签栏总宽 total。点击与 hover 共用同一套命中判定
/// 自检用：命中判定公开入口
#[allow(dead_code)]
pub fn target_for_pub(x: f64, n: usize, total: f64, scroll: usize) -> Target {
    target_for(x, n, total, scroll)
}

fn target_for(x: f64, n: usize, total: f64, scroll: usize) -> Target {
    if x >= LEFT_INSET && x < TAB_START {
        return Target::Grip;
    }
    let lay = tab_layout(n, total);
    if lay.overflow && x >= lay.chevron_x && x < lay.chevron_x + CHEVRON_W {
        return Target::Chevron;
    }
    if x >= lay.plus_x && x <= lay.plus_x + PLUS_W {
        return Target::Plus;
    }
    let x = x - TAB_START;
    // `as i32` 向零截断，-0.5 会变成 0，所以越界判断必须放在截断之前
    if x < 0.0 {
        return Target::None;
    }
    let local = (x / lay.w) as i32;
    if local >= lay.visible as i32 {
        return Target::None;
    }
    let idx = scroll as i32 + local;
    if idx >= n as i32 {
        return Target::None;
    }
    let close_x = (local as f64 + 1.0) * lay.w - CLOSE_W;
    if x >= close_x {
        Target::Close(idx)
    } else {
        Target::Tab(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn active_tab_stands_out() {
        let (active, idle) = (shape(true), shape(false));
        // 激活页签更高、向两侧展开
        assert!(active.top < idle.top);
        assert!(active.inset < idle.inset);
        // 两种页签都延伸到标签栏底边，底边与工具栏相接
        assert_eq!(TABBAR_H - active.top, 33.0);
        assert_eq!(TABBAR_H - idle.top, 30.0);
        // 顶部圆角放得下；非激活页签内缩后仍远宽于最窄标签
        assert!(idle.radius * 2.0 <= TABBAR_H - idle.top);
        assert!(idle.inset * 2.0 < TAB_MIN);
        // 相邻非激活页签之间只留一点缝：用户嫌间距大、浪费空间
        assert_eq!(idle.inset * 2.0, 2.0);
    }

    #[test]
    fn icon_and_title_fit_narrowest_tab() {
        let inset = shape(false).inset;
        let (title_offset, max_chars) = title_metrics(TAB_MIN, inset);
        assert!(max_chars > 0);
        // 图标左侧留边、图标与标题间距都必须真实反映到标题起点
        assert!(title_offset >= 10.0 + 16.0 + 6.0);
        // 按绘制时使用的 12pt 字符预算，标题不能进入关闭按钮区域
        let close_left = TAB_MIN - inset - CLOSE_W;
        assert!(title_offset + max_chars as f64 * 12.0 <= close_left);
    }

    #[test]
    fn width_full_then_shrink() {
        assert!(approx(tab_width(0, 1200.0), TAB_MAX));
        // 3 个标签装得下 → 各用最大宽
        assert!(approx(tab_width(3, 1200.0), 200.0));
        // 12 个装不下（均分会低于 TAB_MIN）→ 溢出：可见 8 个、各 130 宽
        let lay12 = tab_layout(12, 1200.0);
        assert!(lay12.overflow);
        assert_eq!(lay12.visible, 8);
        assert!(approx(lay12.w, 130.0));
        assert!(lay12.w >= TAB_MIN);
        // 20 个：可见数更少但宽度仍不低于下限
        let lay20 = tab_layout(20, 1200.0);
        assert!(lay20.overflow);
        assert!(lay20.visible < 20);
        assert!(lay20.w >= TAB_MIN);
    }

    #[test]
    fn hit_single_tab() {
        // 左侧按钮位不算内容；其后是标签体 / 关闭 ×（末尾 22px）/ "+"（标签后 36px）/ 更右空白
        assert_eq!(target_for(0.0, 1, 1200.0, 0), Target::None);
        assert_eq!(target_for(LEFT_INSET - 1.0, 1, 1200.0, 0), Target::None);
        assert_eq!(target_for(LEFT_INSET + 8.0, 1, 1200.0, 0), Target::Grip);
        assert_eq!(target_for(TAB_START + 100.0, 1, 1200.0, 0), Target::Tab(0));
        assert_eq!(target_for(TAB_START + 177.0, 1, 1200.0, 0), Target::Tab(0));
        assert_eq!(target_for(TAB_START + 178.0, 1, 1200.0, 0), Target::Close(0));
        assert_eq!(target_for(TAB_START + 199.0, 1, 1200.0, 0), Target::Close(0));
        assert_eq!(target_for(TAB_START + 200.0, 1, 1200.0, 0), Target::Plus);
        assert_eq!(target_for(TAB_START + 236.0, 1, 1200.0, 0), Target::Plus);
        assert_eq!(target_for(TAB_START + 237.0, 1, 1200.0, 0), Target::None);
    }

    #[test]
    fn drop_targets_clamp_to_tabs() {
        // 3 个标签各 200 宽
        assert_eq!(drop_index(TAB_START + 10.0, 3, 1200.0, 0), 0);
        assert_eq!(drop_index(TAB_START + 250.0, 3, 1200.0, 0), 1);
        assert_eq!(drop_index(TAB_START + 450.0, 3, 1200.0, 0), 2);
        // 拖到 "+" 或更右：落在最后一个
        assert_eq!(drop_index(TAB_START + 900.0, 3, 1200.0, 0), 2);
        // 拖到最左：第一个
        assert_eq!(drop_index(TAB_START - 5.0, 3, 1200.0, 0), 0);
    }

    #[test]
    fn hit_no_tab() {
        // 没有标签时只有 "+" 可点
        assert_eq!(target_for(TAB_START + 20.0, 0, 1200.0, 0), Target::Plus);
        assert_eq!(target_for(TAB_START + 100.0, 0, 1200.0, 0), Target::None);
        // 视图最左（红黄绿按钮那一带）
        assert_eq!(target_for(0.0, 3, 1200.0, 0), Target::None);
    }

    #[test]
    fn hit_shrunk_tabs() {
        // 12 个标签各 90.5 宽：第 3 个占 [271.5, 362)，× 占末尾 22 → 相对起点 x ≥ 340
        // （不取恰好等于边界的点：那里有 1e-13 级双精度歧义，对真实点击无影响）
        let lay = tab_layout(12, 1200.0);
        let w = lay.w;
        // 第 3 个标签起点 = 3*w，× 占末尾 22px
        assert_eq!(target_for(TAB_START + 3.0 * w + 1.0, 12, 1200.0, 0), Target::Tab(3));
        assert_eq!(target_for(TAB_START + 4.0 * w - 23.0, 12, 1200.0, 0), Target::Tab(3));
        assert_eq!(target_for(TAB_START + 4.0 * w - 21.0, 12, 1200.0, 0), Target::Close(3));
        assert_eq!(target_for(TAB_START + 4.0 * w + 1.0, 12, 1200.0, 0), Target::Tab(4));
        // 溢出：可见标签之后是 chevron，再后是 "+"
        assert_eq!(target_for(lay.chevron_x + 5.0, 12, 1200.0, 0), Target::Chevron);
        assert_eq!(target_for(lay.plus_x + 5.0, 12, 1200.0, 0), Target::Plus);
    }

    #[test]
    fn hit_matches_legacy_click_rules() {
        // 旧 mouseDown 的三段式判定（+ 区 / 越界 / 关闭区），逐点对照
        fn legacy(x: f64, n: usize, total: f64) -> Target {
            if x >= LEFT_INSET && x < TAB_START {
                return Target::Grip;
            }
            let x = x - TAB_START;
            if x < 0.0 {
                return Target::None;
            }
            let w = tab_width(n, total);
            let plus_x = n as f64 * w;
            if x >= plus_x && x <= plus_x + PLUS_W {
                return Target::Plus;
            }
            let idx = (x / w) as usize;
            if idx >= n {
                return Target::None;
            }
            let close_x = (idx as f64 + 1.0) * w - CLOSE_W;
            if x >= close_x { Target::Close(idx as i32) } else { Target::Tab(idx as i32) }
        }
        for n in [1usize, 2, 3, 5, 12, 20] {
            // 溢出档（可见数<n）不适用「全可见」旧规则，溢出语义另有专测
            if tab_layout(n, 1200.0).overflow {
                continue;
            }
            for i in 0..=2400 {
                let x = i as f64 * 0.5;
                assert_eq!(target_for(x, n, 1200.0, 0), legacy(x, n, 1200.0), "n={n} x={x}");
            }
        }
    }
}

/// 文本绘制（systemFont）
unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, color: &NSColor) {
    let font = NSFont::systemFontOfSize(size);
    let text = NSString::from_str(s);
    let values: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}

unsafe fn rgb(c: (f64, f64, f64)) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.0, c.1, c.2, 1.0)
}

unsafe fn gray(v: f64) -> Retained<NSColor> {
    rgb((v, v, v))
}

/// 离屏把标签栏画成 PNG——不创建窗口、不上屏，用来核对观感。
///   cargo test -p shell-macos -- --ignored render_preview --nocapture
/// 输出 /tmp/lite-tabbar-preview.png。
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore]
    fn render_preview_png() {
        use objc2::AnyThread;
        use objc2_app_kit::{NSBitmapImageRep, NSBitmapImageFileType, NSImage};
        objc2::rc::autoreleasepool(|_| unsafe {
            // 每个场景 84pt 高：标签栏 36 + 工具栏 40 + 收藏栏 8（与实际布局一致）
            let (w, row) = (1143.0, 84.0);
            let scenes: [(&[&str], usize, Target, Option<(usize, f64, f64)>); 5] = [
                (&["新标签页", "新标签页", "新标签页"], 1, Target::None, None),
                (&["新标签页", "新标签页", "新标签页"], 1, Target::Tab(2), None),
                (&["新标签页"], 0, Target::None, None),
                (
                    &[
                        "洛谷", "GitHub", "Example Domain — IANA", "百度一下，你就知道",
                        "新标签页", "在线判题", "文档", "设置",
                    ],
                    4,
                    Target::Close(6),
                    None,
                ),
                (
                    &["洛谷", "GitHub", "Example Domain", "新标签页"],
                    1,
                    Target::None,
                    Some((1, TAB_START + 1.6 * 200.0, 40.0)),
                ),
            ];
            let height = row * scenes.len() as f64;
            let whole = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, height));
            #[allow(deprecated)]
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, height));
            #[allow(deprecated)]
            image.lockFocusFlipped(true);
            // 窗口背景 = 工具栏背景
            rgb(CHROME_BG).setFill();
            NSBezierPath::fillRect(whole);
            for (i, (titles, current, hover, drag)) in scenes.iter().enumerate() {
                let y0 = i as f64 * row;
                let titles: Vec<String> = titles.iter().map(|s| s.to_string()).collect();
                let icons = vec![None; titles.len()];
                let bar = NSRect::new(NSPoint::new(0.0, y0), NSSize::new(w, TABBAR_H));
                render(&titles, &icons, *current, *hover, *drag, None, 0, bar);
                // 场景之间的分隔线
                gray(0.85).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(0.0, y0 + row - 1.0),
                    NSSize::new(w, 1.0),
                ));
            }
            #[allow(deprecated)]
            image.unlockFocus();

            let tiff = image.TIFFRepresentation().expect("TIFF");
            let rep = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
            let props: Retained<NSDictionary<_, _>> = NSDictionary::new();
            let png = rep
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
                .expect("PNG");
            let path = "/tmp/lite-tabbar-preview.png";
            assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
            eprintln!("预览图: {path}  {}×{} px", rep.pixelsWide(), rep.pixelsHigh());
        });
    }
}
