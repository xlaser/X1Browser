//! 站点列表编辑框：系统标签栏（NSTokenField）外面套一层系统滚动视图。
//! 条目少时只占一行，随条目换行长高，最多 `MAX_ROWS` 行，再多在框内滚动。
//! 设置页的「兼容站点」「清理白名单」共用。
//!
//! 结构（自下而上）：
//! - 不可编辑的有边框 NSTextField：提供系统输入框的边框和底色，深浅色自动正确；
//! - 无边框、透明的 NSScrollView：限制可视高度、负责滚动；
//! - NSTokenField（滚动视图的文档视图）：标签栏本体，高度 = 标签排满时的高度；
//! - 光环层：编辑时画聚焦光环（标签栏自己的光环会被滚动区裁掉）。
//!
//! 录入规则在 `lite_core::site_list`，各平台共用。

use lite_core::site_list;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSBezierPath, NSBorderType, NSColor, NSControlTextEditingDelegate, NSFocusRingType,
    NSScrollView, NSText, NSTextField, NSTextFieldDelegate, NSTokenField, NSTokenFieldDelegate,
    NSView,
};
use objc2_foundation::{
    NSArray, NSCharacterSet, NSNotification, NSNotificationCenter, NSPoint, NSRange, NSRect,
    NSSize, NSString,
};
use std::cell::{Cell, RefCell};

/// 高度需求变化时通知外面（外面调 `fit()` 取高度，再重排整张表单）
type Callback = Box<dyn Fn()>;

/// 无边框标签栏每一行的高度
const ROW_H: f64 = 16.0;
/// 编辑框上下留白：1 行时正好 24，与普通输入框等高
const PAD_Y: f64 = 4.0;
/// 左右留白：边框 1 + 额外 2，标签不贴着边框
const PAD_X: f64 = 3.0;
/// 光标位置变化的通知（绑定没有导出 NSTextView，直接用通知名）
const CARET_MOVED: &str = "NSTextViewDidChangeSelectionNotification";

/// 可视区最多的高度（`MAX_ROWS` 行）
fn cap_h() -> f64 {
    site_list::MAX_ROWS as f64 * ROW_H
}

fn as_object<T: Message + ?Sized>(r: &T) -> &AnyObject {
    unsafe { &*(r as *const T as *const AnyObject) }
}

/// 标签全部排下来需要的高度（无边框标签栏，每行 ROW_H）
unsafe fn needed_height(field: &NSTokenField, width: f64) -> f64 {
    field
        .cell()
        .map_or(ROW_H, |c| {
            c.cellSizeForBounds(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(width, 10000.0),
            ))
            .height
        })
        .max(ROW_H)
}

/// 光标所在的那一行，换算到标签栏自己的坐标里。
/// 光标在文字最末尾时范围是空的，改取它前面那个字形所在的行。
unsafe fn caret_row_rect(editor: &NSText, field: &NSTokenField) -> Option<NSRect> {
    let sel: NSRange = msg_send![editor, selectedRange];
    let len = editor.string().length();
    let layout: &AnyObject = msg_send![editor, layoutManager];
    let mut actual = NSRange::new(0, 0);
    let mut glyphs: NSRange = msg_send![
        layout,
        glyphRangeForCharacterRange: NSRange::new(sel.location, sel.length.max(1)),
        actualCharacterRange: &mut actual
    ];
    if glyphs.length == 0 && sel.location > 0 && sel.location >= len {
        glyphs = msg_send![
            layout,
            glyphRangeForCharacterRange: NSRange::new(sel.location - 1, 1),
            actualCharacterRange: &mut actual
        ];
    }
    if glyphs.length == 0 {
        return None;
    }
    let mut eff = NSRange::new(0, 0);
    let line: NSRect = msg_send![
        layout,
        lineFragmentRectForGlyphAtIndex: glyphs.location,
        effectiveRange: &mut eff
    ];
    let origin: NSPoint = msg_send![editor, textContainerOrigin];
    let in_view = NSRect::new(
        NSPoint::new(line.origin.x + origin.x, line.origin.y + origin.y),
        line.size,
    );
    Some(editor.convertRect_toView(in_view, Some(field)))
}

/// 把光标所在行滚进可视区。系统的标签栏只会小幅滚动它自己的输入区，
/// 可视区被限制在 `MAX_ROWS` 行时要靠这里跟着光标走。
unsafe fn follow_caret(scroll: &NSScrollView, field: &NSTokenField) {
    let Some(editor) = field.currentEditor() else {
        return;
    };
    let Some(rect) = caret_row_rect(&editor, field) else {
        return;
    };
    let clip = scroll.contentView();
    let r = clip.convertRect_fromView(rect, Some(field));
    let b = clip.bounds();
    if r.origin.y + r.size.height > b.origin.y + b.size.height {
        clip.scrollToPoint(NSPoint::new(
            b.origin.x,
            r.origin.y + r.size.height - b.size.height,
        ));
    } else if r.origin.y < b.origin.y {
        clip.scrollToPoint(NSPoint::new(b.origin.x, r.origin.y));
    }
    scroll.reflectScrolledClipView(&clip);
}

// ============ 光环层 ============

pub struct RingOverlayIvars {
    focused: Cell<bool>,
}

define_class! {
    /// 盖在编辑框最上面的一层：编辑时画一圈系统色的聚焦光环。不接收鼠标事件。
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RingOverlayIvars]
    pub struct RingOverlay;

    impl RingOverlay {
        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            if !self.ivars().focused.get() {
                return;
            }
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(self.bounds(), 7.0, 7.0);
            path.setLineWidth(3.0);
            NSColor::keyboardFocusIndicatorColor().setStroke();
            path.stroke();
        }

        /// 点击穿透到下面的标签栏
        #[unsafe(method(hitTest:))]
        unsafe fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }

    unsafe impl NSObjectProtocol for RingOverlay {}
}

impl RingOverlay {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe {
            msg_send![
                super(RingOverlay::alloc(mtm).set_ivars(RingOverlayIvars {
                    focused: Cell::new(false),
                })),
                init
            ]
        }
    }
}

// ============ 标签栏的委托 ============

pub struct EditorDelegateIvars {
    editor: RefCell<Option<Retained<SiteListEditor>>>,
}

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = EditorDelegateIvars]
    pub struct EditorDelegate;

    impl EditorDelegate {
        /// 输入或粘贴进来的内容 → 规范的域名；不像域名的丢掉，已有的不重复加。
        ///
        /// 系统在调用这个方法之前，已经把这几段原始文字放进了字段值（从 `index` 开始的位置），
        /// 所以判断「是否已有」要跳过它们，只和其余标签比。
        #[unsafe(method_id(tokenField:shouldAddObjects:atIndex:))]
        unsafe fn should_add(
            &self,
            _field: &NSTokenField,
            tokens: &NSArray,
            index: usize,
        ) -> Retained<NSArray<NSString>> {
            let raw: Vec<String> = tokens
                .iter()
                .filter_map(|t| t.downcast_ref::<NSString>().map(|s| s.to_string()))
                .collect();
            let current = self.ivars().editor.borrow().as_ref().map(|e| e.value()).unwrap_or_default();
            let existing: Vec<String> = current
                .into_iter()
                .enumerate()
                .filter(|(i, s)| {
                    let k = i.saturating_sub(index);
                    !(*i >= index && k < raw.len() && raw[k] == *s)
                })
                .map(|(_, s)| s)
                .collect();
            let accepted: Vec<Retained<NSString>> = site_list::parse_input(&raw.join(" "))
                .into_iter()
                .filter(|s| !existing.contains(s))
                .map(|s| NSString::from_str(&s))
                .collect();
            NSArray::from_slice(&accepted.iter().map(|s| &**s).collect::<Vec<_>>())
        }

        #[unsafe(method(controlTextDidBeginEditing:))]
        unsafe fn began(&self, _note: &NSNotification) {
            let editor = self.ivars().editor.borrow().clone();
            if let Some(e) = editor {
                e.began_editing();
            }
        }

        #[unsafe(method(controlTextDidChange:))]
        unsafe fn changed(&self, _note: &NSNotification) {
            let editor = self.ivars().editor.borrow().clone();
            if let Some(e) = editor {
                e.changed();
            }
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        unsafe fn ended(&self, _note: &NSNotification) {
            let editor = self.ivars().editor.borrow().clone();
            if let Some(e) = editor {
                e.ended_editing();
            }
        }

        /// 光标位置变了（方向键、点选标签）：把光标行滚进可视区
        #[unsafe(method(caretMoved:))]
        unsafe fn caret_moved(&self, _note: &NSNotification) {
            let editor = self.ivars().editor.borrow().clone();
            if let Some(e) = editor {
                follow_caret(&e.ivars().scroll, &e.ivars().field);
            }
        }
    }

    unsafe impl NSObjectProtocol for EditorDelegate {}
}

unsafe impl NSControlTextEditingDelegate for EditorDelegate {}
unsafe impl NSTextFieldDelegate for EditorDelegate {}
unsafe impl NSTokenFieldDelegate for EditorDelegate {}

// ============ 编辑框 ============

pub struct SiteListEditorIvars {
    /// 底：系统输入框的边框和底色（外观完全交给系统）
    back: Retained<NSTextField>,
    scroll: Retained<NSScrollView>,
    field: Retained<NSTokenField>,
    ring: Retained<RingOverlay>,
    #[allow(dead_code)]
    delegate: Retained<EditorDelegate>,
    on_change: RefCell<Option<Callback>>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SiteListEditorIvars]
    pub struct SiteListEditor;

    impl SiteListEditor {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(resizeSubviewsWithOldSize:))]
        unsafe fn resize(&self, _old: NSSize) {
            self.fit();
        }
    }

    unsafe impl NSObjectProtocol for SiteListEditor {}
}

impl SiteListEditor {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe {
            let delegate: Retained<EditorDelegate> = msg_send![
                super(EditorDelegate::alloc(mtm).set_ivars(EditorDelegateIvars {
                    editor: RefCell::new(None),
                })),
                init
            ];
            let back = NSTextField::new(mtm);
            back.setEditable(false);
            back.setSelectable(false);

            let scroll = NSScrollView::new(mtm);
            scroll.setBorderType(NSBorderType::NoBorder);
            scroll.setDrawsBackground(false);
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            scroll.setAutomaticallyAdjustsContentInsets(false);

            let field = NSTokenField::new(mtm);
            field.setBezeled(false);
            field.setDrawsBackground(false);
            // 标签栏自己的光环会被滚动区裁掉，改由光环层来画
            field.setFocusRingType(NSFocusRingType::None);
            field.setPlaceholderString(Some(&NSString::from_str("输入域名，回车添加")));
            if let Some(c) = field.cell() {
                c.setWraps(true);
                c.setUsesSingleLineMode(false);
            }
            field.setTokenizingCharacterSet(Some(
                &NSCharacterSet::characterSetWithCharactersInString(&NSString::from_str(
                    " ,;，；、\t\r\n",
                )),
            ));
            let proto = ProtocolObject::<dyn NSTokenFieldDelegate>::from_retained(delegate.clone());
            field.setDelegate(Some(&proto));

            let ring = RingOverlay::new(mtm);

            let this: Retained<SiteListEditor> = msg_send![
                super(SiteListEditor::alloc(mtm).set_ivars(SiteListEditorIvars {
                    back: back.clone(),
                    scroll: scroll.clone(),
                    field: field.clone(),
                    ring: ring.clone(),
                    delegate: delegate.clone(),
                    on_change: RefCell::new(None),
                })),
                init
            ];
            this.addSubview(&back);
            this.addSubview(&scroll);
            scroll.setDocumentView(Some(&Retained::into_super(field.clone())));
            this.addSubview(&ring);
            *delegate.ivars().editor.borrow_mut() = Some(this.clone());
            this
        }
    }

    /// 保存前提交系统字段编辑器里的尾段，让 tokenField:shouldAddObjects: 正常执行。
    pub fn commit_editing(&self) {
        if self.ivars().field.currentEditor().is_none() {
            return;
        }
        if let Some(window) = self.ivars().field.window() {
            window.makeFirstResponder(None);
        }
    }

    /// 当前的站点列表（顺序即显示顺序）
    pub fn value(&self) -> Vec<String> {
        let Some(obj) = self.ivars().field.objectValue() else {
            return Vec::new();
        };
        let Ok(arr) = Retained::downcast::<NSArray<AnyObject>>(obj) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|e| e.downcast_ref::<NSString>().map(|s| s.to_string()))
            .collect()
    }

    /// 程序化赋值（打开设置窗口时用）：滚回顶部。不触发高度变化回调，
    /// 由外面在赋值之后统一重排。
    pub fn set_value(&self, tokens: &[String]) {
        unsafe {
            let objs: Vec<Retained<AnyObject>> = tokens
                .iter()
                .map(|t| {
                    let s: Retained<NSString> = NSString::from_str(t);
                    Retained::retain(Retained::as_ptr(&s) as *mut AnyObject).unwrap()
                })
                .collect();
            self.ivars().field.setObjectValue(Some(&NSArray::from_slice(
                &objs.iter().map(|s| &**s).collect::<Vec<_>>(),
            )));
            self.fit();
            let clip = self.ivars().scroll.contentView();
            clip.scrollToPoint(NSPoint::new(0.0, 0.0));
            self.ivars().scroll.reflectScrolledClipView(&clip);
        }
    }

    /// 按当前宽度和标签数摆好内部控件，返回编辑框应有的高度（24 起，最多 5 行 = 88）。
    /// 常驻滚动条出现时可视宽度会变窄、标签重新换行，所以最多试三轮。
    pub fn fit(&self) -> f64 {
        unsafe {
            let iv = self.ivars();
            let b = self.bounds();
            iv.back.setFrame(b);
            iv.ring.setFrame(b);
            let inner_w = (b.size.width - PAD_X * 2.0).max(40.0);
            let mut doc_w = inner_w;
            let mut visible = ROW_H;
            for _ in 0..3 {
                let need = needed_height(&iv.field, doc_w);
                visible = need.min(cap_h());
                iv.scroll.setFrame(NSRect::new(
                    NSPoint::new(PAD_X, PAD_Y),
                    NSSize::new(inner_w, visible),
                ));
                iv.scroll.tile();
                iv.field.setFrame(NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(doc_w, need),
                ));
                iv.scroll.tile();
                let clip_w = iv.scroll.contentView().bounds().size.width;
                if (clip_w - doc_w).abs() < 0.5 {
                    break;
                }
                doc_w = clip_w;
            }
            visible + PAD_Y * 2.0
        }
    }

    /// 把编辑框定成 `fit()` 给出的高度；没变化就不动（免得触发多余的重排）。返回是否有变化。
    pub fn set_height(&self, h: f64) -> bool {
        let mut f = self.frame();
        if (f.size.height - h).abs() < 0.5 {
            return false;
        }
        f.size.height = h;
        self.setFrame(f);
        true
    }

    /// 用户增删改标签、高度需求可能变化时调用（外面调 `fit()` 取高度）
    pub fn set_on_change(&self, callback: Callback) {
        *self.ivars().on_change.borrow_mut() = Some(callback);
    }

    #[allow(dead_code)]
    /// 自检用：标签栏本体（把光标放进去、模拟输入）
    pub fn token_field(&self) -> &NSTokenField {
        &self.ivars().field
    }

    #[allow(dead_code)]
    /// 自检用：滚动视图（切换滚动条样式）
    pub fn scroll_view(&self) -> &NSScrollView {
        &self.ivars().scroll
    }

    #[allow(dead_code)]
    /// 自检用：标签排满时的高度；大于编辑框高度就说明可以滚动
    pub fn content_height(&self) -> f64 {
        self.ivars().field.frame().size.height
    }

    #[allow(dead_code)]
    /// 自检用：可视区已经向下滚了多少
    pub fn scroll_y(&self) -> f64 {
        self.ivars().scroll.contentView().bounds().origin.y
    }

    #[allow(dead_code)]
    /// 自检用：可视宽度（常驻滚动条会占掉一截）
    pub fn clip_width(&self) -> f64 {
        self.ivars().scroll.contentView().bounds().size.width
    }

    #[allow(dead_code)]
    /// 自检用：是否处在编辑状态
    pub fn is_editing(&self) -> bool {
        self.ivars().ring.ivars().focused.get()
    }

    fn began_editing(&self) {
        unsafe {
            self.ivars().ring.ivars().focused.set(true);
            self.ivars().ring.setNeedsDisplay(true);
            // 编辑期间光标一移动就跟着滚
            if let Some(editor) = self.ivars().field.currentEditor() {
                let name = NSString::from_str(CARET_MOVED);
                NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                    as_object(&*self.ivars().delegate),
                    sel!(caretMoved:),
                    Some(&name),
                    Some(as_object(&*editor)),
                );
            }
            follow_caret(&self.ivars().scroll, &self.ivars().field);
        }
    }

    fn ended_editing(&self) {
        unsafe {
            self.ivars().ring.ivars().focused.set(false);
            self.ivars().ring.setNeedsDisplay(true);
            let name = NSString::from_str(CARET_MOVED);
            NSNotificationCenter::defaultCenter().removeObserver_name_object(
                as_object(&*self.ivars().delegate),
                Some(&name),
                None,
            );
        }
    }

    /// 标签增删改之后：重排、通知外面高度需求变了、让光标行可见
    fn changed(&self) {
        unsafe {
            self.fit();
            // 先把回调取出来再调用：回调里可能再次走到这里，不能重入借用
            let cb = self.ivars().on_change.borrow_mut().take();
            if let Some(cb) = &cb {
                cb();
            }
            *self.ivars().on_change.borrow_mut() = cb;
            follow_caret(&self.ivars().scroll, &self.ivars().field);
        }
    }
}
