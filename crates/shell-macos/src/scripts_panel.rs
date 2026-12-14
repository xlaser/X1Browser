//! 脚本抽屉：用户脚本列表（启用开关）+ 编辑器（名称/匹配域名/注入时机/代码）。
//! 脚本明文存于配置目录 scripts/（每脚本一个 .js，元数据在 ==UserScript== 头里），
//! 外部编辑器改过文件后重新打开抽屉即加载。保存/启用/删除后所有窗口重建注入。
//! 每窗一份面板实例（多窗口抽屉互不抢视图/状态），布局走幂等手动排版。

use crate::shell::{refresh_all_user_scripts, scripts_store};
use lite_core::scripts::RunAt;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBorderType, NSButton, NSColor, NSFont, NSPopUpButton, NSScrollView, NSTextField, NSTextView,
    NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const BAR_H: f64 = 40.0;
const LIST_H: f64 = 150.0;
const ROW_H: f64 = 30.0;
const PAD: f64 = 12.0;
const FIELD_H: f64 = 24.0;
const LABEL_W: f64 = 40.0;
const ROW_GAP: f64 = 32.0;
const HINT_H: f64 = 34.0;
const BTN_W: f64 = 56.0;
const BTN_H: f64 = 26.0;
/// 顶栏控件与编辑区标签的 tag（幂等布局按 tag 找视图）
const TAG_NEW: isize = 9100;
const TAG_SAVE: isize = 9101;
const TAG_DELETE: isize = 9102;
const TAG_TPL: isize = 9103;
const TAG_RUN: isize = 9104;

/// 内置模板：(名称, 注入时机是否文档前, 代码)
const TEMPLATES: [(&str, bool, &str); 3] = [
    (
        "防失焦暂停",
        true,
        r#"// 挂机保活：页面判定「离开/失焦」时不暂停计时。
// 覆写 visibilityState，并在捕获阶段拦掉 visibilitychange / blur / focus。
Object.defineProperty(document, 'hidden', { get: () => false, configurable: true });
Object.defineProperty(document, 'visibilityState', { get: () => 'visible', configurable: true });
document.addEventListener('visibilitychange', e => e.stopImmediatePropagation(), true);
window.addEventListener('blur', e => e.stopImmediatePropagation(), true);
window.addEventListener('focus', e => e.stopImmediatePropagation(), true);
"#,
    ),
    (
        "视频自动播放",
        false,
        r#"// 自动播放页面上的视频（静音绕过浏览器自动播放限制），暂停了就续播。
// 注意：服务端按真实时长计分的网站，快进无效，只能挂满时长。
const play = () => document.querySelectorAll('video').forEach(v => {
  if (v.paused && !v.ended) { v.muted = true; v.play().catch(() => {}); }
});
play();
setInterval(play, 3000);
"#,
    ),
    (
        "自动点继续/下一节",
        false,
        r#"// 按文字找可见按钮自动点。KEYWORDS 按目标网站的实际文案改。
const KEYWORDS = ['继续', '下一节', '下一章', '我知道了', '开始学习', '确认'];
setInterval(() => {
  const els = document.querySelectorAll('button, a, div[role="button"], span');
  for (const el of els) {
    const t = (el.innerText || '').trim();
    if (t && t.length <= 12 && KEYWORDS.some(k => t.includes(k)) && el.offsetParent !== null) {
      el.click();
      break;
    }
  }
}, 5000);
"#,
    ),
];

// ---- 每窗实例 ----

struct ScriptPanel {
    root: RefCell<Option<Retained<ScriptsRoot>>>,
    list_scroll: RefCell<Option<Retained<NSScrollView>>>,
    list_doc: RefCell<Option<Retained<NSView>>>,
    name_field: RefCell<Option<Retained<NSTextField>>>,
    matches_field: RefCell<Option<Retained<NSTextField>>>,
    run_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    code_view: RefCell<Option<Retained<NSTextView>>>,
    code_scroll: RefCell<Option<Retained<NSScrollView>>>,
    hint: RefCell<Option<Retained<NSTextField>>>,
    save_btn: RefCell<Option<Retained<NSButton>>>,
    delete_btn: RefCell<Option<Retained<NSButton>>>,
    actions: RefCell<Option<Retained<ScriptsActions>>>,
    selected: Cell<Option<u64>>,
}
impl Default for ScriptPanel {
    fn default() -> Self {
        ScriptPanel {
            root: RefCell::new(None),
            list_scroll: RefCell::new(None),
            list_doc: RefCell::new(None),
            name_field: RefCell::new(None),
            matches_field: RefCell::new(None),
            run_popup: RefCell::new(None),
            code_view: RefCell::new(None),
            code_scroll: RefCell::new(None),
            hint: RefCell::new(None),
            save_btn: RefCell::new(None),
            delete_btn: RefCell::new(None),
            actions: RefCell::new(None),
            selected: Cell::new(None),
        }
    }
}

thread_local! {
    static PANELS: RefCell<HashMap<u64, Rc<ScriptPanel>>> = RefCell::new(HashMap::new());
    static SC_CTX: Cell<u64> = const { Cell::new(0) };
}
pub fn set_context(win: u64) { SC_CTX.with(|c| c.set(win)); }
fn ctx_win() -> u64 { SC_CTX.with(|c| c.get()) }
fn cur_rc() -> Rc<ScriptPanel> {
    PANELS.with(|m| {
        let mut m = m.borrow_mut();
        m.entry(ctx_win()).or_insert_with(|| Rc::new(ScriptPanel::default())).clone()
    })
}
fn with_cur<R>(f: impl FnOnce(&ScriptPanel) -> R) -> R {
    let rc = cur_rc();
    f(&rc)
}

// ---- 动作目标（每面板一份，按钮/复选框/模板菜单都指向它）----

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ActionsIvars]
    struct ScriptsActions;

    impl ScriptsActions {
        #[unsafe(method(liteScriptNew:))]
        unsafe fn script_new(&self, _sender: Option<&objc2::runtime::AnyObject>) {
            set_context(self.ivars().win);
            new_impl();
        }
        #[unsafe(method(liteScriptSave:))]
        unsafe fn script_save(&self, _sender: Option<&objc2::runtime::AnyObject>) {
            set_context(self.ivars().win);
            save_impl();
        }
        #[unsafe(method(liteScriptDelete:))]
        unsafe fn script_delete(&self, _sender: Option<&objc2::runtime::AnyObject>) {
            set_context(self.ivars().win);
            delete_impl();
        }
        #[unsafe(method(liteScriptToggle:))]
        unsafe fn script_toggle(&self, sender: Option<&objc2::runtime::AnyObject>) {
            let Some(sender) = sender else { return };
            let id: isize = msg_send![sender, tag];
            set_context(self.ivars().win);
            toggle_impl(id as u64);
        }
        #[unsafe(method(liteScriptTemplate:))]
        unsafe fn script_template(&self, sender: Option<&objc2::runtime::AnyObject>) {
            let Some(sender) = sender else { return };
            let idx: isize = msg_send![sender, indexOfSelectedItem];
            set_context(self.ivars().win);
            // pullsDown 菜单：第 0 项是标题，模板从 1 起
            let t = idx as usize - 1;
            if t < TEMPLATES.len() {
                template_impl(t);
            }
        }
    }
}
struct ActionsIvars {
    win: u64,
}
unsafe impl objc2::runtime::NSObjectProtocol for ScriptsActions {}

// ---- 列表行（点击选中；选中高亮自绘）----

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RowIvars]
    struct ScriptRow;

    impl ScriptRow {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool { Bool::YES }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let iv = self.ivars();
            let selected = PANELS.with(|m| {
                m.borrow().get(&iv.win).is_some_and(|p| p.selected.get() == Some(iv.id))
            });
            if selected {
                let b = self.bounds();
                NSColor::selectedControlColor().setFill();
                objc2_app_kit::NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(b.size.width, b.size.height),
                ));
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, _event: &objc2_app_kit::NSEvent) {
            let iv = self.ivars();
            set_context(iv.win);
            select_impl(iv.id);
        }
    }
}
struct RowIvars {
    win: u64,
    id: u64,
}
unsafe impl objc2::runtime::NSObjectProtocol for ScriptRow {}

// ---- 根视图：尺寸变化即幂等重排（宽度/高度都走这里）----

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RootIvars]
    pub struct ScriptsRoot;

    impl ScriptsRoot {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool { Bool::YES }

        #[unsafe(method(setFrameSize:))]
        unsafe fn set_frame_size(&self, size: NSSize) {
            let _: () = msg_send![super(self), setFrameSize: size];
            let win = self.ivars().win;
            set_context(win);
            layout_impl();
        }
    }
}
pub struct RootIvars {
    win: u64,
}
unsafe impl objc2::runtime::NSObjectProtocol for ScriptsRoot {}

// ---- 构建 ----

fn label(mtm: MainThreadMarker, text: &str, frame: NSRect) -> Retained<NSTextField> {
    let f = NSTextField::new(mtm);
    f.setFrame(frame);
    f.setStringValue(&NSString::from_str(text));
    f.setEditable(false);
    f.setSelectable(false);
    f.setBezeled(false);
    f.setDrawsBackground(false);
    f
}

pub fn build_content_for(mtm: MainThreadMarker, win: u64) -> Retained<NSView> {
    set_context(win);
    // 已有实例直接返回（重复创建会让已挂载视图 stale）
    if let Some(root) = with_cur(|p| p.root.borrow().clone()) {
        return root.into_super();
    }
    let p = cur_rc();
    unsafe {
        let root = ScriptsRoot::alloc(mtm).set_ivars(RootIvars { win });
        let root: Retained<ScriptsRoot> = msg_send![super(root), init];
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(480.0, 600.0)));

        let actions = ScriptsActions::alloc(mtm).set_ivars(ActionsIvars { win });
        let actions: Retained<ScriptsActions> = msg_send![super(actions), init];
        let target: &objc2::runtime::AnyObject =
            &*(Retained::as_ptr(&actions) as *const objc2::runtime::AnyObject);

        let mk_btn = |title: &str, action: objc2::runtime::Sel, tag: isize| -> Retained<NSButton> {
            let b = NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(target), Some(action), mtm);
            b.setTag(tag);
            b
        };
        let new_btn = mk_btn("新建", sel!(liteScriptNew:), TAG_NEW);
        let save_btn = mk_btn("保存", sel!(liteScriptSave:), TAG_SAVE);
        let delete_btn = mk_btn("删除", sel!(liteScriptDelete:), TAG_DELETE);
        root.addSubview(&new_btn);
        root.addSubview(&save_btn);
        root.addSubview(&delete_btn);

        // 模板下拉（pullsDown：标题项 + 三个模板）
        let tpl = NSPopUpButton::new(mtm);
        tpl.setPullsDown(true);
        tpl.addItemWithTitle(&NSString::from_str("插入模板"));
        for (name, _, _) in TEMPLATES {
            tpl.addItemWithTitle(&NSString::from_str(name));
        }
        tpl.setTarget(Some(target));
        tpl.setAction(Some(sel!(liteScriptTemplate:)));
        tpl.setTag(TAG_TPL);
        root.addSubview(&tpl);

        // 脚本列表（文档视图用翻转坐标，行从上往下排）
        let list_scroll = NSScrollView::new(mtm);
        list_scroll.setHasVerticalScroller(true);
        list_scroll.setBorderType(NSBorderType::BezelBorder);
        let doc = crate::shell::FlippedView::new(mtm);
        list_scroll.setDocumentView(Some(&doc));
        root.addSubview(&list_scroll);

        // 编辑器
        let name_field = NSTextField::new(mtm);
        name_field.setPlaceholderString(Some(&NSString::from_str("脚本名称")));
        let matches_field = NSTextField::new(mtm);
        matches_field.setPlaceholderString(Some(&NSString::from_str("*.example.com, example.com（逗号分隔）")));
        // 单行输入不自动换行（地址/规则类长文本截头露尾）
        for f in [&name_field, &matches_field] {
            if let Some(cell) = f.cell() {
                cell.setWraps(false);
                cell.setUsesSingleLineMode(true);
                cell.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingHead);
            }
        }
        root.addSubview(&name_field);
        root.addSubview(&matches_field);

        let run_popup = NSPopUpButton::new(mtm);
        run_popup.addItemWithTitle(&NSString::from_str("文档加载后"));
        run_popup.addItemWithTitle(&NSString::from_str("文档加载前"));
        run_popup.setTag(TAG_RUN);
        root.addSubview(&run_popup);

        let code_scroll = NSScrollView::new(mtm);
        code_scroll.setHasVerticalScroller(true);
        code_scroll.setBorderType(NSBorderType::BezelBorder);
        let tv = NSTextView::initWithFrame(
            NSTextView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 200.0)),
        );
        tv.setRichText(false);
        tv.setFont(NSFont::userFixedPitchFontOfSize(12.0).as_deref());
        let _: () = msg_send![&*tv, setVerticallyResizable: true];
        let _: () = msg_send![&*tv, setHorizontallyResizable: false];
        let _: () = msg_send![&*tv, setAutomaticQuoteSubstitutionEnabled: false];
        let _: () = msg_send![&*tv, setAutomaticDashSubstitutionEnabled: false];
        if let Some(tc) = tv.textContainer() {
            let _: () = msg_send![&*tc, setWidthTracksTextView: true];
        }
        code_scroll.setDocumentView(Some(&tv));
        root.addSubview(&code_scroll);

        let hint = label(mtm, "保存后对下一次导航生效，已打开的页面刷新后立即生效。\n脚本明文存于配置目录 scripts/，可用外部编辑器修改。", NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, HINT_H)));
        hint.setFont(Some(&*NSFont::systemFontOfSize(11.0)));
        hint.setTextColor(Some(&*NSColor::secondaryLabelColor()));
        root.addSubview(&hint);

        *p.root.borrow_mut() = Some(root.clone());
        *p.list_scroll.borrow_mut() = Some(list_scroll);
        *p.list_doc.borrow_mut() = Some(doc);
        *p.name_field.borrow_mut() = Some(name_field);
        *p.matches_field.borrow_mut() = Some(matches_field);
        *p.run_popup.borrow_mut() = Some(run_popup);
        *p.code_view.borrow_mut() = Some(tv);
        *p.code_scroll.borrow_mut() = Some(code_scroll);
        *p.hint.borrow_mut() = Some(hint);
        *p.save_btn.borrow_mut() = Some(save_btn);
        *p.delete_btn.borrow_mut() = Some(delete_btn);
        *p.actions.borrow_mut() = Some(actions);
        // 模板按钮与行内复选框的 frame 在 layout/refresh 里摆
        layout_impl();
        root.into_super()
    }
}

// ---- 布局（幂等：任何尺寸变化重摆全部控件）----

fn layout_impl() {
    with_cur(|p| {
        let (Some(root), Some(list), Some(doc)) = (
            p.root.borrow().clone(),
            p.list_scroll.borrow().clone(),
            p.list_doc.borrow().clone(),
        ) else { return };
        let b = root.bounds();
        let w = b.size.width;
        let h = b.size.height;
        {
            // 顶部按钮条（按 tag 找，幂等）
            let mut x = PAD;
            for tag in [TAG_NEW, TAG_SAVE, TAG_DELETE] {
                if let Some(v) = root.viewWithTag(tag) {
                    v.setFrame(NSRect::new(NSPoint::new(x, 7.0), NSSize::new(BTN_W, BTN_H)));
                    x += BTN_W + 6.0;
                }
            }
            if let Some(v) = root.viewWithTag(TAG_TPL) {
                v.setFrame(NSRect::new(NSPoint::new(x, 7.0), NSSize::new(110.0, BTN_H)));
            }
            list.setFrame(NSRect::new(NSPoint::new(0.0, BAR_H), NSSize::new(w, LIST_H)));
            let vis = crate::drawer::visible_size(&list);
            let rows_h = (scripts_store().all().len() as f64 * ROW_H).max(vis.height);
            doc.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(vis.width, rows_h)));

            let ey = BAR_H + LIST_H + 10.0;
            let fx = PAD + LABEL_W + 4.0;
            let fw = (w - fx - PAD).max(80.0);
            if let Some(f) = p.name_field.borrow().as_ref() {
                f.setFrame(NSRect::new(NSPoint::new(fx, ey), NSSize::new(fw, FIELD_H)));
            }
            if let Some(f) = p.matches_field.borrow().as_ref() {
                f.setFrame(NSRect::new(NSPoint::new(fx, ey + ROW_GAP), NSSize::new(fw, FIELD_H)));
            }
            if let Some(pop) = p.run_popup.borrow().as_ref() {
                pop.setFrame(NSRect::new(NSPoint::new(fx, ey + ROW_GAP * 2.0 - 2.0), NSSize::new(160.0, 26.0)));
            }
            let code_y = ey + ROW_GAP * 3.0;
            if let Some(cs) = p.code_scroll.borrow().as_ref() {
                let ch = (h - code_y - HINT_H - 8.0).max(60.0);
                cs.setFrame(NSRect::new(NSPoint::new(PAD, code_y), NSSize::new((w - PAD * 2.0).max(80.0), ch)));
            }
            if let Some(hint) = p.hint.borrow().as_ref() {
                hint.setFrame(NSRect::new(NSPoint::new(PAD, h - HINT_H), NSSize::new((w - PAD * 2.0).max(80.0), HINT_H)));
            }
            // 行宽跟着列表可视宽
            for v in doc.subviews().iter() {
                let mut f = v.frame();
                f.size.width = vis.width;
                v.setFrame(f);
            }
        }
        // 标签（名称/规则/时机/代码）按 tag 摆放
        layout_labels(&root, w, h);
    });
}

/// 编辑区四个小标签：用 tag 识别（9001..9004），幂等创建
fn layout_labels(root: &ScriptsRoot, w: f64, _h: f64) {
    let mtm = MainThreadMarker::new().unwrap();
    let ey = BAR_H + LIST_H + 10.0;
    let specs: [(isize, &str, f64); 4] = [
        (9001, "名称", ey + 3.0),
        (9002, "规则", ey + ROW_GAP + 3.0),
        (9003, "时机", ey + ROW_GAP * 2.0 + 1.0),
        (9004, "代码", ey + ROW_GAP * 3.0 - 20.0),
    ];
    {
        for (tag, text, y) in specs {
            let f: Retained<NSView> = match root.viewWithTag(tag) {
                Some(f) => f,
                None => {
                    let f = label(mtm, text, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(LABEL_W, 20.0)));
                    f.setTag(tag);
                    root.addSubview(&f);
                    f.into_super().into_super()
                }
            };
            f.setFrame(NSRect::new(NSPoint::new(PAD, y), NSSize::new(LABEL_W, 20.0)));
        }
        let _ = w;
    }
}

// ---- 列表刷新 ----

fn refresh_impl() {
    // 外部编辑器可能改过文件：每次打开抽屉重读
    scripts_store().load();
    rebuild_rows();
    update_buttons();
}

fn rebuild_rows() {
    with_cur(|p| {
        let (Some(doc), Some(list)) = (p.list_doc.borrow().clone(), p.list_scroll.borrow().clone()) else { return };
        let mtm = MainThreadMarker::new().unwrap();
        let win = ctx_win();
        unsafe {
            for v in doc.subviews().iter() {
                v.removeFromSuperview();
            }
            let scripts = scripts_store().all();
            let vis = crate::drawer::visible_size(&list);
            if scripts.is_empty() {
                let tip = label(mtm, "还没有脚本：点「新建」，或「插入模板」从挂机保活开始。", NSRect::new(NSPoint::new(PAD, 10.0), NSSize::new(vis.width - PAD * 2.0, 40.0)));
                tip.setFont(Some(&*NSFont::systemFontOfSize(12.0)));
                tip.setTextColor(Some(&*NSColor::secondaryLabelColor()));
                doc.addSubview(&tip);
            }
            let actions = p.actions.borrow().clone();
            for (i, s) in scripts.iter().enumerate() {
                let row = ScriptRow::alloc(mtm).set_ivars(RowIvars { win, id: s.id });
                let row: Retained<ScriptRow> = msg_send![super(row), init];
                row.setFrame(NSRect::new(NSPoint::new(0.0, i as f64 * ROW_H), NSSize::new(vis.width, ROW_H)));

                let check_target: Option<&objc2::runtime::AnyObject> = actions
                    .as_ref()
                    .map(|a| &*(Retained::as_ptr(a) as *const objc2::runtime::AnyObject));
                let check = NSButton::checkboxWithTitle_target_action(
                    &NSString::from_str(""),
                    check_target,
                    Some(sel!(liteScriptToggle:)),
                    mtm,
                );
                check.setFrame(NSRect::new(NSPoint::new(8.0, 7.0), NSSize::new(16.0, 16.0)));
                check.setState(if s.enabled { objc2_app_kit::NSControlStateValueOn } else { objc2_app_kit::NSControlStateValueOff });
                check.setTag(s.id as isize);
                row.addSubview(&check);

                let name = label(mtm, &s.name, NSRect::new(NSPoint::new(32.0, 5.0), NSSize::new((vis.width - 150.0).max(60.0), 20.0)));
                name.setFont(Some(&*NSFont::systemFontOfSize(12.0)));
                row.addSubview(&name);

                let summary = if s.matches.is_empty() {
                    "未设规则".to_string()
                } else {
                    format!("{} 条规则", s.matches.len())
                };
                let sum = label(mtm, &summary, NSRect::new(NSPoint::new(vis.width - 112.0, 6.0), NSSize::new(104.0, 18.0)));
                sum.setFont(Some(&*NSFont::systemFontOfSize(11.0)));
                sum.setTextColor(Some(&*NSColor::secondaryLabelColor()));
                sum.setAlignment(objc2_app_kit::NSTextAlignment::Right);
                row.addSubview(&sum);

                doc.addSubview(&row);
            }
            let rows_h = (scripts.len() as f64 * ROW_H).max(vis.height);
            doc.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(vis.width, rows_h)));
        }
    });
}

fn update_buttons() {
    with_cur(|p| {
        let has_sel = p.selected.get().is_some_and(|id| scripts_store().get(id).is_some());
        if let Some(b) = p.delete_btn.borrow().as_ref() {
            b.setEnabled(has_sel);
        }
    });
}

// ---- 编辑动作 ----

fn select_impl(id: u64) {
    let Some(s) = scripts_store().get(id) else { return };
    with_cur(|p| {
        p.selected.set(Some(id));
        if let Some(f) = p.name_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&s.name));
        }
        if let Some(f) = p.matches_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&s.matches.join(", ")));
        }
        if let Some(pop) = p.run_popup.borrow().as_ref() {
            pop.selectItemAtIndex(if s.run_at == RunAt::Start { 1 } else { 0 });
        }
        if let Some(tv) = p.code_view.borrow().as_ref() {
            tv.setString(&NSString::from_str(&s.code));
        }
    });
    redraw_rows();
    update_buttons();
}

fn redraw_rows() {
    with_cur(|p| {
        if let Some(doc) = p.list_doc.borrow().as_ref() {
            doc.setNeedsDisplay(true);
            for v in doc.subviews().iter() {
                v.setNeedsDisplay(true);
            }
        }
    });
}

fn new_impl() {
    with_cur(|p| {
        p.selected.set(None);
        if let Some(f) = p.name_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }
        if let Some(f) = p.matches_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }
        if let Some(pop) = p.run_popup.borrow().as_ref() {
            pop.selectItemAtIndex(0);
        }
        if let Some(tv) = p.code_view.borrow().as_ref() {
            tv.setString(&NSString::from_str(""));
        }
    });
    redraw_rows();
    update_buttons();
}

fn editor_values() -> (String, Vec<String>, String, RunAt) {
    with_cur(|p| {
        let name = p.name_field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default();
        let matches = p.matches_field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default();
        let code = p.code_view.borrow().as_ref().map(|tv| tv.string().to_string()).unwrap_or_default();
        let start = p.run_popup.borrow().as_ref().map(|pop| pop.indexOfSelectedItem() == 1).unwrap_or(false);
        (name, lite_core::whitelist::parse(&matches), code, if start { RunAt::Start } else { RunAt::End })
    })
}

fn save_impl() {
    let (name, matches, code, run_at) = editor_values();
    let mtm = MainThreadMarker::new().unwrap();
    if code.trim().is_empty() {
        let warn = objc2_app_kit::NSAlert::new(mtm);
        warn.setMessageText(&NSString::from_str("代码为空，没有保存"));
        warn.addButtonWithTitle(&NSString::from_str("好"));
        warn.runModal();
        return;
    }
    let name = if name.trim().is_empty() { "未命名脚本".to_string() } else { name };
    let store = scripts_store();
    let sel = with_cur(|p| p.selected.get());
    let id = match sel {
        Some(id) if store.get(id).is_some() => {
            store.update(id, &name, matches, &code, run_at);
            id
        }
        _ => store.add(&name, matches, &code, run_at),
    };
    with_cur(|p| p.selected.set(Some(id)));
    rebuild_rows();
    update_buttons();
    refresh_all_user_scripts();
}

fn delete_impl() {
    let sel = with_cur(|p| p.selected.get());
    let Some(id) = sel else { return };
    let Some(s) = scripts_store().get(id) else { return };
    let mtm = MainThreadMarker::new().unwrap();
    let alert = objc2_app_kit::NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&format!("删除脚本「{}」？", s.name)));
    alert.setInformativeText(&NSString::from_str("对应的 .js 文件也会从 scripts/ 文件夹删除。"));
    alert.addButtonWithTitle(&NSString::from_str("删除"));
    alert.addButtonWithTitle(&NSString::from_str("取消"));
    if alert.runModal() != 1000 {
        return;
    }
    remove_impl(id);
}

fn remove_impl(id: u64) {
    scripts_store().remove(id);
    new_impl();
    rebuild_rows();
    refresh_all_user_scripts();
}

fn toggle_impl(id: u64) {
    let Some(s) = scripts_store().get(id) else { return };
    scripts_store().set_enabled(id, !s.enabled);
    rebuild_rows();
    refresh_all_user_scripts();
}

fn template_impl(t: usize) {
    let (name, start, code) = TEMPLATES[t];
    with_cur(|p| {
        if let Some(f) = p.name_field.borrow().as_ref() {
            if f.stringValue().to_string().trim().is_empty() {
                f.setStringValue(&NSString::from_str(name));
            }
        }
        if let Some(pop) = p.run_popup.borrow().as_ref() {
            pop.selectItemAtIndex(if start { 1 } else { 0 });
        }
        if let Some(tv) = p.code_view.borrow().as_ref() {
            tv.setString(&NSString::from_str(code));
        }
    });
}

// ---- 公开入口（壳调用）----

pub fn refresh_for(win: u64) { set_context(win); refresh_impl(); }
pub fn relayout_width_for(win: u64) { set_context(win); layout_impl(); }

// ---- 自检接口 ----

#[allow(dead_code)]
pub fn debug_row_count(win: u64) -> usize {
    set_context(win);
    with_cur(|p| {
        p.list_doc.borrow().as_ref().map(|doc| {
            doc.subviews().iter().filter(|v| unsafe {
                let is: Bool = msg_send![&*v, isKindOfClass: <ScriptRow as objc2::ClassType>::class()];
                is.as_bool()
            }).count()
        }).unwrap_or(0)
    })
}

#[allow(dead_code)]
pub fn debug_select(win: u64, id: u64) { set_context(win); select_impl(id); }

#[allow(dead_code)]
pub fn debug_selected(win: u64) -> Option<u64> { set_context(win); with_cur(|p| p.selected.get()) }

#[allow(dead_code)]
pub fn debug_fill(win: u64, name: &str, matches: &str, code: &str, start: bool) {
    set_context(win);
    with_cur(|p| {
        if let Some(f) = p.name_field.borrow().as_ref() { f.setStringValue(&NSString::from_str(name)); }
        if let Some(f) = p.matches_field.borrow().as_ref() { f.setStringValue(&NSString::from_str(matches)); }
        if let Some(pop) = p.run_popup.borrow().as_ref() { pop.selectItemAtIndex(if start { 1 } else { 0 }); }
        if let Some(tv) = p.code_view.borrow().as_ref() { tv.setString(&NSString::from_str(code)); }
    });
}

#[allow(dead_code)]
pub fn debug_save(win: u64) { set_context(win); save_impl(); }

#[allow(dead_code)]
pub fn debug_new(win: u64) { set_context(win); new_impl(); }

#[allow(dead_code)]
pub fn debug_remove(win: u64, id: u64) { set_context(win); remove_impl(id); }

#[allow(dead_code)]
pub fn debug_template(win: u64, t: usize) { set_context(win); template_impl(t); }