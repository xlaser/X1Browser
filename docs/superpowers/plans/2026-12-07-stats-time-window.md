# 状态趋势时间窗口与性能 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为状态趋势加入默认 1 分钟、可切换 3/5 分钟的分段卡，将可见采样降为 2 秒，并按压力分色和数据变化精确重绘，同时保证趋势与档位严格不落盘。

**Architecture:** `chart.rs` 用 `TrendRange` 对最近 5 分钟原始样本做视图筛选；`DashboardState` 只保存内存中的当前档位。`view.rs` 复用现有命中/基线网格绘制分段卡与压力颜色，`stats.rs` 将可见采样改为 2 秒并按构成/进程内容变化决定重绘；`stats_selftest.rs` 用文件指纹证明无落盘。

**Tech Stack:** Rust 2021、VecDeque、SystemTime、objc2 0.6、objc2-app-kit 0.3、现有 NSView 绘制与不上屏自检；不新增依赖。

**设计依据:** `docs/superpowers/specs/2026-12-07-stats-time-window-design.md`

## Global Constraints

- 分段固定为 1 / 3 / 5 分钟，默认 1 分钟；历史最多保留最近 5 分钟原始样本。
- 可见时 2 秒采样，关闭时 10 秒采样且零重绘；打开立即采样并重置同一时钟。
- 切换档位不重新采样、不清空历史，只重绘总览和趋势。
- 当前值、峰值、净变化、刻度、横轴和悬停均只使用当前档位样本。
- 压力正常=系统绿、警告=系统橙、严重=系统红、不可用=次要灰色，文字保留。
- 构成只在两类总量变化时重绘，进程只在进程内容变化时重绘；关闭时不布局、不重绘。
- 趋势历史与档位选择不得写入 `settings.ini`、UserDefaults、SQLite、日志或任何文件；重启恢复 1 分钟。
- 显式主线程预览可写 `/tmp` PNG；正常采样和分段切换不得调用预览输出。
- 不改变共享 PID 去重、无 WebView 采样、内存口径或后台标签休眠语义。
- 所有自检不上屏、不联网，不操作用户可见窗口。
- 工作区当前干净且直接在 `main` 实施已获此前明确许可；每个提交只暂存本任务文件，提交前核对 `git diff --cached --name-only`。

---

## File Structure

- Modify `crates/shell-macos/src/stats/chart.rs`：`TrendRange`、5 分钟保留、按档位筛选摘要与几何。
- Modify `crates/shell-macos/src/stats/model.rs`：内存中的当前档位、保持档位的状态方法、进程内容比较。
- Modify `crates/shell-macos/src/stats/view.rs`：分段卡、动态坐标轴、压力分色和定向重绘。
- Modify `crates/shell-macos/src/stats.rs`：2 秒可见调度、按变化采样重绘、诊断计数与档位 re-export。
- Modify `crates/shell-macos/examples/stats_selftest.rs`：三档切换、2 秒边界、重绘计数和严格无落盘验证。
- Do not modify `shell.rs`、`Cargo.toml` 或任何站点图标/收藏栏文件。

---

### Task 1: `TrendRange` 与按档位筛选的原始历史

**Files:**
- Modify: `crates/shell-macos/src/stats/chart.rs`

**Interfaces:**
- Produces: `TrendRange::{OneMinute, ThreeMinutes, FiveMinutes}`，`Default=OneMinute`。
- Produces: `TrendRange::duration() -> Duration`、`TrendRange::ALL: [TrendRange; 3]`。
- Produces: `TrendHistory::summary(range: TrendRange) -> Option<TrendSummary>`。
- Produces: `geometry(history, range, width, height) -> Option<ChartGeometry>`。
- Changes: `Baseline::TenMinutes` 改为 `Baseline::FullWindow`。
- Keeps: 600 秒边界规则改为 300 秒；`GAP=30s`、时钟回拨、原始刻度与断线语义不变。

- [x] **Step 1: 写三档摘要、保留上限和筛选几何的失败测试**

先把现有测试改为预期接口，并加入：

```rust
#[test]
fn five_minute_history_is_bounded_and_keeps_boundary() {
    let mut h = TrendHistory::default();
    for (t, mb) in [(0, 100), (299, 110), (300, 120)] {
        h.push(sample(t, mb));
    }
    assert_eq!(h.len(), 3, "恰好 300 秒前的样本仍保留");
    h.push(sample(301, 130));
    assert_eq!(h.samples().map(|s| s.total_bytes).collect::<Vec<_>>(),
               vec![110 * 1024 * 1024, 120 * 1024 * 1024, 130 * 1024 * 1024]);
}

#[test]
fn summary_filters_peak_and_delta_to_selected_range() {
    let mut h = TrendHistory::default();
    for (t, mb) in [(0, 500), (60, 100), (120, 110), (180, 120), (300, 130)] {
        h.push(sample(t, mb));
    }
    let one = h.summary(TrendRange::OneMinute).unwrap();
    assert_eq!(one.peak_bytes, 130 * 1024 * 1024);
    assert_eq!(one.delta_bytes, 0);
    assert_eq!(one.baseline, Baseline::RecordStart);

    let three = h.summary(TrendRange::ThreeMinutes).unwrap();
    assert_eq!(three.peak_bytes, 120 * 1024 * 1024);
    assert_eq!(three.delta_bytes, 20 * 1024 * 1024);
    assert_eq!(three.baseline, Baseline::FullWindow);

    let five = h.summary(TrendRange::FiveMinutes).unwrap();
    assert_eq!(five.peak_bytes, 500 * 1024 * 1024);
    assert_eq!(five.delta_bytes, -370 * 1024 * 1024);
    assert_eq!(five.baseline, Baseline::FullWindow);
}

#[test]
fn geometry_excludes_samples_before_the_selected_cutoff() {
    let mut h = TrendHistory::default();
    for (t, mb) in [(0, 500), (240, 100), (300, 130)] {
        h.push(sample(t, mb));
    }
    let g = geometry(&h, TrendRange::OneMinute, 100.0, 50.0).unwrap();
    assert_eq!(g.segments.iter().map(|s| s.points.len()).sum::<usize>(), 2);
    assert!(g.segments.iter().flat_map(|s| &s.points)
        .all(|p| p.sample.total_bytes != 500 * 1024 * 1024));
    assert_eq!(g.scale.max_bytes >= 130 * 1024 * 1024, true);
}
```

把原有 `summary()` 调用改为 `summary(TrendRange::OneMinute)`，把 `geometry` 调用加入档位参数；原 600 秒测试改为 300 秒语义。

- [x] **Step 2: 运行并确认接口缺失导致失败**

Run: `cargo test -p shell-macos stats::chart::tests -- --nocapture`
Expected: 编译失败，缺少 `TrendRange`、`FullWindow` 以及新的 `summary(range)`/`geometry(range, ...)` 签名。

- [x] **Step 3: 实现档位、5 分钟保留和筛选**

定义：

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrendRange {
    #[default]
    OneMinute,
    ThreeMinutes,
    FiveMinutes,
}

impl TrendRange {
    pub const ALL: [TrendRange; 3] = [
        TrendRange::OneMinute,
        TrendRange::ThreeMinutes,
        TrendRange::FiveMinutes,
    ];

    pub fn duration(self) -> Duration {
        match self {
            Self::OneMinute => Duration::from_secs(60),
            Self::ThreeMinutes => Duration::from_secs(180),
            Self::FiveMinutes => Duration::from_secs(300),
        }
    }
}

pub const MAX_HISTORY: Duration = Duration::from_secs(300);
pub const GAP: Duration = Duration::from_secs(30);
```

`push` 使用 `MAX_HISTORY` 淘汰。`Baseline` 改为：

```rust
pub enum Baseline { RecordStart, FullWindow }
```

为筛选提供单一内部入口，避免摘要与几何各写一套窗口逻辑：

```rust
fn samples_for(&self, range: TrendRange) -> impl Iterator<Item = &TrendSample> {
    let cutoff = self.samples.back().and_then(|last| last.wall_time.checked_sub(range.duration()));
    self.samples.iter().filter(move |sample| {
        cutoff.is_none_or(|cutoff| sample.wall_time >= cutoff)
    })
}
```

如果当前 Rust 版本不支持 `Option::is_none_or`，使用 `match cutoff { Some(c) => sample.wall_time >= c, None => true }`，行为必须相同。

`summary(range)` 从 `samples_for(range)` 取第一个样本，从 `samples.back()` 取最新值；只有首末跨度达到当前档位才返回 `FullWindow`。`geometry` 同样从 `samples_for(range)` 计算首点、min/max、断线和横轴；满窗口起点为 `last.wall_time - range.duration()`，不足时为窗口内第一个样本。`nearest` 继续消费筛选后的 `ChartGeometry`，无需另写过滤。

- [x] **Step 4: 运行全部图表测试**

Run: `cargo test -p shell-macos stats::chart::tests -- --nocapture`
Expected: 全部通过且无警告；旧 `full_window_changes_baseline_label` 改为 60 秒样本跨度并断言 `FullWindow`。

- [x] **Step 5: 提交**

```bash
git add crates/shell-macos/src/stats/chart.rs
git diff --cached --name-only
git commit -m "feat(macos): 趋势支持一分钟三分钟五分钟窗口"
```

---

### Task 2: 内存档位状态、分段卡、动态坐标轴与压力分色

**Files:**
- Modify: `crates/shell-macos/src/stats/model.rs`
- Modify: `crates/shell-macos/src/stats/view.rs`
- Modify: `crates/shell-macos/src/stats.rs`
- Modify: `crates/shell-macos/examples/stats_selftest.rs`（仅补 preview fixture 列表，不添加运行时写盘）

**Interfaces:**
- Consumes: Task 1 的 `TrendRange`、`summary(range)`、`geometry(history, range, ...)`、`FullWindow`。
- Produces: `DashboardState::set_trend_range(TrendRange)`，默认 1 分钟且 `accept` 不重置。
- Produces: `stats::set_trend_range(TrendRange)`，只重绘总览和趋势。
- Produces: `trend_range_hit(point, width) -> Option<TrendRange>` 与共用分段几何。
- Produces: `pressure_style(Option<i32>) -> PressureStyle`。

- [x] **Step 1: 写默认档位、状态保持、最窄命中与压力样式失败测试**

在 `model.rs` 添加：

```rust
#[test]
fn trend_range_defaults_to_one_minute_and_survives_accept() {
    let mut state = DashboardState::default();
    assert_eq!(state.trend_range, TrendRange::OneMinute);
    state.set_trend_range(TrendRange::FiveMinutes);
    let kernel = vec![KernelProcess { pid: 10, flavor: ProcessFlavor::Browser }];
    let readings = HashMap::from([(10, reading(80))]);
    let snapshot = aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, vec![],
                                      &readings, Some(1)).unwrap();
    state.accept(snapshot);
    assert_eq!(state.trend_range, TrendRange::FiveMinutes);
}
```

在 `view.rs` 添加：

```rust
#[test]
fn range_segments_fit_and_hit_at_263_points() {
    let width = 263.0;
    let title = section_title_geometry(width);
    let segments = trend_range_segments(width);
    assert!(segments[0].rect.origin.x > title.left + 48.0);
    assert_eq!(segments[2].rect.origin.x + segments[2].rect.size.width, title.right);
    for (index, segment) in segments.iter().enumerate() {
        let center = (segment.rect.origin.x + 4.0, 18.0);
        assert_eq!(trend_range_hit(center, width), Some(TrendRange::ALL[index]));
    }
    assert_eq!(trend_range_hit((18.0, 18.0), width), None);
}

#[test]
fn pressure_styles_cover_all_states() {
    assert_eq!(pressure_style(Some(1)), PressureStyle::Normal);
    assert_eq!(pressure_style(Some(2)), PressureStyle::Warning);
    assert_eq!(pressure_style(Some(4)), PressureStyle::Critical);
    assert_eq!(pressure_style(Some(3)), PressureStyle::Unavailable);
    assert_eq!(pressure_style(None), PressureStyle::Unavailable);
}
```

- [x] **Step 2: 运行并确认失败**

Run: `cargo test -p shell-macos stats:: -- --nocapture`
Expected: 缺少 `trend_range`、`set_trend_range`、`trend_range_segments`、`trend_range_hit`、`PressureStyle`。

- [x] **Step 3: 实现内存档位与切换动作**

在 `DashboardState` 添加 `pub trend_range: TrendRange`，默认 `TrendRange::OneMinute`：

```rust
pub fn set_trend_range(&mut self, range: TrendRange) {
    self.trend_range = range;
}
```

`accept` 不写该字段。`stats.rs` re-export：

```rust
pub use chart::TrendRange;
```

父模块动作：

```rust
pub(super) fn set_trend_range(range: TrendRange) {
    STATS.with(|slot| slot.borrow_mut().set_trend_range(range));
    WINDOW.with(|slot| {
        if let Some(content) = slot.borrow().as_ref() {
            content.redraw_summary_and_trend();
        }
    });
}
```

`StatsContent` 新增：

```rust
pub fn redraw_summary_and_trend(&self) {
    self.summary.setNeedsDisplay(true);
    self.trend.setNeedsDisplay(true);
}
```

- [x] **Step 4: 实现三档分段卡与动态文案**

每个分段宽 52pt，总宽 156pt，右缘为 `title.right`；命中矩形 y=6..30。分段结构：

```rust
struct TrendRangeSegment {
    range: TrendRange,
    rect: NSRect,
}

fn trend_range_segments(width: f64) -> [TrendRangeSegment; 3] {
    let right = content_grid(width).right;
    TrendRange::ALL.map(|range| {
        let index = TrendRange::ALL.iter().position(|candidate| *candidate == range).unwrap();
        TrendRangeSegment {
            range,
            rect: NSRect::new(
                NSPoint::new(right - 156.0 + index as f64 * 52.0, 6.0),
                NSSize::new(52.0, 24.0),
            ),
        }
    })
}

fn trend_range_hit(point: (f64, f64), width: f64) -> Option<TrendRange> {
    trend_range_segments(width).into_iter().find_map(|segment| {
        let (x, y) = point;
        let r = segment.rect;
        (x >= r.origin.x && x <= r.origin.x + r.size.width && y >= 6.0 && y <= 30.0)
            .then_some(segment.range)
    })
}
```

`render_trend` 不再在标题右侧绘制「最近 10 分钟/已记录 N 秒」。改为三个分段：选中项系统蓝粗体并在底部画 1pt 蓝色线，未选项次要灰色；`state.trend_range` 决定选中态。`SectionKind::Trend` 的 `mouseDown` 调用 `trend_range_hit` 与父模块 `set_trend_range`，点击图表其他位置不切换。

所有 `history.summary()` 改为 `history.summary(state.trend_range)`，所有 `geometry(&state.history, ...)` 改为 `geometry(&state.history, state.trend_range, ...)`。`delta_label`/`delta_short_label` 接受 `range` 和 `baseline`：

```rust
fn delta_label(range: TrendRange, baseline: Baseline) -> String {
    match baseline {
        Baseline::RecordStart => "较记录开始".into(),
        Baseline::FullWindow => format!("近 {} 分钟净变化", range.duration().as_secs() / 60),
    }
}

fn delta_short_label(range: TrendRange, baseline: Baseline) -> String {
    match baseline {
        Baseline::RecordStart => "较记录开始".into(),
        Baseline::FullWindow => format!("{} 分钟净变化", range.duration().as_secs() / 60),
    }
}
```

满窗口坐标轴：

| 档位 | 左 | 中 | 右 |
| --- | --- | --- | --- |
| 1 分钟 | `1 分钟前` | `30 秒前` | `现在` |
| 3 分钟 | `3 分钟前` | `1 分 30 秒前` | `现在` |
| 5 分钟 | `5 分钟前` | `2 分 30 秒前` | `现在` |

不足窗口继续显示记录开始与真实时间。悬停已消费筛选后的几何，不另加样本访问。

- [x] **Step 5: 实现压力样式与颜色映射**

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PressureStyle { Normal, Warning, Critical, Unavailable }

fn pressure_style(pressure: Option<i32>) -> PressureStyle {
    match pressure {
        Some(1) => PressureStyle::Normal,
        Some(2) => PressureStyle::Warning,
        Some(4) => PressureStyle::Critical,
        _ => PressureStyle::Unavailable,
    }
}

fn pressure_color(style: PressureStyle) -> Retained<NSColor> {
    unsafe {
        match style {
            PressureStyle::Normal => NSColor::systemGreenColor(),
            PressureStyle::Warning => NSColor::systemOrangeColor(),
            PressureStyle::Critical => NSColor::systemRedColor(),
            PressureStyle::Unavailable => gray(0.46),
        }
    }
}
```

窄屏与宽屏的 `系统压力 ...` 文本使用 `pressure_color(pressure_style(snapshot.pressure))`，不再使用统一 `secondary`。文案仍为 `pressure_text`。

- [x] **Step 6: 添加三档与压力预览并验证**

在主线程 preview fixtures 中加入默认 1 分钟、3 分钟、5 分钟状态，以及四种压力 fixture。范围 fixture 必须显式设置状态，不能只改输出文件名：

```rust
fn ranged_state(range: TrendRange) -> DashboardState {
    let mut state = full_state(Some(1));
    state.set_trend_range(range);
    state
}

let range_fixtures = [
    ("range-1", ranged_state(TrendRange::OneMinute)),
    ("range-3", ranged_state(TrendRange::ThreeMinutes)),
    ("range-5", ranged_state(TrendRange::FiveMinutes)),
];
```

文件名为：

```text
/tmp/lite-stats-440-range-1.png
/tmp/lite-stats-440-range-3.png
/tmp/lite-stats-440-range-5.png
```

运行：

```bash
cargo test -p shell-macos stats:: -- --nocapture
LITE_STATS_PREVIEW=1 cargo run -p shell-macos --example stats_selftest
```

Expected: 全部通过且无新增警告；三档坐标轴与净变化不同，压力颜色符合表格，现有网格与空状态不退化。

- [x] **Step 7: 提交**

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/stats/model.rs crates/shell-macos/src/stats/view.rs crates/shell-macos/examples/stats_selftest.rs
git diff --cached --name-only
git commit -m "feat(macos): 添加趋势时间分段卡与压力分色"
```

---

### Task 3: 2 秒调度、按内容变化重绘与严格无落盘

**Files:**
- Modify: `crates/shell-macos/src/stats.rs`
- Modify: `crates/shell-macos/src/stats/model.rs`
- Modify: `crates/shell-macos/src/stats/view.rs`
- Modify: `crates/shell-macos/examples/stats_selftest.rs`

**Interfaces:**
- Consumes: Task 2 的 `set_trend_range` 与 `redraw_summary_and_trend`。
- Produces: `composition_changed(old, new) -> bool`、`process_content_changed(old, new) -> bool`。
- Produces: `debug_redraw_sections() -> (u64, u64, u64)`，依次是总览+趋势、构成、进程的重绘请求数。
- Changes: `due_at` 可见间隔从 1 秒改为 2 秒，关闭仍为 10 秒。

- [x] **Step 1: 写 2 秒边界、内容比较和重绘计数失败测试**

更新调度测试：

```rust
let sampled_at_10 = Some(Duration::from_secs(10));
assert!(!due_at(sampled_at_10, Duration::from_millis(11_900), true));
assert!(due_at(sampled_at_10, Duration::from_secs(12), true));
let sampled_at_12 = Some(Duration::from_secs(12));
assert!(!due_at(sampled_at_12, Duration::from_secs(21), false));
assert!(due_at(sampled_at_12, Duration::from_secs(22), false));
```

在 `model.rs` 添加两个快照的辅助构造，验证：

```rust
#[test]
fn redraw_change_detection_ignores_sampling_time() {
    let first = fixture_snapshot_for_test(100, 80, 20, &["标签"]);
    let same_content_new_time = fixture_snapshot_for_test(100, 80, 20, &["标签"]);
    assert!(!composition_changed(Some(&first), &same_content_new_time));
    assert!(!process_content_changed(Some(&first), &same_content_new_time));

    let composition_new = fixture_snapshot_for_test(100, 90, 20, &["标签"]);
    assert!(composition_changed(Some(&first), &composition_new));
    assert!(process_content_changed(Some(&first), &composition_new));

    let tabs_new = fixture_snapshot_for_test(100, 80, 20, &["标签", "共享标签"]);
    assert!(!composition_changed(Some(&first), &tabs_new));
    assert!(process_content_changed(Some(&first), &tabs_new));
}
```

`fixture_snapshot_for_test(seconds, kernel_mb, pages_mb, titles)` 由任务实现者在测试中直接聚合：网页参数使用同一 PID 和同一 `pages_mb`，因此 `tabs_new` 只增加关联标签、内存总量与进程字节数不变，但 `ProcessMetric.related_tabs` 改变。两个快照的 `sampled_at/wall_time` 必须不同；同名总量与进程内容时才应返回 false。

- [x] **Step 2: 运行并确认失败**

Run: `cargo test -p shell-macos stats:: -- --nocapture`
Expected: 原 1 秒断言失败，且缺少 `composition_changed`、`process_content_changed`。

- [x] **Step 3: 实现内容比较与 2 秒调度**

为 `ProcessMetric` 增加 `PartialEq, Eq` 派生，并添加：

```rust
pub fn composition_changed(old: Option<&StatsSnapshot>, new: &StatsSnapshot) -> bool {
    old.is_none_or(|old| old.kernel_total != new.kernel_total || old.pages_total != new.pages_total)
}

pub fn process_content_changed(old: Option<&StatsSnapshot>, new: &StatsSnapshot) -> bool {
    old.is_none_or(|old| old.processes != new.processes)
}
```

同样用 `match` 替代不支持的 `is_none_or`。`sampled_at`、`wall_time` 不参与比较。

将可见间隔改为：

```rust
let interval = if visible { Duration::from_secs(2) } else { Duration::from_secs(10) };
```

- [x] **Step 4: 实现按区重绘与诊断计数**

定义：

```rust
#[derive(Clone, Copy, Default)]
struct RedrawCounters {
    batches: u64,
    summary_trend: u64,
    composition: u64,
    processes: u64,
}

thread_local! {
    static REDRAW_COUNTERS: Cell<RedrawCounters> = Cell::new(RedrawCounters::default());
}

#[doc(hidden)]
#[allow(dead_code)]
pub fn debug_redraw_sections() -> (u64, u64, u64) {
    REDRAW_COUNTERS.with(|c| {
        let c = c.get();
        (c.summary_trend, c.composition, c.processes)
    })
}
```

`debug_counters()` 改为读取新的 `REDRAW_COUNTERS.batches` 并删除旧 `REDRAWS`，保持返回签名和历史样本数语义不变：

```rust
pub fn debug_counters() -> (usize, u64) {
    let samples = STATS.with(|slot| slot.borrow().history.len());
    let batches = REDRAW_COUNTERS.with(|c| c.get().batches);
    (samples, batches)
}
```

`set_trend_range` 在请求重绘前只增加 `summary_trend`，不增加采样批次数或构成/进程计数：

```rust
REDRAW_COUNTERS.with(|c| {
    let mut counters = c.get();
    counters.summary_trend += 1;
    c.set(counters);
});
```

可见采样前克隆旧 `snapshot`，接受新快照后比较：

```rust
fn sample_and_maybe_redraw(redraw: bool) {
    let previous = STATS.with(|slot| slot.borrow().snapshot.clone());
    match collect_snapshot() {
        Ok(snapshot) => STATS.with(|slot| slot.borrow_mut().accept(snapshot)),
        Err(_) => STATS.with(|slot| slot.borrow_mut().reject_sample()),
    }
    if !redraw { return; }

    let (composition_dirty, process_dirty) = STATS.with(|slot| {
        let state = slot.borrow();
        let new = state.snapshot.as_ref();
        (
            new.is_some_and(|new| composition_changed(previous.as_ref(), new)),
            new.is_some_and(|new| process_content_changed(previous.as_ref(), new)),
        )
    });
    REDRAW_COUNTERS.with(|c| {
        let mut c = c.get();
        c.batches += 1;
        c.summary_trend += 1;
        c.composition += u64::from(composition_dirty);
        c.processes += u64::from(process_dirty);
        c.set(c);
    });
    if process_dirty { update_layout(); }
    WINDOW.with(|slot| {
        if let Some(content) = slot.borrow().as_ref() {
            content.redraw_summary_and_trend();
            if composition_dirty { content.redraw_composition(); }
            if process_dirty { content.redraw_processes(); }
        }
    });
}
```

`StatsContent` 增加 `redraw_composition()`，只调用 `composition.setNeedsDisplay(true)`。失败且没有新快照时仍只重绘总览和趋势，以显示 stale；构成与进程不额外重绘。关闭分支必须在 `if !redraw { return; }` 前不增加任何计数、不布局、不调用视图。

- [x] **Step 5: 扩展严格无落盘自检**

在现有文件指纹基线之后加入三档连续切换：

```rust
stats::set_trend_range(stats::TrendRange::ThreeMinutes);
stats::set_trend_range(stats::TrendRange::FiveMinutes);
stats::set_trend_range(stats::TrendRange::OneMinute);
```

在第一次可见采样前记录 `(summary_trend, composition, processes)`，同一进程内容稳定期间等待至少 2 秒，断言：

- 可见采样到期且 `summary_trend` 增加。
- `composition` 与 `processes` 在内容未变化时不增加。
- 构成或进程内容变化时，仅对应计数增加。
- 关闭 10 秒期间三项均不增加。
- 三档切换只增加总览+趋势的显式重绘，不增加构成/进程计数。
- 最后 `files_after == files_before`，覆盖所有档位切换、可见、关闭、无 WebView 与重开路径。

进程内容不变的网页用 `about:blank`，不能靠伪造进程内存值通过；若运行环境本体自然变化导致构成计数增加，自检打印该差异，不得把它硬编码成永远不变。比较进程项的测试用纯模型夹具保证确定性。

- [x] **Step 6: 运行调度、全量与无落盘验证**

Run:

```bash
cargo test -p shell-macos stats:: -- --nocapture
cargo check --workspace --all-targets
cargo test --workspace
cargo run -p shell-macos --example stats_selftest
cargo run -p shell-macos --example tab_sleep_selftest
```

Expected: 全部通过且零警告；状态自检显示 2 秒可见采样、10 秒后台零重绘、分段切换无额外构成/进程重绘、文件指纹不变。

- [x] **Step 7: 提交**

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/stats/model.rs crates/shell-macos/src/stats/view.rs crates/shell-macos/examples/stats_selftest.rs
git diff --cached --name-only
git commit -m "perf(macos): 降低趋势采样频率并按变化重绘"
```

---

### Task 4: 最终验证与整体审查

**Files:**
- Verify only: Tasks 1～3 的全部文件。

**Interfaces:**
- Consumes: `TrendRange`、`summary(range)`、`geometry(range, ...)`、2 秒调度、分区计数和无落盘自检。

- [x] **Step 1: 全目标编译与完整测试**

Run:

```bash
cargo check --workspace --all-targets
cargo test --workspace
```

Expected: 零警告、零失败；不得用早期任务的结果代替本次输出。

- [x] **Step 2: 主线程预览与两项自检**

Run:

```bash
LITE_STATS_PREVIEW=1 cargo run -p shell-macos --example stats_selftest
cargo run -p shell-macos --example tab_sleep_selftest
```

Expected: 三档、压力分色、空状态和既有宽度预览全部生成，窗口不可见；两项自检退出码 0。

- [x] **Step 3: 逐项验收并检查工作区**

核对：

- 默认 1 分钟，1/3/5 分钟切换即时且不清空历史。
- 峰值、净变化、横轴和悬停严格对应当前档位。
- 可见 2 秒、关闭 10 秒、无 WebView 仍采样、关闭零重绘。
- 压力四种颜色正确，网格与命中无退化。
- 真实运行中的趋势和档位不写盘；只有显式预览产生 `/tmp` PNG。
- `git diff --check` 无错误，`git status --short` 只含预期未提交内容。

- [x] **Step 4: 全分支代码审查与交付**

派独立审查者检查 Tasks 1～3 的完整 diff、测试证据和预览，重点看：

- 摘要与几何是否共享同一个档位筛选。
- 满窗口基线、混合采样间隔、时钟回拨和断线是否一致。
- 分段卡命中是否只影响趋势，压力分色是否覆盖两个布局。
- 内容比较是否误把采样时间算作变化，或漏掉关联标签/来源变化。
- 无落盘证明是否覆盖所有新路径。

任何 Critical/Important 必须修复并做 scoped re-review 后再交付。最终提交验证通过后，按用户已有授权推送 `origin main`；推送前和推送后都确认 `git status --short` 为空，并报告本地与远端 HEAD。

---

## 实施记录（2026-12-07）

与计划原文不一致之处，均已在设计中同步：

- **Task 2 分段卡几何**：计划为 52pt 等宽格子、文字居中。实际改为按真实字体测量标签宽度、从右向左排开、末项贴齐内容右缘（等宽格子会让最后一项文字离右缘 12pt，与数值列对不齐）。进程筛选控件同步改成同一规则，两个标题栏控件共用字号与纵向命中范围，字体宽度用 `OnceLock` 缓存。
- **Task 3 变化判定**：计划用 `old.processes != new.processes` 按原始字节比较。进程内存每次采样都有字节级波动，这样等于每次都重绘。改为 `view.rs` 的 `composition_changed` / `process_content_changed`：比较画到屏幕上的内容，数值取格式化文本，条形取条宽的 1/4096。
- **Task 3 布局同步**：计划在进程内容变化时重排；实现为每次可见采样都同步一次布局（代价是 5 次 `setFrame`），吸收滚动条出现/消失、抽屉改宽等外部尺寸变化。
- **Task 3 计划外**：悬停读数只在最近的样本更换时重绘；重复点击当前档位不重绘。
- **独立审查后修复**：
  - 满窗口判定从「窗口内跨度达到档位时长」改为「窗口起点处或之前已有连续记录」（实际节拍 2.1 秒会让跨度永远差一点）。
  - 打开抽屉整幅重排重绘，比较基准改为屏幕上已呈现的快照（初版在启动超过 10 秒后首次打开时进程区显示不全）。
  - 自检先等后台完成首次采样再打开抽屉，并核对各区段 frame。
- **清理**：删除只写不读的 `StatsSnapshot.sampled_at` 与一批初版计划遗留的 `#[allow(dead_code)]`；`UNIX_EPOCH` 的导入移进测试模块。
