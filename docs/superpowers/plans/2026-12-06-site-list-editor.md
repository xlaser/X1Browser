# 站点列表编辑框（系统标签栏，1～5 行自适应）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把设置页的「兼容站点」「清理白名单」换成系统标签栏编辑框：1 行起步、长到 5 行、更多在框内滚动，录入自动规范化，保存格式不变。

**Architecture:** 录入规则和「最多 5 行」放进 `lite-core::site_list`（各平台共用）。macOS 壳新增 `site_list_editor.rs`：无边框的 `NSTokenField` 当文档视图放进 `NSScrollView`，叠在一个提供边框的系统输入框上，最上面一层画聚焦光环。`settings.rs` 把两个字段换成这个控件，并新增「按基准绝对重算」的纵向重排。

**Tech Stack:** Rust 2021、objc2 0.6.5、objc2-app-kit 0.3.2、objc2-foundation 0.3.2、AppKit。

## Global Constraints

- 设计文档：`docs/superpowers/specs/2026-12-06-site-list-editor-design.md`。
- 构建零警告；不对整个工作区运行 rustfmt，只对新文件用 `rustfmt --config skip_children=true --edition 2021`。
- 单测只放纯函数（跑在非主线程）；需要视图的验证写进 `examples/*_selftest.rs`，全部不上屏。
- 自检不得显示任何窗口；需要窗口的模拟放进从不 `orderFront` 的窗口里。
- **不提交 git**：提交由用户决定。计划里的「提交」步骤一律不执行，只勾选完成。
- 工作区已有大量未提交改动（站点图标功能），必须保留；编译报错先甄别归属。
- 新 example 要带与其它自检相同的 `#[path]` 模块列表；本计划不改 Cargo.lock（只加 feature，不加依赖）。
- 注释和命名照抄项目风格（中文注释、`///` 文档注释、行宽约 100）。
- edition 2021：`if let Some(x) = cell.borrow().clone() {…}` 的临时借用活到块尾，回调里别重入借用。
- 自检不得写用户的真实偏好文件：需要落盘的自检把 `HOME` 指到临时目录。

## 文件结构

| 文件 | 职责 | 动作 |
|---|---|---|
| `crates/lite-core/src/site_list.rs` | 录入规则（纯函数）+ `MAX_ROWS` | 新建 |
| `crates/lite-core/src/lib.rs` | 导出 `site_list` | 修改 |
| `crates/shell-macos/src/site_list_editor.rs` | 编辑框控件（视图层） | 新建 |
| `crates/shell-macos/src/settings.rs` | 两个字段换控件；纵向重排；读写 | 修改 |
| `crates/shell-macos/Cargo.toml` | 加 `NSTokenField`、`NSTokenFieldCell`、`NSCharacterSet` feature | 修改 |
| `crates/shell-macos/src/main.rs` 与全部 `examples/*.rs` | 声明 `site_list_editor` 模块 | 修改 |
| `crates/shell-macos/examples/settings_selftest.rs` | 控件与布局自检 | 修改 |
| `crates/shell-macos/examples/ua_site_selftest.rs` | 保存 → 重新打开的往返 | 修改 |

---

### Task 1: 录入规则 `lite_core::site_list`

**Files:**
- Create: `crates/lite-core/src/site_list.rs`
- Modify: `crates/lite-core/src/lib.rs`

**Interfaces:**
- Produces: `pub const MAX_ROWS: usize = 5;`、`pub fn parse_input(text: &str) -> Vec<String>`

- [x] **Step 1: 写失败的测试**（新建 `site_list.rs`：模块注释、`MAX_ROWS`、空的桩、测试）

<!-- file: crates/lite-core/src/site_list.rs -->
```rust
//! 站点列表的录入规则（各平台共用）：设置页的「兼容站点」「清理白名单」编辑框都经过这里。
//!
//! 用户输入的文字 → 规范的站点列表：
//! - 中文标点 `，`、`；`、`、` 和空白、`,`、`;` 都是分隔符；
//! - 可以直接粘贴网址：只留主机名（小写，去掉协议、路径、端口、帐号信息，以及 `?`、`#` 之后的部分）；
//! - 保留开头的 `*.`（通配子域名）；
//! - 不像主机名的丢掉；已有的不重复，保留首次出现的顺序。

use crate::whitelist;

/// 编辑框最多显示的行数，再多就在框内滚动
pub const MAX_ROWS: usize = 5;

/// 用户输入的文字 → 规范的站点列表（去重，保留首次出现的顺序）
pub fn parse_input(_text: &str) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_punctuation_works_as_a_separator() {
        assert_eq!(
            parse_input("a.com b.com,c.com;d.com，e.com；f.com、g.com\nh.com"),
            ["a.com", "b.com", "c.com", "d.com", "e.com", "f.com", "g.com", "h.com"]
        );
    }

    #[test]
    fn pasted_urls_keep_only_the_host() {
        assert_eq!(parse_input("https://AtCoder.jp/contests?lang=ja"), ["atcoder.jp"]);
        assert_eq!(parse_input("example.com:8080/x"), ["example.com"]);
        assert_eq!(parse_input("Example.COM#top"), ["example.com"]);
        assert_eq!(parse_input("example.com?lang=ja"), ["example.com"]);
    }

    #[test]
    fn credentials_are_dropped_from_urls() {
        assert_eq!(parse_input("https://user:pass@example.com/"), ["example.com"]);
    }

    #[test]
    fn wildcard_prefix_is_kept() {
        assert_eq!(parse_input("*.163.com"), ["*.163.com"]);
    }

    #[test]
    fn text_that_is_not_a_host_is_dropped() {
        assert!(parse_input("不是域名 a@b.com bar!").is_empty());
        assert!(parse_input("* *. .").is_empty());
        assert!(parse_input("   ").is_empty());
    }

    #[test]
    fn duplicates_keep_the_first_occurrence_and_order() {
        assert_eq!(parse_input("b.com a.com B.com"), ["b.com", "a.com"]);
    }

    #[test]
    fn saved_text_reads_back_as_the_same_list() {
        let list = parse_input("AtCoder.jp, *.163.com; https://github.com/x");
        assert_eq!(whitelist::parse(&list.join(" ")), list);
    }
}
```

- [x] **Step 2: 导出模块并跑测试，确认失败**

在 `crates/lite-core/src/lib.rs` 的 `pub mod secure;` 之后加一行 `pub mod site_list;`，然后：

Run: `cargo test -p lite-core site_list`
Expected: 5 个 FAIL（分隔符、粘贴网址、帐号信息、通配、去重），2 个 PASS（不像域名的、空列表往返）

- [x] **Step 3: 最小实现**（把桩换成下面的实现，放在 `MAX_ROWS` 与 `#[cfg(test)]` 之间）

```rust
/// 用户输入的文字 → 规范的站点列表（去重，保留首次出现的顺序）
pub fn parse_input(text: &str) -> Vec<String> {
    let text: String = text
        .chars()
        .map(|c| if matches!(c, '，' | '；' | '、') { ' ' } else { c })
        .collect();
    let mut out: Vec<String> = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let Some(site) = clean(raw) else { continue };
        if !out.contains(&site) {
            out.push(site);
        }
    }
    out
}

/// 一段输入 → 规范的站点；不像主机名的返回 `None`
fn clean(raw: &str) -> Option<String> {
    // 只要 `?`、`#` 之前的部分
    let head = raw.split(['?', '#']).next().unwrap_or("").trim();
    // 带协议的网址：去掉 `://` 与最后一个 `@` 之间的帐号信息
    let stripped = match head.find("://") {
        Some(i) => match head[i + 3..].rfind('@') {
            Some(at) => format!("{}{}", &head[..i + 3], &head[i + 3 + at + 1..]),
            None => head.to_string(),
        },
        None => head.to_string(),
    };
    let site = whitelist::parse(&stripped).into_iter().next()?;
    let bare = site.strip_prefix("*.").unwrap_or(&site);
    let looks_like_host = !bare.is_empty()
        && bare
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    looks_like_host.then_some(site)
}

```

- [x] **Step 4: 跑测试，确认通过**

Run: `cargo test -p lite-core site_list`
Expected: 7 个 PASS，零警告

- [x] **Step 5: 格式化新文件**

Run: `rustfmt --config skip_children=true --edition 2021 crates/lite-core/src/site_list.rs`
Expected: 无输出

---

### Task 2: 卡片叠放的纯函数 `stack_cards`

**Files:**
- Modify: `crates/shell-macos/src/settings.rs`（常量区之后、文件末尾）

**Interfaces:**
- Produces: `const FORM_TOP: f64`、`const CARD_GAP: f64`、`const FORM_BOTTOM: f64`、
  `fn stack_cards(base_heights: &[f64], deltas: &[f64], gaps: &[f64]) -> (Vec<f64>, f64)`

- [x] **Step 1: 写失败的测试**（文件末尾追加）

```rust

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_stack_below_each_other_with_their_gaps() {
        let gaps = [CARD_GAP, CARD_GAP, FORM_BOTTOM];
        let (ys, h) = stack_cards(&[100.0, 80.0, 50.0], &[0.0; 3], &gaps);
        assert_eq!(ys, vec![16.0, 128.0, 220.0]);
        assert_eq!(h, 274.0);
    }

    #[test]
    fn taller_cards_push_the_rest_down() {
        let gaps = [CARD_GAP, CARD_GAP, FORM_BOTTOM];
        let (ys, h) = stack_cards(&[100.0, 80.0, 50.0], &[64.0, 0.0, 32.0], &gaps);
        assert_eq!(ys, vec![16.0, 192.0, 284.0]);
        assert_eq!(h, 370.0);
    }

    #[test]
    fn no_cards_leaves_only_the_top_margin() {
        assert_eq!(stack_cards(&[], &[], &[]), (Vec::new(), FORM_TOP));
    }
}
```

- [x] **Step 2: 跑测试，确认失败**

Run: `cargo test -p shell-macos --bins settings::tests`
Expected: 编译失败（`stack_cards` 等未定义）

- [x] **Step 3: 最小实现**（放在 `TAG_FLEX` 常量之后）

```rust
// 表单顶部留白、卡片之间的间距、最后一张卡片下方的留白
const FORM_TOP: f64 = 16.0;
const CARD_GAP: f64 = 12.0;
const FORM_BOTTOM: f64 = 4.0;

/// 纵向重排的纯计算：各卡片自上而下的位置，以及表单总高。
/// `deltas[i]` 是第 i 张卡片比基准高多少，`gaps[i]` 是第 i 张卡片下方留的空隙。
fn stack_cards(base_heights: &[f64], deltas: &[f64], gaps: &[f64]) -> (Vec<f64>, f64) {
    let mut y = FORM_TOP;
    let mut ys = Vec::with_capacity(base_heights.len());
    for ((h, d), gap) in base_heights.iter().zip(deltas).zip(gaps) {
        ys.push(y);
        y += h + d + gap;
    }
    (ys, y)
}
```

- [x] **Step 4: 跑测试，确认通过**

Run: `cargo test -p shell-macos --bins settings::tests`
Expected: 3 个 PASS

---

### Task 3: 编辑框控件 `SiteListEditor`

**Files:**
- Create: `crates/shell-macos/src/site_list_editor.rs`
- Modify: `crates/shell-macos/Cargo.toml`、`crates/shell-macos/src/main.rs`、全部 `examples/*.rs`
- Test: `crates/shell-macos/examples/settings_selftest.rs`

**Interfaces:**
- Consumes: `lite_core::site_list::{MAX_ROWS, parse_input}`（Task 1）
- Produces:
  - `SiteListEditor::new(mtm: MainThreadMarker) -> Retained<Self>`
  - `set_value(&self, tokens: &[String])`、`value(&self) -> Vec<String>`
  - `fit(&self) -> f64`、`set_height(&self, h: f64) -> bool`、`set_on_change(&self, Box<dyn Fn()>)`
  - 自检用：`token_field(&self) -> &NSTokenField`、`scroll_view(&self) -> &NSScrollView`、
    `content_height(&self) -> f64`、`scroll_y(&self) -> f64`、`clip_width(&self) -> f64`、`is_editing(&self) -> bool`

- [x] **Step 1: 加 feature**（`crates/shell-macos/Cargo.toml`）

`objc2-foundation` 的 features 里加 `"NSCharacterSet"`；`objc2-app-kit` 的 features 里加
`"NSTokenField"`、`"NSTokenFieldCell"`（放在已有的 `"NSTextFieldCell"` 旁边）。

- [x] **Step 2: 写失败的自检**（见 Task 5 的 Step 1：先加断言，此时 `debug_site_editor` 不存在，编译失败）

- [x] **Step 3: 实现控件**（整文件由下面的代码生成）

<!-- file: crates/shell-macos/src/site_list_editor.rs -->
```rust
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
    NSBezierPath, NSBorderType, NSColor, NSControlTextEditingDelegate, NSFocusRingType, NSScrollView,
    NSTextField, NSTextFieldDelegate, NSText, NSTokenField, NSTokenFieldDelegate, NSView,
};
use objc2_foundation::{
    NSArray, NSCharacterSet, NSNotification, NSNotificationCenter, NSPoint, NSRange, NSRect, NSSize,
    NSString,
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
            c.cellSizeForBounds(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, 10000.0)))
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
    let Some(editor) = field.currentEditor() else { return };
    let Some(rect) = caret_row_rect(&editor, field) else { return };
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
            msg_send![super(RingOverlay::alloc(mtm).set_ivars(RingOverlayIvars {
                focused: Cell::new(false),
            })), init]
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
            field.setTokenizingCharacterSet(Some(&NSCharacterSet::characterSetWithCharactersInString(
                &NSString::from_str(" ,;，；、\t\r\n"),
            )));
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

    /// 当前的站点列表（顺序即显示顺序）
    pub fn value(&self) -> Vec<String> {
        let Some(obj) = self.ivars().field.objectValue() else { return Vec::new() };
        let Ok(arr) = Retained::downcast::<NSArray<AnyObject>>(obj) else { return Vec::new() };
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
            self.ivars()
                .field
                .setObjectValue(Some(&NSArray::from_slice(&objs.iter().map(|s| &**s).collect::<Vec<_>>())));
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

    #[allow(dead_code)]    /// 自检用：标签栏本体（把光标放进去、模拟输入）
    pub fn token_field(&self) -> &NSTokenField {
        &self.ivars().field
    }

    #[allow(dead_code)]    /// 自检用：滚动视图（切换滚动条样式）
    pub fn scroll_view(&self) -> &NSScrollView {
        &self.ivars().scroll
    }

    #[allow(dead_code)]    /// 自检用：标签排满时的高度；大于编辑框高度就说明可以滚动
    pub fn content_height(&self) -> f64 {
        self.ivars().field.frame().size.height
    }

    #[allow(dead_code)]    /// 自检用：可视区已经向下滚了多少
    pub fn scroll_y(&self) -> f64 {
        self.ivars().scroll.contentView().bounds().origin.y
    }

    #[allow(dead_code)]    /// 自检用：可视宽度（常驻滚动条会占掉一截）
    pub fn clip_width(&self) -> f64 {
        self.ivars().scroll.contentView().bounds().size.width
    }

    #[allow(dead_code)]    /// 自检用：是否处在编辑状态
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
```

- [x] **Step 4: 模块声明**：`crates/shell-macos/src/main.rs` 在 `mod settings;` 之后加

```rust
#[cfg(target_os = "macos")]
mod site_list_editor;
```

全部 `crates/shell-macos/examples/*.rs` 在 `mod settings;` 之后加

```rust
#[path = "../src/site_list_editor.rs"]
mod site_list_editor;
```

- [x] **Step 5: 格式化新文件**

Run: `rustfmt --config skip_children=true --edition 2021 crates/shell-macos/src/site_list_editor.rs`

- [x] **Step 6: 编译**

Run: `cargo build -p shell-macos --bins --examples`
Expected: 成功、零警告（此时 Task 4 还没做，`site_list_editor` 模块未被使用，example 里有 `#![allow(dead_code)]`）

---

### Task 4: 接入设置页

**Files:**
- Modify: `crates/shell-macos/src/settings.rs`

**Interfaces:**
- Consumes: `SiteListEditor`（Task 3）、`stack_cards`（Task 2）
- Produces: `pub fn relayout_form()`、`pub fn debug_site_editor(n: usize) -> Option<Retained<SiteListEditor>>`

- [x] **Step 1: 导入与字段类型**

导入改成：

```rust
use crate::shell::{installed_browsers, total_mem_bytes, with_shell};
use crate::site_list_editor::SiteListEditor;
use lite_core::ua::Preset;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
```

`use std::cell::RefCell;` 改成 `use std::cell::{Cell, RefCell};`

`SettingsWindow` 里两个字段：

```rust
    /// 清理白名单（站点列表；保存成空格分隔）
    whitelist: Retained<SiteListEditor>,
```

```rust
    /// 使用系统 WebView 标识的兼容站点（站点列表；保存成空格分隔）
    ua_sites: Retained<SiteListEditor>,
```

- [x] **Step 2: 卡片记住基准**（`SettingsGroup`）

```rust
/// 设置分组卡片：浅灰圆角底 + 细边框（圆角 8，保持收敛）。
/// 记着「站点列表编辑框 1 行高时」各个子视图的位置和卡片高度，作为纵向重排的基准。
pub struct SettingsGroupIvars {
    base: RefCell<Vec<NSRect>>,
    base_h: Cell<f64>,
}
```

`define_class!` 里 `#[unsafe(super(NSView))]` 之后加 `#[ivars = SettingsGroupIvars]`；
`SettingsGroup::new` 改成：

```rust
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = SettingsGroup::alloc(mtm).set_ivars(SettingsGroupIvars {
            base: RefCell::new(Vec::new()),
            base_h: Cell::new(0.0),
        });
        unsafe { msg_send![super(this), init] }
    }
```

在 `impl SettingsGroup` 之前加：

```rust
fn as_group(card: &NSView) -> Retained<SettingsGroup> {
    Retained::downcast::<SettingsGroup>(unsafe {
        Retained::retain(card as *const NSView as *mut NSView).unwrap()
    })
    .unwrap()
}
```

- [x] **Step 3: 两处布局**（`build()`）

「浏览器标识」卡片里，从 `card_label(mtm, &g, "兼容站点", y);` 到 `g.addSubview(&ua_note);` 替换成：

```rust
        // 兼容站点：小标题单独一行，下面是占满卡片宽度的站点列表（系统标签栏）。
        // 编辑框的高度随条目数变化（见 reflow_vertical），这里按 1 行（24）排基准。
        let ua_label = label_wide(mtm, "兼容站点", CARD_PAD, y, 372.0);
        ua_label.setTag(TAG_WIDE);
        g.addSubview(&ua_label);
        y += 26.0;
        let ua_sites = SiteListEditor::new(mtm);
        ua_sites.setFrame(NSRect::new(
            NSPoint::new(CARD_PAD, y),
            NSSize::new(372.0, 24.0),
        ));
        g.addSubview(&ua_sites);
        y += 24.0 + 8.0;
```

「隐私与性能」卡片里，从 `card_label(mtm, &g, "清理白名单", y);` 到 `g.addSubview(&whitelist);` 替换成：

```rust
        // 清理白名单：小标题单独一行，下面是占满卡片宽度的站点列表（同「兼容站点」）
        let wl_label = label_wide(mtm, "清理白名单", CARD_PAD, y, 372.0);
        wl_label.setTag(TAG_WIDE);
        g.addSubview(&wl_label);
        y += 26.0;
        let whitelist = SiteListEditor::new(mtm);
        whitelist.setFrame(NSRect::new(
            NSPoint::new(CARD_PAD, y),
            NSSize::new(372.0, 24.0),
        ));
        g.addSubview(&whitelist);
        y += 24.0 + 8.0;
```

两处后面的说明文字（`ua_note` / `wl_note`）不动，仍然是 `y += 38.0;`。

`let mut outer = 16.0;` → `let mut outer = FORM_TOP;`；四处 `outer += h + 12.0;` → `outer += h + CARD_GAP;`；
最后一处 `outer += h + 4.0;` → `outer += h + FORM_BOTTOM;`

在 `form.setFrame(...)`（`build()` 末尾那次）之前加：

```rust
        // 记下纵向重排的基准（此时站点列表编辑框都是 1 行高），并接上高度变化回调
        for card in form.subviews().iter() {
            let group = as_group(&card);
            let iv = group.ivars();
            *iv.base.borrow_mut() = card.subviews().iter().map(|v| v.frame()).collect();
            iv.base_h.set(card.frame().size.height);
        }
        wire_editors(&form);

```

- [x] **Step 4: 重排**（替换 `layout_form`，并在其后加 `reflow_vertical`、`wire_editors`、`relayout_form`）

```rust
/// 按当前宽度重排表单：卡片铺满（左右各 20），控件按 tag 对齐，最后做纵向重排。
/// 所有坐标都是绝对重算，重复调用结果一致。
fn layout_form(form: &NSView, width: f64) {
    let f = form.frame();
    if (f.size.width - width).abs() > 0.5 {
        form.setFrame(NSRect::new(f.origin, NSSize::new(width, f.size.height)));
    }
    let card_w = (width - CARD_X * 2.0).max(200.0);
    for card in form.subviews().iter() {
        let cf = card.frame();
        card.setFrame(NSRect::new(
            NSPoint::new(CARD_X, cf.origin.y),
            NSSize::new(card_w, cf.size.height),
        ));
        for v in card.subviews().iter() {
            // 站点列表编辑框不是 NSControl（没有 tag）：小标题下面占满一整行，高度由纵向重排定
            if Retained::downcast::<SiteListEditor>(v.clone()).is_ok() {
                let vf = v.frame();
                v.setFrame(NSRect::new(
                    NSPoint::new(CARD_PAD, vf.origin.y),
                    NSSize::new((card_w - CARD_PAD * 2.0).max(40.0), vf.size.height),
                ));
                continue;
            }
            let mut vf = v.frame();
            match v.tag() {
                TAG_FILL => {
                    vf.origin.x = CARD_CTRL_X;
                    vf.size.width = (card_w - CARD_CTRL_X - CARD_PAD).max(40.0);
                }
                TAG_RIGHT => {
                    vf.origin.x = card_w - CARD_PAD - vf.size.width;
                }
                TAG_WIDE => {
                    vf.size.width = (card_w - vf.origin.x - CARD_PAD).max(40.0);
                }
                TAG_FLEX => {
                    vf.size.width = (card_w - CARD_CTRL_X - CARD_PAD - 86.0).max(40.0);
                }
                _ => continue,
            }
            v.setFrame(vf);
        }
    }
    reflow_vertical(form);
}

/// 纵向重排：站点列表编辑框按当前宽度定高，它下方的元素和后面的卡片按高度差整体移动。
/// 全部按构建时记下的基准绝对重算，反复调用、拉宽再拉窄都不会漂移。
/// 每张卡片最多一个编辑框。
fn reflow_vertical(form: &NSView) {
    let cards: Vec<Retained<NSView>> = form.subviews().iter().collect();
    let mut base_heights = Vec::with_capacity(cards.len());
    let mut deltas = Vec::with_capacity(cards.len());
    for card in &cards {
        let group = as_group(card);
        let iv = group.ivars();
        let base = iv.base.borrow().clone();
        let subs: Vec<Retained<NSView>> = card.subviews().iter().collect();
        let mut delta = 0.0;
        for (j, v) in subs.iter().enumerate() {
            let Ok(editor) = Retained::downcast::<SiteListEditor>(v.clone()) else { continue };
            editor.set_height(editor.fit());
            delta = v.frame().size.height - base[j].size.height;
            // 同一张卡片里，编辑框下方的元素 = 基准位置 + 高度差（每次都重算，缩回时才归位）。
            // 只改 y：宽度已由横向重排定好
            let editor_y = base[j].origin.y;
            for (k, s) in subs.iter().enumerate() {
                if base[k].origin.y > editor_y + 0.5 {
                    let mut f = s.frame();
                    f.origin.y = base[k].origin.y + delta;
                    s.setFrame(f);
                }
            }
            break;
        }
        base_heights.push(iv.base_h.get());
        deltas.push(delta);
    }
    let gaps: Vec<f64> = (0..cards.len())
        .map(|i| if i + 1 < cards.len() { CARD_GAP } else { FORM_BOTTOM })
        .collect();
    let (ys, form_h) = stack_cards(&base_heights, &deltas, &gaps);
    let card_w = cards.first().map(|c| c.frame().size.width).unwrap_or(0.0);
    for (i, card) in cards.iter().enumerate() {
        card.setFrame(NSRect::new(
            NSPoint::new(CARD_X, ys[i]),
            NSSize::new(card_w, base_heights[i] + deltas[i]),
        ));
    }
    if (form.frame().size.height - form_h).abs() > 0.5 {
        form.setFrameSize(NSSize::new(form.frame().size.width, form_h));
    }
}
```

接在后面的两个函数：

```rust
/// 编辑框高度变化 → 整张表单重排。回调只持有表单的弱引用：不经过 SETTINGS，
/// 打开设置给编辑框赋值期间也不会重入借用。
fn wire_editors(form: &NSView) {
    for card in form.subviews().iter() {
        for v in card.subviews().iter() {
            let Ok(editor) = Retained::downcast::<SiteListEditor>(v.clone()) else { continue };
            let form = Weak::from(form);
            editor.set_on_change(Box::new(move || {
                if let Some(form) = form.load() {
                    layout_form(&form, form.frame().size.width);
                }
            }));
        }
    }
}

/// 按当前宽度把整张表单重排一遍（打开设置、给编辑框赋值之后调用）
pub fn relayout_form() {
    SETTINGS.with(|s| {
        if let Some(sw) = s.borrow().as_ref() {
            if let Some(form) = sw.scroll.documentView() {
                let width = form.frame().size.width;
                layout_form(&form, width);
            }
        }
    });
}
```

- [x] **Step 5: 读写**

`refresh_values()` 里：

```rust
        sw.ua_sites
            .setStringValue(&NSString::from_str(&prefs.ua_system_sites));
```

改成

```rust
        sw.ua_sites.set_value(&lite_core::whitelist::parse(&prefs.ua_system_sites));
```

```rust
        sw.whitelist.setStringValue(&NSString::from_str(&prefs.clear_whitelist));
```

改成

```rust
        sw.whitelist.set_value(&lite_core::whitelist::parse(&prefs.clear_whitelist));
```

函数末尾 `refresh_adblock_status();` 之后加 `relayout_form();`（在 `SETTINGS.with` 之外，
此时借用已释放）。

`save_and_close()` 里：

```rust
        let ua_sites = sw.ua_sites.stringValue().to_string();
        let ua_sites = ua_sites
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
```

改成

```rust
        let ua_sites = sw.ua_sites.value().join(" ");
```

```rust
                p.clear_whitelist = sw
                    .whitelist
                    .stringValue()
                    .to_string()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
```

改成

```rust
                p.clear_whitelist = sw.whitelist.value().join(" ");
```

- [x] **Step 6: 自检接口**（放在 `debug_form_height` 之后）

```rust
/// 自检用：第 n 个站点列表编辑框（按卡片顺序，从 0 数）
#[allow(dead_code)]
pub fn debug_site_editor(n: usize) -> Option<Retained<SiteListEditor>> {
    SETTINGS.with(|s| {
        let slot = s.borrow();
        let sw = slot.as_ref()?;
        let form = sw.scroll.documentView()?;
        let mut left = n;
        for card in form.subviews().iter() {
            for v in card.subviews().iter() {
                if let Ok(editor) = Retained::downcast::<SiteListEditor>(v.clone()) {
                    if left == 0 {
                        return Some(editor);
                    }
                    left -= 1;
                }
            }
        }
        None
    })
}
```

- [x] **Step 7: 编译**

Run: `cargo build -p shell-macos --bins --examples`
Expected: 成功、零警告

---

### Task 5: 自检

**Files:**
- Modify: `crates/shell-macos/examples/settings_selftest.rs`、`crates/shell-macos/examples/ua_site_selftest.rs`

- [x] **Step 1: 写失败的自检**（`settings_selftest.rs`）

导入改成：

```rust
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBackingStoreType, NSStandardKeyBindingResponding, NSTextField, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSRange, NSSize};
``

在 `fn main()` 之前加一个等滚动动画的小工具：

```rust
/// 让主线程跑一小会儿 run loop（滚动的通知与动画才会走完）
fn spin(secs: f64) {
    unsafe {
        let rl: Retained<objc2::runtime::AnyObject> =
            objc2::msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let date = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(secs);
        let _: () = objc2::msg_send![&*rl, runUntilDate: &*date];
    }
}
```

在「收藏栏两个开关」那段之后、`if ok {` 之前加（整段在 `unsafe { … }` 里：模拟输入要用到不安全的接口）：

```rust
        // ---- 站点列表编辑框：系统标签栏，1～5 行自适应，更多滚动 ----
        // 模拟输入需要字段编辑器，得有窗口；这个窗口从不显示
        unsafe {
            // 这一段的断言带说明：哪条不过直接打印出来
            macro_rules! chk {
                ($cond:expr, $what:expr) => {
                    if !$cond {
                        println!("❌ 站点列表：{}", $what);
                    }
                    ok &= $cond;
                };
            }
            // ---- 站点列表编辑框：系统标签栏，1～5 行自适应，更多滚动 ----
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0)),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window.setContentView(Some(&root));
            root.layoutSubtreeIfNeeded();

            let (Some(ua), Some(wl)) = (settings::debug_site_editor(0), settings::debug_site_editor(1)) else {
                println!("❌ 设置页里找不到两个站点列表编辑框");
                std::process::exit(1);
            };
            // 编辑框所在卡片里，以 `prefix` 开头的那行说明文字的 y（卡片坐标）
            let text_y = |e: &site_list_editor::SiteListEditor, prefix: &str| -> f64 {
                e.superview()
                    .and_then(|card| {
                        card.subviews()
                            .iter()
                            .filter_map(|v| Retained::downcast::<NSTextField>(v.clone()).ok())
                            .find(|f| f.stringValue().to_string().starts_with(prefix))
                            .map(|f| f.frame().origin.y)
                    })
                    .unwrap_or(f64::NAN)
            };
            let card = |n: usize| -> NSRect {
                ua.superview()
                    .and_then(|c| c.superview())
                    .map(|f| f.subviews().objectAtIndex(n).frame())
                    .unwrap_or(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)))
            };
            let has_title_above = |e: &site_list_editor::SiteListEditor, title: &str| -> bool {
                e.superview()
                    .and_then(|card| {
                        card.subviews()
                            .iter()
                            .filter_map(|v| Retained::downcast::<NSTextField>(v.clone()).ok())
                            .find(|f| f.stringValue().to_string() == title)
                            .map(|f| {
                                let (lf, ef) = (f.frame(), e.frame());
                                let gap = ef.origin.y - (lf.origin.y + lf.size.height);
                                (0.0..=6.0).contains(&gap) && (lf.origin.x - ef.origin.x).abs() < 0.5
                            })
                    })
                    .unwrap_or(false)
            };

            println!(
                "站点列表：兼容站点 {} 个、高 {}；清理白名单 {} 个、高 {}",
                ua.value().len(),
                ua.frame().size.height,
                wl.value().len(),
                wl.frame().size.height
            );
            // 初始：都是 1 行高；小标题在上一行、左缘对齐；编辑框占满卡片宽度
            chk!((ua.frame().size.height - 24.0).abs() < 0.5, "初始：兼容站点 1 行高");
            chk!((wl.frame().size.height - 24.0).abs() < 0.5, "初始：清理白名单 1 行高");
            chk!(has_title_above(&ua, "兼容站点") && has_title_above(&wl, "清理白名单"), "小标题在编辑框正上方、左缘对齐");
            for e in [&ua, &wl] {
                let f = e.frame();
                let right = e.superview().map(|c| c.bounds().size.width).unwrap_or(0.0)
                    - (f.origin.x + f.size.width);
                chk!((f.origin.x - 14.0).abs() < 0.5 && (right - 14.0).abs() < 0.5, "编辑框占满卡片宽度（左右各 14）");
            }
            // 拉宽抽屉：编辑框下方的说明文字宽度要跟着卡片（纵向重排不能把它们改回初始宽度）
            root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(700.0, 700.0)));
            let note_right = |e: &site_list_editor::SiteListEditor, prefix: &str| -> f64 {
                e.superview()
                    .and_then(|card| {
                        card.subviews()
                            .iter()
                            .filter_map(|v| Retained::downcast::<NSTextField>(v.clone()).ok())
                            .find(|f| f.stringValue().to_string().starts_with(prefix))
                            .map(|f| card.bounds().size.width - (f.frame().origin.x + f.frame().size.width))
                    })
                    .unwrap_or(f64::NAN)
            };
            let (r1, r2) = (note_right(&ua, "兼容站点自动"), note_right(&wl, "清空历史"));
            println!("拉宽到 700：两条说明的右缘边距 = {r1}、{r2}（应为 14）");
            chk!((r1 - 14.0).abs() < 0.5 && (r2 - 14.0).abs() < 0.5, "拉宽后编辑框下方的说明宽度跟着卡片");
            chk!((ua.frame().size.width - 632.0).abs() < 0.5, "拉宽后编辑框宽度 632");
            root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 700.0)));
            if let Some(path) = std::env::var_os("LITE_SETTINGS_PNG") {
                let _ = &path;
                write_png(&root, "/tmp/lite-settings-sitelist-1.png");
            }

            // 连续录入到超过 5 行：长到 5 行为止，内容高出可视区，可视区滚到光标行
            let (ua_note0, ad_y0, ua_card0) = (text_y(&ua, "兼容站点自动"), card(3).origin.y, card(2));
            assert!(window.makeFirstResponder(Some(ua.token_field())));
            let editor = ua.token_field().currentEditor().expect("进入编辑状态");
            // 程序化聚焦等同于全选；把光标放到末尾，相当于点在最后一个标签后面
            {
                let len = editor.string().length();
                let _: () = objc2::msg_send![&*editor, setSelectedRange: NSRange::new(len, 0)];
            }
            let mut last = ua.frame().size.height;
            for i in 0..12 {
                editor.insertText(&objc2_foundation::NSString::from_str(&format!(
                    "Site{i}.Example.com/Path "
                )));
                let h = ua.frame().size.height;
                chk!(h >= last - 0.5 && h <= 88.5, &format!("高度只增且不超过 5 行：第 {i} 个之后 {h}"));
                last = h;
            }
            // 已有的站点（大小写不同）不重复加
            editor.insertText(&objc2_foundation::NSString::from_str("site0.example.com "));
            spin(0.2);
            let v = ua.value();
            println!(
                "录入后：高 {}（内容 {}），可视区滚动 {}；{} 个标签；说明下移 {}，广告过滤卡片下移 {}",
                ua.frame().size.height,
                ua.content_height(),
                ua.scroll_y(),
                v.len(),
                text_y(&ua, "兼容站点自动") - ua_note0,
                card(3).origin.y - ad_y0
            );
            chk!((ua.frame().size.height - 88.0).abs() < 0.5, "录入超过 5 行后封顶在 88");
            chk!(ua.content_height() > 88.0 && ua.scroll_y() > 0.0, "内容高于可视区、可视区滚到光标行");
            chk!(ua.is_editing(), "编辑中有光环");
            // 粘贴的网址只留域名、转小写
            chk!(v.iter().all(|s| s == &s.to_lowercase() && !s.contains(['/', ':'])), "粘贴的网址只留域名并转小写");
            chk!(v.iter().filter(|s| *s == "site0.example.com").count() == 1, "已有的站点不重复加");
            // 编辑框下方的说明、后面的卡片同步下移 64（88 - 24）
            chk!((text_y(&ua, "兼容站点自动") - ua_note0 - 64.0).abs() < 0.5, "编辑框下方的说明下移 64");
            chk!((card(3).origin.y - ad_y0 - 64.0).abs() < 0.5, "后面的卡片下移 64");
            chk!((card(2).size.height - ua_card0.size.height - 64.0).abs() < 0.5, "所在卡片变高 64");
            if std::env::var_os("LITE_SETTINGS_PNG").is_some() {
                write_png(&root, "/tmp/lite-settings-sitelist-2.png");
            }

            // 光标挪到最前：滚回顶部
            {
                let _: () = objc2::msg_send![&*editor, setSelectedRange: NSRange::new(0, 0)];
            }
            spin(0.2);
            chk!(ua.scroll_y() == 0.0, "光标挪到最前后滚回顶部");

            // 结束编辑：光环消失
            window.makeFirstResponder(None);
            chk!(!ua.is_editing(), "结束编辑后光环消失");

            // 删到只剩 3 个短标签：缩回 1 行，下方内容回到原位
            ua.set_value(&["a.com".to_string(), "b.com".to_string(), "c.com".to_string()]);
            settings::relayout_form();
            chk!((ua.frame().size.height - 24.0).abs() < 0.5, "删到 3 个短标签后缩回 1 行");
            chk!((card(3).origin.y - ad_y0).abs() < 0.5 && (text_y(&ua, "兼容站点自动") - ua_note0).abs() < 0.5, "缩回后下方内容回到原位");

            // 系统设成常驻滚动条：可视宽度变窄，标签重新换行，高度仍然封顶在 5 行
            let many: Vec<String> = (0..14).map(|i| format!("site{i}.example.com")).collect();
            wl.set_value(&many);
            settings::relayout_form();
            let _: () = objc2::msg_send![wl.scroll_view(), setScrollerStyle: 0isize];
            settings::relayout_form();
            println!(
                "常驻滚动条：可视宽 {}，清理白名单高 {}（内容 {}）",
                wl.clip_width(),
                wl.frame().size.height,
                wl.content_height()
            );
            chk!(wl.clip_width() < 356.0, "常驻滚动条占掉宽度");
            chk!((wl.frame().size.height - 88.0).abs() < 0.5 && wl.content_height() > 88.0, "常驻滚动条下高度仍封顶、内容可滚动");
            let _: () = objc2::msg_send![wl.scroll_view(), setScrollerStyle: 1isize];
            settings::relayout_form();
        }
```

`write_png` 是把现有的出图代码抽成的小函数（放在 `spin` 之后）：

```rust
/// 把视图离屏渲染成 PNG（人工核对用）
fn write_png(view: &NSView, path: &str) {
    unsafe {
        let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(view.bounds()) else {
            return;
        };
        view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
        let props: Retained<objc2_foundation::NSDictionary<_, _>> = objc2_foundation::NSDictionary::new();
        if let Some(png) = rep.representationUsingType_properties(
            objc2_app_kit::NSBitmapImageFileType::PNG,
            &props,
        ) {
            let _ = png.writeToFile_atomically(&objc2_foundation::NSString::from_str(path), true);
            println!("预览图: {path}");
        }
    }
}
```

- [x] **Step 2: 跑自检，确认失败**

Run: `cargo run -p shell-macos --example settings_selftest`
Expected: 编译失败（`debug_site_editor` / `relayout_form` 不存在）

- [x] **Step 3: 实现 Task 3、Task 4 之后重跑**

Run: `cargo run -p shell-macos --example settings_selftest`
Expected: `✅ 设置页布局自检通过`，退出码 0

- [x] **Step 4: 保存 → 重新打开的往返**（`ua_site_selftest.rs`，已有临时 HOME 和 Shell；
在最终结果输出之前加）

```rust
        // ---- 设置页的站点列表：保存成空格分隔的列表，重新打开能读回 ----
        {
            settings::refresh_values();
            let e = settings::debug_site_editor(0).expect("设置页里没有站点列表编辑框");
            ok &= expect(e.value() == ["127.0.0.1", "atcoder.jp"], "打开设置时读出偏好里的站点");
            e.set_value(&["atcoder.jp".to_string(), "github.com".to_string(), "*.example.com".to_string()]);
            settings::save_and_close();
            let saved = sh.prefs.borrow().ua_system_sites.clone();
            ok &= expect(saved == "atcoder.jp github.com *.example.com", "保存为空格分隔的列表");
            settings::refresh_values();
            let e = settings::debug_site_editor(0).expect("设置页里没有站点列表编辑框");
            ok &= expect(
                e.value() == ["atcoder.jp", "github.com", "*.example.com"],
                "重新打开设置能读回",
            );
        }
```

Run: `cargo run -p shell-macos --example ua_site_selftest`
Expected: 原有断言全部通过，新增三项带 ✓

---

### Task 6: 全量回归

- [x] **Step 1: 单测**

Run: `cargo test --workspace --all-targets`
Expected: 全部通过，零警告

- [x] **Step 2: 不上屏自检**

Run: `bash /tmp/lite-selftest-runner/run.sh`
Expected: 全部 ✓、零警告（`popup_selftest` / `exit_selftest` 不跑）

- [x] **Step 3: release 构建零警告**

Run: `cargo build --release -p shell-macos --bins --examples`
Expected: 成功、零警告

- [x] **Step 4: 预览图**

Run: `LITE_SETTINGS_PNG=1 cargo run -p shell-macos --example settings_selftest`
Expected: 生成 `/tmp/lite-settings-sitelist-1.png`、`-2.png`，人工核对排版

- [x] **Step 5: 空白与格式**

Run: `git diff --check`
Expected: 无输出

- [x] **Step 6: 更新项目内文档**

计划文档勾选全部步骤；录入规则、保存边界与跨平台偏好以项目内的设计文档和本计划为准。
原计划另写的「更新用户目录下的记忆文件」不实施：本次没有写用户目录记忆的授权，因此不得把那一项宣称为已完成。

---

## 实施中与计划的出入

- `reflow_vertical` 是安全函数（计划里写成了 `unsafe fn`）：它内部没有不安全的调用。
- 自检用的访问器（`token_field` 等 6 个）在主程序里没人调用，加了 `#[allow(dead_code)]`，
  与项目里 `debug_*` 函数的写法一致。
- `settings_selftest.rs` 的新增段落整段包在 `unsafe { … }` 里（模拟输入要用到不安全的接口），
  导入里多了 `MainThreadOnly`；断言改成带说明的 `chk!` 宏，哪条不过会直接打印原因。
- 有 7 个自检用单行写法声明模块（`#[path = …] mod settings;`），补 `site_list_editor` 时两种写法都要处理。
- **实施中发现并修掉的两个问题**（都补了会失败的自检）：
  1. 纵向重排曾把编辑框下方的元素整个设回基准位置，连宽度也改回初始值——抽屉拉宽后说明文字不跟卡片。
     现在只改 y，宽度留给横向重排。
  2. 修上一条时一度加了「高度差为 0 就不动」的判断，结果从 5 行缩回 1 行时下方元素不归位。
     纵向重排必须每次都按「基准 + 高度差」重算。
- Task 1 的测试文件先放空桩跑出 5 个失败，再换成实现。
