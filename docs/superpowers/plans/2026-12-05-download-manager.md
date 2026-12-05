# macOS 下载管理器实现计划（下载按钮 + 列表 + 并发 + 进度 + 取消/续传）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给 macOS 壳加上 Chrome 式下载管理：工具栏常驻下载按钮、点开列表、多文件并发、进度、完成/中断项的打开/目录/取消/继续。

**Architecture:** 下载继续交给系统 WebKit（`WKDownload`）。纯逻辑放 `lite-core::download`（状态→按钮、文件名清洗、重名编号、大小/速度格式化），壳侧新增 `downloads`（记录与状态流转）和 `download_panel`（自绘按钮/列表 + 系统气泡）。进度沿用现有 0.3 秒轮询读 `WKDownload.progress`。

**Tech Stack:** Rust 2021、objc2 0.6 / objc2-app-kit 0.3 / objc2-foundation 0.3 / objc2-web-kit 0.3、AppKit 自绘（NSView + drawRect）、NSPopover、WKDownload。

## Global Constraints

- 设计依据：`docs/superpowers/specs/2026-12-04-download-manager-design.md`（已含 2026-12-05 探针实测结论）。
- macOS 最低 12.0（`platform/macos/make-app.sh` 的 `LSMinimumSystemVersion`）。
- 构建零警告（项目从 `c8d4775` 起保持零警告）。
- 不新增第三方依赖；只用已有 objc2 系列 crate（按需启用特性）。
- 下载记录只在内存，不落盘。
- 每步验证后再进下一步；**不自动 git commit**，全部完成后由用户确认再提交。
- 任何改动事件/窗口/输入路径后必须跑 `cargo run -p shell-macos --example event_selftest`。
- 下载/列表的自检必须不上屏、只连 127.0.0.1、不启动 GUI、不截图。

---

### Task 1: lite-core 下载纯逻辑

**Files:**
- Create: `crates/lite-core/src/download.rs`
- Modify: `crates/lite-core/src/lib.rs`（注册模块）

**Interfaces（后续任务依赖）:**
```rust
pub enum State { Pending, Active, Done, Halted { cancelled: bool, resumable: bool } }
pub enum Action { Open, ShowInFolder, Cancel, Resume, Remove }
pub fn actions(state: &State) -> &'static [Action]
pub fn sanitize_filename(name: &str) -> String            // 取最后一段、去控制字符、空→"download"
pub fn unique_path(dir: &Path, filename: &str, exists: impl Fn(&Path) -> bool) -> PathBuf  // 名(1).ext
pub fn format_size(bytes: u64) -> String                   // "12.3 MB"
pub fn format_speed(bps: u64) -> String                    // "2.1 MB/s"
pub fn progress_text(done: u64, total: Option<u64>) -> String // "45% · 12.3 MB / 27.0 MB" / "已下载 12.3 MB"
pub fn status_text(state: &State) -> &'static str          // "已中断" "已取消" "已完成" "正在连接…" 等
pub struct SpeedWindow { /* 最近 2 秒采样 */ }
impl SpeedWindow { pub fn new() -> Self; pub fn push(&mut self, at: Instant, bytes: u64); pub fn bps(&self) -> u64; pub fn reset(&mut self); }
```

- [ ] **Step 1: 写失败的测试**（`crates/lite-core/src/download.rs` 末尾 `#[cfg(test)]`）

```rust
#[test]
fn actions_follow_state() {
    use Action::*; use State::*;
    assert_eq!(actions(&Pending), &[Cancel]);
    assert_eq!(actions(&Active), &[Cancel]);
    assert_eq!(actions(&Done), &[Open, ShowInFolder, Remove]);
    assert_eq!(actions(&Halted { cancelled: true, resumable: true }), &[Resume, Cancel]);
    assert_eq!(actions(&Halted { cancelled: false, resumable: true }), &[Resume, Cancel]);
    assert_eq!(actions(&Halted { cancelled: false, resumable: false }), &[Cancel]);
}

#[test]
fn sanitize_and_unique() {
    assert_eq!(sanitize_filename("a/b/c.bin"), "c.bin");
    assert_eq!(sanitize_filename("bad:name\n"), "badname");
    assert_eq!(sanitize_filename(""), "download");
    let dir = Path::new("/d");
    let taken = ["/d/x.zip", "/d/x(1).zip"];
    let got = unique_path(dir, "x.zip", |p| taken.contains(&p.to_str().unwrap()));
    assert_eq!(got, Path::new("/d/x(2).zip"));
    assert_eq!(unique_path(dir, "y.zip", |_| false), Path::new("/d/y.zip"));
}

#[test]
fn sizes_and_progress() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(1024), "1.0 KB");
    assert_eq!(format_size(12_900_000), "12.3 MB");
    assert_eq!(format_speed(2_200_000), "2.2 MB/s");
    assert_eq!(progress_text(45, Some(100)), "45% · 45 B / 100 B");
    assert_eq!(progress_text(45, None), "已下载 45 B");
}

#[test]
fn speed_window_averages_recent_two_seconds() {
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let mut w = SpeedWindow::new();
    w.push(t0, 0);
    w.push(t0 + Duration::from_secs(1), 1_000_000);
    w.push(t0 + Duration::from_secs(2), 3_000_000);
    assert_eq!(w.bps(), 1_500_000);   // (3-0)MB / 2s
    w.push(t0 + Duration::from_secs(10), 4_000_000); // 旧采样被淘汰
    assert!(w.bps() > 0);
}
```

- [ ] **Step 2: 跑测试确认失败**：`cargo test -p lite-core download:: -- --test-threads=1` → 编译错误（函数不存在）
- [ ] **Step 3: 实现**（纯 Rust，无系统依赖；`format_size` 用 1024 进制、保留 1 位小数；`bps` 用窗口内首末采样的差值/时间差）
- [ ] **Step 4: 跑测试通过**：同上命令 → 全 PASS
- [ ] **Step 5: 全量核心测试**：`cargo test -p lite-core -- --test-threads=1` → 全 PASS

---

### Task 2: 下载管理器 `downloads.rs`

**Files:**
- Create: `crates/shell-macos/src/downloads.rs`
- Modify: `crates/shell-macos/src/main.rs`（`mod downloads;`）

**Interfaces:**
```rust
pub struct Manager { /* items: Vec<Rc<Item>> 新的在前; next_id; panel_queue: VecDeque<u64>; panel_busy: bool */ }
pub fn decide_destination(download: &WKDownload, response: &NSURLResponse, suggested: &NSString,
                          handler: &DynBlock<dyn Fn(*mut NSURL)>)
pub fn did_finish(download: &WKDownload)
pub fn did_fail(download: &WKDownload, error: &NSError, resume_data: Option<&NSData>)
pub fn poll() -> bool                       // 更新进度/速度；返回显示是否有变化
pub fn snapshot() -> Vec<Row>               // 给列表绘制（文件名/状态文字/进度/按钮集合/id）
pub fn has_active() -> bool
pub fn total_fraction() -> Option<f64>      // 进度环
pub fn cancel_item(id: u64); pub fn resume_item(id: u64);
pub fn open_item(id: u64); pub fn show_in_folder(id: u64); pub fn remove_item(id: u64);
```

`Item` 字段：`id, url, filename, dest: Option<PathBuf>, state: lite_core::download::State, received: u64, total: Option<u64>, download: Option<Retained<WKDownload>>, resume: Option<Retained<NSData>>, error: Option<String>, speed: SpeedWindow, dest_handler: Option<DynBlock<dyn Fn(*mut NSURL)>>, resume_base: u64`。

- [ ] **Step 1: 建骨架 + 线程局部 `MANAGER: RefCell<Option<Manager>>`**（与 `settings.rs` 的 `SETTINGS` 同模式）；实现 `decide_destination`：
  - 按 `download` 指针找已有项（续传后不会再来这里，仅防御）；否则登记新项（`sanitize_filename`、`total = expectedContentLength >= 0 时 Some`）。
  - 持有 `Retained<WKDownload>`（`Retained::retain(download as *const _ as *mut _).unwrap()`；用 `Retained::from_raw` 需匹配 `+1`，实现时按 objc2 0.6 的 `Retained::retain` 签名来写）。
  - `ask_download_path == true` → 入 `panel_queue`（保存 handler），`drain_panel_queue()`；否则 `unique_path(download_dir)` → `handler(url)`、状态 Active。
  - `drain_panel_queue`：`while !panel_busy && let Some(id) = pop_front()` → `panel_busy = true; NSSavePanel::runModal();` 处理结果（OK→Active+handler(url)；Cancel→移除记录+handler(nil)），`panel_busy = false`。
- [ ] **Step 2: 结束回调**
  - `did_finish`：按指针找项 → Done、`received = total.unwrap_or(received)`、释放 download/resume。
  - `did_fail`：按指针找项 → `error.code() == -999` 时视为取消（resumable = resume_data 存在）；否则 Halted{cancelled:false, resumable}；`error = localizedDescription`；记下 `received = download.progress().completedUnitCount()`；释放 download。若项已不在表里 → 忽略。
- [ ] **Step 3: 取消/续传/打开/移除**
  - `cancel_item`：Pending → 出队 + handler(nil) + 移除；Active → 状态先记 `cancelling`（用 `Halted{cancelled:true,resumable:resume.is_some()}` 的占位？改为：调 `download.cancel(Some(&block))`，block 里按指针找项设 Halted{cancelled:true,...} 并保存 resume；同时容忍稍后可能到的 did_fail（幂等：已 Halted 则只补 resume 数据）；Halted/Done → 移除。
  - `resume_item`：取 `resume`，用 `with_shell(|sh| sh.current_tab())` 的 webview 调 `resumeDownloadFromResumeData_completionHandler`；block 里 `download.setDelegate(shared_download_delegate())`、`item.download = retain(download)`、`item.state = Active`、`item.resume = None`、速度窗口 reset。找不到 webview → 状态栏提示。
  - `open_item`：`NSWorkspace::sharedWorkspace().openURL(file_url)`；失败 → `with_shell(|sh| sh.set_status(Some("⚠ 文件已不存在")))`。
  - `show_in_folder`：`activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]))`。
  - `remove_item`：只有 Done 可移除文件记录；Halted 的「取消」→ 先 `std::fs::remove_file(dest)`（半截文件）再移除记录。
- [ ] **Step 4: 轮询 `poll()`**
  - 对 Active 项：`p = download.progress()`；`done = p.completedUnitCount().max(0) as u64`、`total = if p.isIndeterminate() || p.totalUnitCount() <= 0 { None } else { Some(p.totalUnitCount() as u64) }`；变化才 `speed.push(Instant::now(), done)`；`actions`/`progress_text`/`status_text` 生成显示快照与上次比较，返回是否变化。
- [ ] **Step 5: 构建**：`cargo build -p shell-macos` → 零警告（`cargo build` 全 workspace 也要零警告）

---

### Task 3: delegate 接线 + `<a download>` 导航动作阶段

**Files:**
- Modify: `crates/shell-macos/src/delegates.rs`

**Interfaces:**
- `LiteDownloadDelegate::decide_destination` → `crate::downloads::decide_destination(...)`
- `did_finish` / `did_fail` → `crate::downloads::{did_finish,did_fail}`
- `LiteNavDelegate::decide_action`：`navigationAction.shouldPerformDownload()` 为真 → `WKNavigationActionPolicy::Download`，否则 Allow。
- 新增 `#[unsafe(method(webView:navigationAction:didBecomeDownload:))]`：`download.setDelegate(Some(&shared_download_delegate()))`。
- 去掉三条状态栏下载提示（开始/完成/失败）。

- [ ] **Step 1: 改 `LiteNavDelegate::decide_action` + 加 `navigationAction:didBecomeDownload:`**
- [ ] **Step 2: 改 `LiteDownloadDelegate` 三个方法为转调**
- [ ] **Step 3: 构建零警告**：`cargo build -p shell-macos`

---

### Task 4: 下载按钮 + 气泡 + 自绘列表 `download_panel.rs`

**Files:**
- Create: `crates/shell-macos/src/download_panel.rs`
- Modify: `crates/shell-macos/src/main.rs`（`mod download_panel;`）

**Interfaces:**
```rust
pub struct DownloadButton;                        // NSView 子类，32×28
impl DownloadButton { pub fn new(mtm) -> Retained<Self>; }
pub fn toggle(anchor: &NSView);                   // 开/关气泡
pub fn refresh();                                 // 记录变化后调用：更新气泡尺寸与重绘
pub fn close_if_open();
pub fn auto_close_after(seconds: f64);            // 预留（当前不用）
fn target_at(point: NSPoint, rows: &[Row], width: f64) -> Option<(u64, Action)>   // 纯函数，可测
fn row_actions_rect(row_idx: usize, action_idx: usize, count: usize, width: f64) -> NSRect
fn render(rows: &[Row], hover: Option<(u64, Action)>, hover_row: Option<usize>, bounds: NSRect)
```

绘制参数（与标签栏一致的风格）：行高 56，列表宽 380，左内边距 12，右侧按钮区宽 132、右对齐、按钮高 22、文字 12pt、间距 4；文件名 13pt 粗体深色；状态行 11pt 灰；进度条高 3、圆角 1.5、轨道 #E3E6EB、填充 systemBlue；hover 行底 #F3F4F6；hover 按钮文字 systemBlue + 浅底 #E8EBF0。

- [ ] **Step 1: 写命中测试（失败）**

```rust
#[test]
fn action_hit_test() {
    let rows = vec![Row { id: 1, ..done_row() }, Row { id: 2, ..done_row() }];
    // 第一行（y 0..56）右侧三个按钮，最右为「移除」
    let w = 380.0;
    assert_eq!(target_at(NSPoint::new(0.0, 10.0), &rows, w), None);          // 左侧空白
    let p = NSPoint::new(w - 8.0 - 20.0, 28.0);                              // 最右按钮中心
    assert_eq!(target_at(p, &rows, w), Some((1, Action::Remove)));
    assert_eq!(target_at(NSPoint::new(20.0, 60.0), &rows, w), None);         // 行间空隙
}
```

- [ ] **Step 2: 实现 `DownloadButton`**
  - `drawRect`：画 `arrow.down.to.line`（18pt 图标，居中）；`total_fraction()` 有值时在图标外画圆环（半径 15、线宽 2、从顶部顺时针）；hover 时 tint systemBlue，否则 labelColor。
  - `updateTrackingAreas`（`MouseEnteredAndExited|ActiveAlways|InVisibleRect`）+ `mouseDown` → `toggle(self)`；`resetCursorRects` → pointingHand。
- [ ] **Step 3: 实现列表视图 `ListView`**
  - `isFlipped = YES`；`drawRect` 填白（`CHROME_BG`）后调 `render(...)`。
  - `updateTrackingAreas`（加 `MouseMoved`）；`mouseMoved` → `target_at` 变化才重绘；`mouseExited` 清 hover；`mouseDown` → 命中 → 调 `downloads::{open,show,cancel,resume,remove}`，然后 `refresh()`。
  - 空列表：居中一行灰字「暂无下载记录」。
- [ ] **Step 4: 气泡**
  - 线程局部单例 `POPOVER: RefCell<Option<Retained<NSPopover>>>`。
  - `toggle`：已显示 → `performClose(None)`；否则建/复用 popover（`setBehavior(NSPopoverBehavior::Transient)`、`setAnimates(true)`），内容 = `NSViewController::new(mtm)` + `setView(list_view)`，高度 = `min(rows.len(),6)*56`（空态 44），`setContentSize`，`showRelativeToRect_ofView_preferredEdge(button.bounds(), button, NSRectEdge::MaxY)`。
  - `refresh`：气泡开着时更新 `setContentSize` + `setNeedsDisplay`。
  - 监听 `NSPopoverDidCloseNotification` 清「开着」标志（只需在不带通知的简单标志下工作；用 `setContentViewController` 重建即可）。
- [ ] **Step 5: 离屏渲染测试（ignored）**

```rust
#[ignore]
#[test]
fn render_preview_png() { /* 6 种状态 + hover，画 2 行到 760×224 的 2x 图，写 /tmp/lite-downloads-preview.png */ }
```
`cargo test -p shell-macos -- --ignored render_preview_png --nocapture` → 我用 Read 看图核对。

- [ ] **Step 6: 构建零警告**

---

### Task 5: 接线（工具栏、轮询、设置、特性、README）

**Files:**
- Modify: `crates/shell-macos/src/shell.rs`
- Modify: `crates/shell-macos/src/settings.rs`
- Modify: `crates/shell-macos/Cargo.toml`
- Modify: `README.md`

- [ ] **Step 1: Cargo.toml 特性**
  - `objc2-foundation` 加 `"NSProgress"`。
  - `objc2-app-kit` 加 `"NSPopover"`, `"NSViewController"`, `"NSScrollView"`, `"NSWorkspace"`。
- [ ] **Step 2: 工具栏**
  - `Shell` 加字段 `download: Retained<DownloadButton>`（作为 `Retained<NSView>` 存取）。
  - 位置：`star` 保持 `w-132`；下载按钮 `(w-96, ty, 32, 28)`；`gear` 改 `(w-60, ty)`；地址栏宽度不变。
  - 都不设 target（自绘按钮自己处理点击）。
- [ ] **Step 3: 轮询**
  - `poll_current()` 末尾：`if crate::downloads::poll() { crate::download_panel::refresh(); sh.download.setNeedsDisplay(true); }`（用 `with_shell` 拿到按钮；`poll` 无变化时什么都不做）。
  - 新下载开始时（`decide_destination`）状态栏提示「↓ 开始下载：文件名」。
- [ ] **Step 4: 设置窗口**
  - `SettingsWindow` 加 `ask_dl: Retained<NSButton>`；`show()` 用 `setState(if prefs.ask_download_path {1} else {0})`；`save_and_close()` 写回。
  - 布局：窗口高 420→460；「下载目录」保持 y=224；复选框「每次下载前询问保存位置」放 y=264 左对齐；「浏览器标识」264→304；说明文字 304→344；按钮 352→392。
- [ ] **Step 5: README**
  - `- 下载：NSSavePanel 保存对话框 + 完成提示` → `- 下载：工具栏下载按钮 + 列表（多文件并发、进度、打开/目录/取消/继续，支持断点续传）`。
- [ ] **Step 6: 构建零警告**：`cargo build`

---

### Task 6: 不上屏自检 `download_selftest`

**Files:**
- Create: `crates/shell-macos/examples/download_selftest.rs`

结构：`#[path = "../src/delegates.rs"] mod delegates;` 等（与 `close_tab_selftest.rs` 相同；注意 `downloads`/`download_panel` 也要包含）。

- [ ] **Step 1: 本地 HTTP 服务器（线程，127.0.0.1，随机端口）**
  - `/ok.bin` 256 KB，带 `ETag`/`Last-Modified`/`Accept-Ranges`/`Content-Length`；
  - `/slow.bin` 4 MB，每 64 KB 睡 40ms，支持 Range；
  - `/plain.txt`（text/plain，慢速）供 `<a download>`；
  - 在 `0600` 的临时目录写基准文件，供逐字节比对。
- [ ] **Step 2: 临时 HOME + 设置**
  - `std::env::set_var("HOME", tmp)`；构造 `Prefs { ask_download_path: false, download_dir: tmp/dl, ..Default::default() }` 并 `.save()`；`Shell::build(START_URL)`（**不上屏**）。
- [ ] **Step 3: 场景（每个场景独立 target 文件名，校验大小与内容）**
  1. 单文件完成：加载 `/ok.bin` → 泵 runloop 到 Done → 文件与基准逐字节一致；过程中至少一次 `0 < done < total`。
  2. 并发：同时加载 `/ok.bin?a`、`/ok.bin?b` → 两项都 Done。
  3. 取消→继续：`/slow.bin`，进度 ≥ 20% 调 `cancel_item` → 状态 `Halted{cancelled:true,resumable:true}` → `resume_item` → Done，文件一致。
  4. 中断→继续：服务器在 1 MB 处断开的端点 → `did_fail` 后 `resumable` → `resume_item` → Done，文件一致。
  5. 无续传数据：服务器不给 `ETag`/`Last-Modified` 且不支持 Range，中途断开 → `Halted{resumable:false}` → `actions` 里没有 `Resume`；`cancel_item` 后目标文件被删除。
  6. `<a download>`：加载含 `<a download href="/plain.txt">` 的页面，JS 点击 → 出现下载项并完成 → suggestedFilename 为 `download` 属性值。
  7. 下载目录不可写：`download_dir` 指向只读目录 → 记录进入 Halted 且错误为「无法写入下载目录」。
- [ ] **Step 4: 通过标准**：所有断言通过、进程退出码 0；输出每个场景的 `done/total` 与文件校验结果。
- [ ] **Step 5: 运行**：`cargo run -p shell-macos --example download_selftest`

---

### Task 7: 全量验证与自查

- [ ] `cargo test -p lite-core -- --test-threads=1` → 全 PASS
- [ ] `cargo test -p shell-macos -- --test-threads=1` → 全 PASS（含 Task 4 命中测试）
- [ ] `cargo test -p shell-macos -- --ignored render_preview_png --nocapture` → 出图，Read 核对六种状态
- [ ] `cargo run -p shell-macos --example download_selftest` → 全过
- [ ] `cargo run -p shell-macos --example event_selftest` → 全过（不上屏）
- [ ] `cargo build` 与 `cargo build --release` → 零警告
- [ ] `./start.sh --dry-run run`（不启动 GUI，只验证脚本没被破坏）
- [ ] 需要用户验收（我不能自行上屏）：按钮位置/图标、气泡与 hover 按钮观感、保存面板依次弹出、真实网站下载与续传
