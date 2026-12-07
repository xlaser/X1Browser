# 状态抽屉图表化 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 macOS 状态抽屉从纯文字进程表改为包含总览、10 分钟总量趋势、当前构成和可交互进程明细的轻量原生仪表盘。

**Architecture:** `stats/chart.rs` 负责不依赖 AppKit 的历史、刻度和坐标计算；`stats/model.rs` 负责数值化快照、共享 PID 聚合和界面状态；`stats/view.rs` 负责原生绘制、响应式布局与鼠标交互；`stats.rs` 只保留采集、调度和对 Shell 的公开入口。历史仅保存总量样本，所有界面区域读取同一份有效快照。

**Tech Stack:** Rust 2021、objc2 0.6、objc2-app-kit 0.3、NSView、NSBezierPath、NSScrollView、NSTrackingArea、SystemTime、VecDeque；不新增依赖。

**设计依据:** `docs/superpowers/specs/2026-12-06-stats-dashboard-design.md`

## Global Constraints

- 只改 macOS 状态面板及必要的 Shell 轮询调用；不改变后台标签休眠的阈值、5 秒检查节奏或默认压力回退。
- 抽屉可见时每 1 秒采样，不可见时每 10 秒采样；重新打开立即采样。
- 趋势只保留最近 10 分钟，仅驻留内存；关闭抽屉不重绘，不写历史文件。
- 趋势是总量单线；历史不保存每个进程或分类的历史。
- 优先 `phys_footprint`，RSS 兜底必须带口径标记；读取失败不能当成 0。
- 共享 WebContent 按 PID 聚合，内存只计一次；「网页独占」统一改为「网页」。
- 默认 Top 3；支持全部/内核/网页筛选、展开/收起、趋势悬停读数。
- 280～519pt 单栏，520pt 起按设计重排为双栏；使用真实字体测量和滚动视图实际可视宽度。
- 不引入第三方图表库、WebView 图表、持续动画或新定时器。
- 所有自检不上屏、不联网，不操作用户可见窗口。
- 工作区存在其他功能改动；不得使用 `git add -A` 或 `git add .`。每个提交只暂存本任务列出的文件，并在提交前核对 `git diff --cached --name-only`。
- 如果准备修改的文件出现与本任务无关的并行改动，先辨认归属并保留它们，不能覆盖或回退。

---

## File Structure

- Create `crates/shell-macos/src/stats/chart.rs`：趋势历史、摘要、刻度、折线区段、悬停命中、构成与条形比例。
- Create `crates/shell-macos/src/stats/model.rs`：内存来源、进程模型、完整快照、筛选排序、仪表盘界面状态。
- Create `crates/shell-macos/src/stats/view.rs`：四个原生内容视图、真实字体测量、响应式布局、绘制、悬停和离屏预览。
- Modify `crates/shell-macos/src/stats.rs`：进程采集、有效快照提交、1 秒/10 秒调度、对 Shell 的稳定公开接口。
- Modify `crates/shell-macos/src/shell.rs:1862`：把只刷新可见面板的调用改为统一 `stats::tick()`。
- Modify `crates/shell-macos/examples/stats_selftest.rs`：新报告文案、共享去重、后台采样、重开立即采样、无重绘与无落盘检查。
- Do not modify `crates/shell-macos/Cargo.toml`：现有 `NSStringDrawing`、`NSBezierPath`、`NSTrackingArea`、`NSImageRep`、`NSBitmapImageRep` 特性已经足够。

---

### Task 1: 有界趋势历史与摘要

**Files:**
- Create: `crates/shell-macos/src/stats/chart.rs`
- Modify: `crates/shell-macos/src/stats.rs`（仅添加 `mod chart;`）

**Interfaces:**
- Produces: `TrendSample { wall_time: SystemTime, total_bytes: u64 }`。
- Produces: `TrendHistory::push`, `samples`, `summary`, `len`, `is_empty`。
- Produces: `TrendSummary { current_bytes, peak_bytes, delta_bytes, baseline }` 与 `Baseline::{RecordStart, TenMinutes}`。

- [ ] **Step 1: 写历史淘汰、时钟回拨和摘要的失败测试**

在 `stats/chart.rs` 先写测试和接口声明，不实现逻辑：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime { UNIX_EPOCH + Duration::from_secs(seconds) }
    fn sample(seconds: u64, mb: u64) -> TrendSample {
        TrendSample { wall_time: at(seconds), total_bytes: mb * 1024 * 1024 }
    }

    #[test]
    fn history_prunes_ten_minute_window() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(599, 110));
        h.push(sample(600, 120));
        assert_eq!(h.len(), 3, "恰好 600 秒前的样本仍在十分钟边界内");
        h.push(sample(601, 130));
        assert_eq!(h.samples().map(|s| s.total_bytes).collect::<Vec<_>>(),
                   vec![110 * 1024 * 1024, 120 * 1024 * 1024, 130 * 1024 * 1024]);
    }

    #[test]
    fn backward_clock_restarts_history() {
        let mut h = TrendHistory::default();
        h.push(sample(1000, 100));
        h.push(sample(1001, 101));
        h.push(sample(20, 90));
        assert_eq!(h.len(), 1);
        assert_eq!(h.summary().unwrap().current_bytes, 90 * 1024 * 1024);
    }

    #[test]
    fn summary_uses_raw_samples_and_signed_delta() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(10, 160));
        h.push(sample(20, 120));
        let s = h.summary().unwrap();
        assert_eq!(s.current_bytes, 120 * 1024 * 1024);
        assert_eq!(s.peak_bytes, 160 * 1024 * 1024);
        assert_eq!(s.delta_bytes, 20 * 1024 * 1024);
        assert_eq!(s.baseline, Baseline::RecordStart);
    }

    #[test]
    fn full_window_changes_baseline_label() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(600, 90));
        let s = h.summary().unwrap();
        assert_eq!(s.baseline, Baseline::TenMinutes);
        assert_eq!(s.delta_bytes, -(10 * 1024 * 1024));
    }

    #[test]
    fn empty_and_single_sample_are_explicit() {
        let mut h = TrendHistory::default();
        assert!(h.summary().is_none());
        h.push(sample(1, 42));
        let s = h.summary().unwrap();
        assert_eq!(s.current_bytes, s.peak_bytes);
        assert_eq!(s.delta_bytes, 0);
        assert_eq!(s.baseline, Baseline::RecordStart);
    }
}
```

- [ ] **Step 2: 运行测试并确认因接口未实现而失败**

Run: `cargo test -p shell-macos stats::chart::tests -- --nocapture`
Expected: 编译失败，指出 `TrendHistory`, `TrendSample`, `TrendSummary` 或 `Baseline` 未实现；不能先靠删除测试通过。

- [ ] **Step 3: 实现最小历史模型**

文件顶部引入并定义：

```rust
use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const WINDOW: Duration = Duration::from_secs(600);
pub const GAP: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrendSample {
    pub wall_time: SystemTime,
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Baseline { RecordStart, TenMinutes }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrendSummary {
    pub current_bytes: u64,
    pub peak_bytes: u64,
    pub delta_bytes: i128,
    pub baseline: Baseline,
}

#[derive(Default, Debug)]
pub struct TrendHistory {
    samples: VecDeque<TrendSample>,
}

impl TrendHistory {
    pub fn push(&mut self, sample: TrendSample) {
        if self.samples.back().is_some_and(|last| sample.wall_time < last.wall_time) {
            self.samples.clear();
        }
        self.samples.push_back(sample);
        if let Some(cutoff) = sample.wall_time.checked_sub(WINDOW) {
            while self.samples.front().is_some_and(|s| s.wall_time < cutoff) {
                self.samples.pop_front();
            }
        }
    }

    pub fn samples(&self) -> impl Iterator<Item = &TrendSample) { self.samples.iter() }
    pub fn len(&self) -> usize { self.samples.len() }
    pub fn is_empty(&self) -> bool { self.samples.is_empty() }

    pub fn summary(&self) -> Option<TrendSummary> {
        let first = self.samples.front()?;
        let last = self.samples.back()?;
        let peak = self.samples.iter().map(|s| s.total_bytes).max()?;
        let span = last.wall_time.duration_since(first.wall_time).unwrap_or(Duration::ZERO);
        Some(TrendSummary {
            current_bytes: last.total_bytes,
            peak_bytes: peak,
            delta_bytes: last.total_bytes as i128 - first.total_bytes as i128,
            baseline: if span >= WINDOW { Baseline::TenMinutes } else { Baseline::RecordStart },
        })
    }
}
```

- [ ] **Step 4: 运行历史测试**

Run: `cargo test -p shell-macos stats::chart::tests -- --nocapture`
Expected: Task 1 的测试全部通过。

- [ ] **Step 5: 提交本任务**

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/stats/chart.rs
git diff --cached --name-only
git commit -m "feat(macos): 添加状态趋势历史模型"
```

Expected: 暂存列表只有上述两个文件。

---

### Task 2: 刻度、真实时间折线与比例计算

**Files:**
- Modify: `crates/shell-macos/src/stats/chart.rs`

**Interfaces:**
- Consumes: Task 1 的 `TrendHistory`, `TrendSample`, `WINDOW`, `GAP`。
- Produces: `Scale { min_bytes, max_bytes, ticks: [u64; 3] }`。
- Produces: `ChartPoint { x, y, sample }`, `ChartSegment { points }`, `ChartGeometry`。
- Produces: `geometry(&TrendHistory, width, height)`, `nearest(&ChartGeometry, x)`, `composition_parts(kernel, pages)`, `bar_fraction(bytes, max_bytes)`。

- [ ] **Step 1: 写刻度、时间间隔、断线、命中和比例的失败测试**

追加测试：

```rust
#[test]
fn flat_and_zero_scales_are_finite() {
    for bytes in [0, 42 * 1024 * 1024] {
        let mut h = TrendHistory::default();
        h.push(sample(0, 0));
        h.push(sample(1, 0));
        // 直接测试私有刻度函数，避免为了构造非零平坦值重复 MB 换算。
        let s = scale_from_range(bytes, bytes);
        assert!(s.max_bytes > s.min_bytes);
        assert!(s.ticks[0] == s.min_bytes && s.ticks[2] == s.max_bytes);
        assert!(s.ticks[1] > s.ticks[0] && s.ticks[1] < s.ticks[2]);
    }
}

#[test]
fn geometry_preserves_real_time_and_sleep_gaps() {
    let mut h = TrendHistory::default();
    h.push(sample(0, 100));
    h.push(sample(10, 110)); // 正常后台间隔，不断线
    h.push(sample(100, 120)); // 超过 30 秒，必须断线
    let g = geometry(&h, 100.0, 50.0).unwrap();
    assert_eq!(g.segments.len(), 2);
    assert_eq!(g.segments[0].points.len(), 2);
    assert_eq!(g.segments[1].points.len(), 1);
    assert!(g.segments[0].points[1].x > g.segments[0].points[0].x);
    assert!(g.segments.iter().flat_map(|s| &s.points).all(|p| p.x.is_finite() && p.y.is_finite()));
}

#[test]
fn nearest_uses_closest_rendered_sample() {
    let mut h = TrendHistory::default();
    h.push(sample(0, 100));
    h.push(sample(10, 110));
    h.push(sample(20, 120));
    let g = geometry(&h, 100.0, 50.0).unwrap();
    let first_x = g.segments[0].points[0].x;
    let hit = nearest(&g, first_x + 0.1).unwrap();
    assert_eq!(hit.sample.total_bytes, 100 * 1024 * 1024);
    assert!(nearest(&g, -10_000.0).is_some(), "只要图中有样本就返回最近点，由视图限制鼠标范围");
}

#[test]
fn composition_and_bar_ratios_handle_zero() {
    assert_eq!(composition_parts(75, 25), [0.75, 0.25]);
    assert_eq!(composition_parts(0, 0), [0.0, 0.0]);
    assert_eq!(bar_fraction(50, 100), 0.5);
    assert_eq!(bar_fraction(10, 0), 0.0);
    assert_eq!(bar_fraction(200, 100), 1.0);
}
```

- [ ] **Step 2: 运行测试并确认缺少几何接口**

Run: `cargo test -p shell-macos stats::chart::tests -- --nocapture`
Expected: 编译失败，缺少 `scale_from_range`, `geometry`, `nearest`, `composition_parts`, `bar_fraction`。

- [ ] **Step 3: 实现刻度和几何**

新增公开类型：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    pub min_bytes: u64,
    pub max_bytes: u64,
    pub ticks: [u64; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct ChartPoint {
    pub x: f64,
    pub y: f64,
    pub sample: TrendSample,
}

#[derive(Debug)]
pub struct ChartSegment { pub points: Vec<ChartPoint> }

#[derive(Debug)]
pub struct ChartGeometry {
    pub scale: Scale,
    pub start: SystemTime,
    pub end: SystemTime,
    pub segments: Vec<ChartSegment>,
}
```

刻度以 `1, 2, 5, 10 × 10ⁿ` 生成整数步长；平坦值至少向两侧扩展 `max(1 MB, 当前值 × 2%)`：

```rust
fn nice_step_at_least(value: u64) -> u64 {
    if value <= 1 { return 1; }
    let exponent = (value as f64).log10().floor().max(0.0) as u32;
    let base = 10u64.saturating_pow(exponent);
    for multiplier in [1, 2, 5, 10] {
        if let Some(step) = base.checked_mul(multiplier) {
            if step >= value { return step.max(1); }
        }
    }
    u64::MAX / 2
}

fn scale_from_range(min_bytes: u64, max_bytes: u64) -> Scale {
    let pad = if min_bytes == max_bytes {
        (max_bytes / 50).max(1024 * 1024)
    } else {
        ((max_bytes - min_bytes) / 10).max(1)
    };
    let raw_low = min_bytes.saturating_sub(pad);
    let raw_high = max_bytes.saturating_add(pad);
    let mut step = nice_step_at_least(((raw_high - raw_low) + 1) / 2);
    loop {
        let low = (raw_low / step).saturating_mul(step);
        let high = low.saturating_add(step.saturating_mul(2));
        if high >= raw_high || step >= u64::MAX / 4 {
            return Scale { min_bytes: low, max_bytes: high, ticks: [low, low + step, high] };
        }
        step = nice_step_at_least(step.saturating_add(1));
    }
}
```

`geometry` 使用样本自身时间；不足 10 分钟时左端为首个样本，积满后右端为最新样本、左端为 `end - WINDOW`。相邻样本超过 `GAP` 时新建区段：

```rust
pub fn geometry(history: &TrendHistory, width: f64, height: f64) -> Option<ChartGeometry> {
    let first = *history.samples.front()?;
    let last = *history.samples.back()?;
    let span = last.wall_time.duration_since(first.wall_time).unwrap_or(Duration::ZERO);
    let start = if span >= WINDOW {
        last.wall_time.checked_sub(WINDOW).unwrap_or(first.wall_time)
    } else {
        first.wall_time
    };
    let seconds = last.wall_time.duration_since(start).unwrap_or(Duration::ZERO).as_secs_f64();
    let (min, max) = history.samples.iter().fold((u64::MAX, 0), |(lo, hi), s| {
        (lo.min(s.total_bytes), hi.max(s.total_bytes))
    });
    let scale = scale_from_range(min, max);
    let y_range = (scale.max_bytes - scale.min_bytes) as f64;
    let mut segments: Vec<ChartSegment> = Vec::new();
    let mut previous: Option<TrendSample> = None;

    for &sample in &history.samples {
        if previous.is_some_and(|p| sample.wall_time.duration_since(p.wall_time)
            .map(|d| d > GAP).unwrap_or(true))
        {
            if segments.last().is_some_and(|s| !s.points.is_empty()) {
                segments.push(ChartSegment { points: Vec::new() });
            }
        }
        if segments.is_empty() { segments.push(ChartSegment { points: Vec::new() }); }
        let elapsed = sample.wall_time.duration_since(start).unwrap_or(Duration::ZERO).as_secs_f64();
        let x = if seconds == 0.0 { width } else { elapsed / seconds * width };
        let y = height - (sample.total_bytes.saturating_sub(scale.min_bytes)) as f64 / y_range * height;
        segments.last_mut().unwrap().points.push(ChartPoint { x, y, sample });
        previous = Some(sample);
    }
    Some(ChartGeometry { scale, start, end: last.wall_time, segments })
}

pub fn nearest(geometry: &ChartGeometry, x: f64) -> Option<ChartPoint> {
    geometry.segments.iter().flat_map(|s| &s.points)
        .min_by(|a, b| (a.x - x).abs().total_cmp(&(b.x - x).abs())).copied()
}

pub fn composition_parts(kernel: u64, pages: u64) -> [f64; 2] {
    let total = kernel as f64 + pages as f64;
    if total == 0.0 { [0.0, 0.0] } else { [kernel as f64 / total, pages as f64 / total] }
}

pub fn bar_fraction(bytes: u64, max_bytes: u64) -> f64 {
    if max_bytes == 0 { 0.0 } else { (bytes as f64 / max_bytes as f64).clamp(0.0, 1.0) }
}
```

- [ ] **Step 4: 运行全部图表纯逻辑测试**

Run: `cargo test -p shell-macos stats::chart::tests -- --nocapture`
Expected: Task 1 与 Task 2 的全部测试通过；没有 NaN、除零或负时长。

- [ ] **Step 5: 提交本任务**

```bash
git add crates/shell-macos/src/stats/chart.rs
git diff --cached --name-only
git commit -m "feat(macos): 添加内存趋势刻度与几何计算"
```

---

### Task 3: 数值化进程快照与共享 PID 聚合

**Files:**
- Create: `crates/shell-macos/src/stats/model.rs`
- Modify: `crates/shell-macos/src/stats.rs`（添加 `mod model;`）

**Interfaces:**
- Produces: `MemorySource`, `MemorySourceSummary`, `MemoryReading`。
- Produces: `ProcessCategory`, `ProcessFlavor`, `ProcessMetric`, `StatsSnapshot`。
- Produces: `KernelProcess`, `RawTab`, `CollectError`, `aggregate_snapshot`。
- Produces: `ProcessFilter`, `visible_processes`, `DashboardState` 的基本字段与 `Default`。

- [ ] **Step 1: 写共享去重、读取失败、来源口径和排序的失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn reading(mb: u64) -> MemoryReading {
        MemoryReading { bytes: mb * 1024 * 1024, source: MemorySource::PhysFootprint }
    }

    #[test]
    fn shared_web_process_is_counted_once_with_all_titles() {
        let kernel = vec![KernelProcess { pid: 10, flavor: ProcessFlavor::Browser }];
        let tabs = vec![
            RawTab { title: "标签 A".into(), pid: Some(20) },
            RawTab { title: "标签 B".into(), pid: Some(20) },
            RawTab { title: "休眠标签".into(), pid: None },
        ];
        let readings = HashMap::from([(10, reading(80)), (20, reading(30))]);
        let s = aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, tabs,
                                   &readings, Some(1)).unwrap();
        assert_eq!(s.kernel_total, 80 * 1024 * 1024);
        assert_eq!(s.pages_total, 30 * 1024 * 1024);
        assert_eq!(s.total_bytes(), 110 * 1024 * 1024);
        let web = s.processes.iter().find(|p| p.pid == 20).unwrap();
        assert_eq!(web.related_tabs, vec!["标签 A", "标签 B"]);
        assert_eq!(s.memory_source, MemorySourceSummary::Actual);
    }

    #[test]
    fn missing_reading_is_an_error_not_zero() {
        let kernel = vec![KernelProcess { pid: 10, flavor: ProcessFlavor::Browser }];
        let tabs = vec![RawTab { title: "A".into(), pid: Some(20) }];
        let readings = HashMap::from([(10, reading(80))]);
        let error = aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, tabs,
                                       &readings, None).unwrap_err();
        assert_eq!(error, CollectError::MissingReading(20));
    }

    #[test]
    fn rss_fallback_is_visible_in_summary() {
        let kernel = vec![KernelProcess { pid: 10, flavor: ProcessFlavor::Browser }];
        let readings = HashMap::from([(10, MemoryReading {
            bytes: 80 * 1024 * 1024, source: MemorySource::Rss,
        })]);
        let s = aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, vec![],
                                   &readings, None).unwrap();
        assert_eq!(s.memory_source, MemorySourceSummary::Rss);
    }

    #[test]
    fn rejected_sample_keeps_last_valid_snapshot_and_history() {
        let kernel = vec![KernelProcess { pid: 10, flavor: ProcessFlavor::Browser }];
        let readings = HashMap::from([(10, reading(80))]);
        let snapshot = aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, vec![],
                                          &readings, Some(1)).unwrap();
        let expected_total = snapshot.total_bytes();
        let mut state = DashboardState::default();
        state.accept(snapshot);
        let history_len = state.history.len();
        state.reject_sample();
        assert!(state.stale);
        assert_eq!(state.history.len(), history_len);
        assert_eq!(state.snapshot.as_ref().unwrap().total_bytes(), expected_total);
    }

    #[test]
    fn process_filter_sorts_by_numeric_bytes() {
        let kernel = vec![
            KernelProcess { pid: 10, flavor: ProcessFlavor::Browser },
            KernelProcess { pid: 11, flavor: ProcessFlavor::Gpu },
        ];
        let tabs = vec![RawTab { title: "最大网页".into(), pid: Some(20) }];
        let readings = HashMap::from([(10, reading(100)), (11, reading(20)), (20, reading(300))]);
        let s = aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, tabs,
                                   &readings, None).unwrap();
        let all = visible_processes(&s, ProcessFilter::All);
        assert_eq!(all.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![20, 10, 11]);
        assert!(visible_processes(&s, ProcessFilter::Kernel).iter().all(|p| p.category == ProcessCategory::Kernel));
        assert_eq!(visible_processes(&s, ProcessFilter::Web).len(), 1);
    }
}
```

- [ ] **Step 2: 确认测试因模型尚未实现而失败**

Run: `cargo test -p shell-macos stats::model::tests -- --nocapture`
Expected: 编译失败，指出聚合类型和函数未定义。

- [ ] **Step 3: 实现模型与聚合**

```rust
use super::chart::{TrendHistory, TrendSample};
use std::collections::{HashMap, HashSet};
use std::time::{Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySource { PhysFootprint, Rss }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySourceSummary { Actual, Rss, Mixed }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryReading { pub bytes: u64, pub source: MemorySource }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessCategory { Kernel, Web }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessFlavor { Browser, Gpu, Network, Model, Web }

#[derive(Clone, Debug)]
pub struct ProcessMetric {
    pub pid: i32,
    pub display_name: String,
    pub category: ProcessCategory,
    pub flavor: ProcessFlavor,
    pub bytes: u64,
    pub related_tabs: Vec<String>,
    pub source: MemorySource,
}

#[derive(Clone, Debug)]
pub struct StatsSnapshot {
    pub sampled_at: Instant,
    pub wall_time: SystemTime,
    pub kernel_total: u64,
    pub pages_total: u64,
    pub processes: Vec<ProcessMetric>,
    pub pressure: Option<i32>,
    pub memory_source: MemorySourceSummary,
}

impl StatsSnapshot {
    pub fn total_bytes(&self) -> u64 { self.kernel_total + self.pages_total }
}

#[derive(Clone, Copy, Debug)]
pub struct KernelProcess { pub pid: i32, pub flavor: ProcessFlavor }

#[derive(Clone, Debug)]
pub struct RawTab { pub title: String, pub pid: Option<i32> }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectError { MissingReading(i32) }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessFilter { #[default] All, Kernel, Web }
```

聚合内核对 kernel PID 去重；网页用 `HashMap<pid, index>` 保留第一次出现的进程位置，同时向同一行追加关联标签：

```rust
pub fn aggregate_snapshot(
    sampled_at: Instant,
    wall_time: SystemTime,
    kernel: Vec<KernelProcess>,
    tabs: Vec<RawTab>,
    readings: &HashMap<i32, MemoryReading>,
    pressure: Option<i32>,
) -> Result<StatsSnapshot, CollectError> {
    fn required(readings: &HashMap<i32, MemoryReading>, pid: i32)
        -> Result<MemoryReading, CollectError>
    {
        readings.get(&pid).copied().ok_or(CollectError::MissingReading(pid))
    }

    let mut seen_kernel = HashSet::new();
    let mut processes = Vec::new();
    let mut kernel_total = 0;
    for item in kernel {
        if !seen_kernel.insert(item.pid) { continue; }
        let reading = required(readings, item.pid)?;
        kernel_total += reading.bytes;
        let (name, category) = match item.flavor {
            ProcessFlavor::Browser => ("X1Browser（本体）", ProcessCategory::Kernel),
            ProcessFlavor::Gpu => ("com.apple.WebKit.GPU", ProcessCategory::Kernel),
            ProcessFlavor::Network => ("com.apple.WebKit.Networking", ProcessCategory::Kernel),
            ProcessFlavor::Model => ("com.apple.WebKit.Model", ProcessCategory::Kernel),
            ProcessFlavor::Web => unreachable!("网页进程不能进入内核输入"),
        };
        processes.push(ProcessMetric {
            pid: item.pid, display_name: name.into(), category, flavor: item.flavor,
            bytes: reading.bytes, related_tabs: Vec::new(), source: reading.source,
        });
    }

    let mut web_indices = HashMap::new();
    let mut web_rows: Vec<ProcessMetric> = Vec::new();
    let mut pages_total = 0;
    for tab in tabs {
        let Some(pid) = tab.pid else { continue; };
        if let Some(&index) = web_indices.get(&pid) {
            web_rows[index].related_tabs.push(tab.title);
            continue;
        }
        let reading = required(readings, pid)?;
        web_indices.insert(pid, web_rows.len());
        pages_total += reading.bytes;
        web_rows.push(ProcessMetric {
            pid, display_name: tab.title.clone(), category: ProcessCategory::Web,
            flavor: ProcessFlavor::Web, bytes: reading.bytes,
            related_tabs: vec![tab.title], source: reading.source,
        });
    }
    processes.extend(web_rows);

    let mut sources = processes.iter().map(|p| p.source);
    let first_source = sources.next().unwrap_or(MemorySource::PhysFootprint);
    let memory_source = if sources.all(|s| s == first_source) {
        match first_source { MemorySource::PhysFootprint => MemorySourceSummary::Actual,
                             MemorySource::Rss => MemorySourceSummary::Rss }
    } else {
        MemorySourceSummary::Mixed
    };
    Ok(StatsSnapshot {
        sampled_at, wall_time, kernel_total, pages_total, processes, pressure, memory_source,
    })
}

pub fn visible_processes(snapshot: &StatsSnapshot, filter: ProcessFilter) -> Vec<&ProcessMetric> {
    let mut rows: Vec<_> = snapshot.processes.iter().filter(|p| match filter {
        ProcessFilter::All => true,
        ProcessFilter::Kernel => p.category == ProcessCategory::Kernel,
        ProcessFilter::Web => p.category == ProcessCategory::Web,
    }).collect();
    rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.pid.cmp(&b.pid)));
    rows
}
```

同时定义供 Task 4/5 使用的状态，但本任务不接鼠标事件：

```rust
pub struct DashboardState {
    pub snapshot: Option<StatsSnapshot>,
    pub history: TrendHistory,
    pub filter: ProcessFilter,
    pub expanded: bool,
    pub hover_x: Option<f64>,
    pub stale: bool,
}

impl Default for DashboardState {
    fn default() -> Self {
        Self { snapshot: None, history: TrendHistory::default(), filter: ProcessFilter::All,
               expanded: false, hover_x: None, stale: false }
    }
}

impl DashboardState {
    pub fn accept(&mut self, snapshot: StatsSnapshot) {
        self.history.push(TrendSample {
            wall_time: snapshot.wall_time,
            total_bytes: snapshot.total_bytes(),
        });
        self.snapshot = Some(snapshot);
        self.stale = false;
    }

    pub fn reject_sample(&mut self) { self.stale = true; }
}
```

- [ ] **Step 4: 运行模型测试**

Run: `cargo test -p shell-macos stats::model::tests -- --nocapture`
Expected: 模型测试通过；共享进程只有一个数值行，缺失读取返回 `MissingReading`，拒绝样本保留上一有效快照且不增加历史。

- [ ] **Step 5: 提交本任务**

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/stats/model.rs
git diff --cached --name-only
git commit -m "feat(macos): 聚合状态面板数值快照"
```

---

### Task 4: 原生仪表盘绘制、采集接入与响应式布局

**Files:**
- Create: `crates/shell-macos/src/stats/view.rs`
- Modify: `crates/shell-macos/src/stats.rs`

**Interfaces:**
- Consumes: `DashboardState`, `StatsSnapshot`, `visible_processes`, `TrendHistory`, `geometry`, `composition_parts`, `bar_fraction`。
- Produces: `view::StatsContent::{new, relayout, redraw}`，其中 `new` 返回拥有 `root: Retained<NSView>` 的内容对象。
- Keeps: `stats::build_content(MainThreadMarker) -> Retained<NSView>`, `update_layout()`, `refresh_data()`, `refresh_if_open()`, `report_text()`, `page_memory_total()`, `memory_pressure_level()`。
- Produces internally: `collect_snapshot() -> Result<StatsSnapshot, CollectError>`。

- [ ] **Step 1: 写进程列和区段帧的失败布局测试**

在 `view.rs` 定义纯 Rust 的 `Columns` 和 `columns(width, value_width)` 接口，并先写测试：

```rust
#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn process_columns_never_overlap_at_supported_widths() {
        for visible_width in [263.0, 280.0, 440.0, 519.0, 520.0, 640.0, 1200.0] {
            let c = columns(visible_width, 66.0);
            assert!(c.label_x >= 0.0);
            assert!(c.label_width > 20.0);
            assert!(c.bar_x >= c.label_x + c.label_width);
            assert!(c.bar_width >= 20.0);
            assert!(c.value_x >= c.bar_x + c.bar_width);
            assert!(c.value_x + c.value_width <= visible_width + 0.01);
        }
    }

    #[test]
    fn wide_layout_starts_at_520_points() {
        assert!(!LayoutMode::for_width(519.0).is_wide());
        assert!(LayoutMode::for_width(520.0).is_wide());
    }
}
```

- [ ] **Step 2: 确认布局测试失败**

Run: `cargo test -p shell-macos stats::view::layout_tests -- --nocapture`
Expected: 缺少 `columns`, `Columns`, `LayoutMode`，测试不能通过。

- [ ] **Step 3: 实现固定几何与真实字体测量**

`view.rs` 顶部统一引入本文件所需类型，后续步骤不另隐式增加依赖：

```rust
use super::chart::{bar_fraction, composition_parts, geometry, ChartPoint};
use super::model::{visible_processes, MemorySourceSummary, ProcessFlavor};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSBorderType, NSColor, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSScrollView, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
```

`LayoutMode` 只由可视内容宽度决定；进程列使用 18pt 水平边距、8pt 列间距和实际数值宽度：

```rust
#[derive(Clone, Copy)]
pub enum LayoutMode { Narrow, Wide }

impl LayoutMode {
    pub fn for_width(width: f64) -> Self {
        if width >= 520.0 { Self::Wide } else { Self::Narrow }
    }
    pub fn is_wide(self) -> bool { matches!(self, Self::Wide) }
}

#[derive(Clone, Copy, Debug)]
pub struct Columns {
    pub label_x: f64, pub label_width: f64,
    pub bar_x: f64, pub bar_width: f64,
    pub value_x: f64, pub value_width: f64,
}

pub fn columns(width: f64, measured_value_width: f64) -> Columns {
    let value_width = measured_value_width.max(52.0);
    let label_width = if width >= 520.0 { 160.0 } else { (width * 0.27).clamp(70.0, 108.0) };
    let gap = 8.0;
    let label_x = 18.0;
    let value_x = width - 18.0 - value_width;
    let bar_x = label_x + label_width + gap;
    let bar_width = (value_x - gap - bar_x).max(20.0);
    Columns { label_x, label_width, bar_x, bar_width, value_x, value_width }
}

fn trend_chart_rect(bounds: NSRect) -> NSRect {
    let width = bounds.size.width;
    if LayoutMode::for_width(width).is_wide() {
        let chart_group = (width - 36.0 - 24.0 - 150.0).max(120.0);
        NSRect::new(NSPoint::new(47.0, 44.0),
                    NSSize::new(chart_group - 29.0, 110.0))
    } else {
        NSRect::new(NSPoint::new(47.0, 42.0),
                    NSSize::new((width - 65.0).max(1.0), 96.0))
    }
}
```

进程数值字体固定为 11pt 等宽数字，280pt 窄抽屉中的标签列最小为 70pt；测试还使用 263pt 模拟常驻滚动条占位。`columns` 必须保证 `label + bar + value <= width`，不能靠文字重叠通过。

字体测量不使用字符估算：

```rust
unsafe fn text_size(text: &str, font: &NSFont) -> NSSize {
    let values: [&AnyObject; 1] = [font.as_ref()];
    let attrs = NSDictionary::from_slices(&[NSFontAttributeName], &values);
    NSString::from_str(text).sizeWithAttributes(Some(&attrs))
}
```

正文沿用系统字体；数值使用 `NSFont::monospacedDigitSystemFontOfSize_weight`。长文本用带截断段落样式的 `drawInRect_withAttributes`，右侧数值通过 `text_size` 计算真实起点。

- [ ] **Step 4: 实现四个视图与统一布局**

四个区段使用同一个 `SectionView` 类的四个独立实例；`drawRect` 只按 `SectionKind` 分派到四个独立绘制函数，布局、命中和状态仍各自独立：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKind { Summary, Trend, Composition, Processes }

pub struct SectionIvars { kind: SectionKind }

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SectionIvars]
    pub struct SectionView;

    impl SectionView {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool { Bool::YES }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            match self.ivars().kind {
                SectionKind::Summary => render_summary(self.bounds()),
                SectionKind::Trend => render_trend(self.bounds()),
                SectionKind::Composition => render_composition(self.bounds()),
                SectionKind::Processes => render_processes(self.bounds()),
            }
        }
    }

    unsafe impl NSObjectProtocol for SectionView {}
}

impl SectionView {
    fn new(mtm: MainThreadMarker, kind: SectionKind) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SectionIvars { kind });
        unsafe { msg_send![super(this), init] }
    }
}
```

`StatsContent` 是普通 Rust 所有权容器，四个子视图持有各自的 `Retained<SectionView>`；它本身不需要被 Objective-C retain：

```rust
pub struct StatsContent {
    pub root: Retained<NSView>,
    scroll: Retained<NSScrollView>,
    document: Retained<crate::shell::FlippedView>,
    summary: Retained<SectionView>,
    trend: Retained<SectionView>,
    composition: Retained<SectionView>,
    processes: Retained<SectionView>,
}

impl StatsContent {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let root = crate::shell::FlippedView::new(mtm);
        root.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 520.0)));
        root.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewHeightSizable);

        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 520.0)));
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&NSColor::whiteColor());
        scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewHeightSizable);
        root.addSubview(&scroll);

        let document = crate::shell::FlippedView::new(mtm);
        scroll.setDocumentView(Some(&document));
        let summary = SectionView::new(mtm, SectionKind::Summary);
        let trend = SectionView::new(mtm, SectionKind::Trend);
        let composition = SectionView::new(mtm, SectionKind::Composition);
        let processes = SectionView::new(mtm, SectionKind::Processes);
        document.addSubview(&summary);
        document.addSubview(&trend);
        document.addSubview(&composition);
        document.addSubview(&processes);

        let content = Self { root, scroll, document, summary, trend, composition, processes };
        content.relayout();
        content
    }

    pub fn relayout(&self) {
        let width = self.scroll.contentView().bounds().size.width;
        let mode = LayoutMode::for_width(width);
        let summary_h = 94.0;
        let trend_h = if mode.is_wide() { 180.0 } else { 194.0 };
        let composition_h = if mode.is_wide() { 92.0 } else { 108.0 };
        let (row_count, can_expand) = process_layout_counts();
        let process_h = process_height(row_count, can_expand);
        let frames = [
            (&self.summary, 0.0, summary_h),
            (&self.trend, summary_h, trend_h),
            (&self.composition, summary_h + trend_h, composition_h),
            (&self.processes, summary_h + trend_h + composition_h, process_h),
        ];
        for (view, y, height) in frames {
            view.setFrame(NSRect::new(NSPoint::new(0.0, y), NSSize::new(width, height)));
        }
        let total_h = summary_h + trend_h + composition_h + process_h;
        self.document.setFrame(NSRect::new(NSPoint::new(0.0, 0.0),
            NSSize::new(width, total_h.max(self.scroll.bounds().size.height))));
    }

    pub fn redraw(&self) {
        self.summary.setNeedsDisplay(true);
        self.trend.setNeedsDisplay(true);
        self.composition.setNeedsDisplay(true);
        self.processes.setNeedsDisplay(true);
    }
}

fn process_layout_counts() -> (usize, bool) {
    super::STATS.with(|slot| {
        let state = slot.borrow();
        let Some(snapshot) = state.snapshot.as_ref() else { return (0, false); };
        let total = visible_processes(snapshot, state.filter).len();
        let visible = if state.expanded { total } else { total.min(3) };
        (visible, total > 3)
    })
}

const PROCESS_ROWS_TOP: f64 = 36.0;
const PROCESS_ROW_H: f64 = 28.0;
const PROCESS_EXPAND_H: f64 = 24.0;

fn process_height(row_count: usize, can_expand: bool) -> f64 {
    PROCESS_ROWS_TOP + row_count as f64 * PROCESS_ROW_H
        + if can_expand { PROCESS_EXPAND_H } else { 0.0 } + 14.0
}
```

`stats.rs` 用以下全局容器替换旧 `StatsState/StatsContent` 布局，所有区段都位于同一个滚动 document 中，抽屉标题栏仍由 `DrawerShell` 持有：

```rust
thread_local! {
    static STATS: RefCell<DashboardState> = RefCell::new(DashboardState::default());
    static WINDOW: RefCell<Option<view::StatsContent>> = const { RefCell::new(None) };
    static LAST_REFRESH: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub fn build_content(mtm: MainThreadMarker) -> Retained<NSView> {
    WINDOW.with(|w| {
        let mut slot = w.borrow_mut();
        if slot.is_none() { *slot = Some(view::StatsContent::new(mtm)); }
        slot.as_ref().unwrap().root.clone()
    })
}

pub fn update_layout() {
    WINDOW.with(|w| {
        if let Some(content) = w.borrow().as_ref() { content.relayout(); }
    });
}
```

`update_layout` 不重新采样；`LAST_REFRESH` 在 Task 4 中继续限制可见面板为 1 秒，Task 6 再由统一调度替代。

- [ ] **Step 5: 实现数值采集并替换旧 Row 字符串数据源**

删除旧 `Row`, `StatsState`, `StatsTabs`, `StatsList`, `ROW_H`, `TAB_H`, `render_tabs`, `render_rows`, `switch_tab` 和旧 `row_count`，让 `DashboardState + StatsContent` 成为唯一数据源与视图树；旧预览函数同步删除，由本任务的新预览取代。

把 `footprint`/`rss` 的结果包装为 `MemoryReading`，新增：

```rust
fn mem(pid: i32) -> Option<MemoryReading> {
    footprint(pid).map(|bytes| MemoryReading { bytes, source: MemorySource::PhysFootprint })
        .or_else(|| rss(pid).map(|bytes| MemoryReading { bytes, source: MemorySource::Rss }))
}

pub fn try_memory_pressure_level() -> Option<i32> {
    let mut value = 1;
    let mut len = std::mem::size_of::<i32>();
    let result = unsafe { libc::sysctlbyname(
        b"kern.memorystatus_vm_pressure_level\0".as_ptr() as *const _,
        &mut value as *mut _ as *mut _, &mut len, std::ptr::null_mut(), 0,
    ) };
    (result == 0).then_some(value)
}

pub fn memory_pressure_level() -> i32 {
    try_memory_pressure_level().unwrap_or(1) // 休眠逻辑原有回退保持不变
}
```

`collect_snapshot` 必须按以下顺序完成：

1. 一次遍历 `sh.tabs`，收集 `RawTab { title, pid }`；`pid=None` 的休眠标签不加入读取集合。
2. 从首个可用 WebView 读取 GPU、Network、Model PID，加上 `getpid()` 形成 `KernelProcess` 列表。
3. 对内核和网页 PID 的并集去重后各调用一次 `mem(pid)`，成功结果进入 `HashMap<i32, MemoryReading>`。
4. 调用 `aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, tabs, &readings, try_memory_pressure_level())`。
5. 任何需要的 PID 读取失败都返回 `CollectError::MissingReading(pid)`，不能用 0 填充。

刷新入口统一提交有效快照：

```rust
fn refresh() {
    match collect_snapshot() {
        Ok(snapshot) => STATS.with(|s| s.borrow_mut().accept(snapshot)),
        Err(_) => STATS.with(|s| s.borrow_mut().reject_sample()),
    }
    update_layout();
    WINDOW.with(|w| {
        if let Some(content) = w.borrow().as_ref() { content.redraw(); }
    });
}
```

`page_memory_total()` 仍供休眠使用，但内部使用 `mem(pid).map(|m| m.bytes).unwrap_or(0)`，保持原有预算行为；不要在这里追加趋势或触发绘制。`report_text()` 改为输出 `[内核共享]`、`[网页]`、总量、来源口径和每个数值进程，共享行附关联标签数。

- [ ] **Step 6: 绘制总览、趋势、构成和 Top 3**

每个视图的 `drawRect` 通过 `STATS.with(|s| ...)` 只读状态。圆点和数值格式由下列确定辅助函数提供：

```rust
fn fill_circle(point: ChartPoint, radius: f64, color: &NSColor) {
    color.setFill();
    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(point.x - radius, point.y - radius),
        NSSize::new(radius * 2.0, radius * 2.0),
    )).fill();
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    }
}

fn fmt_delta(delta: i128) -> String {
    let sign = if delta > 0 { "+" } else if delta < 0 { "−" } else { "" };
    format!("{}{}", sign, fmt_bytes(delta.unsigned_abs().min(u64::MAX as u128) as u64))
}

fn fmt_axis(bytes: u64, use_gb: bool) -> String {
    if use_gb { format!("{:.1}", bytes as f64 / (1u64 << 30) as f64) }
    else { format!("{:.0}", bytes as f64 / (1u64 << 20) as f64) }
}

fn clock_text(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs()
        as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::localtime_r(&seconds, &mut local) };
    if result.is_null() {
        "时间不可用".into()
    } else {
        format!("{:02}:{:02}:{:02}", local.tm_hour, local.tm_min, local.tm_sec)
    }
}
```

趋势绘制直接消费 Task 2 的几何：

```rust
if let Some(g) = geometry(&state.history, chart_width, chart_height) {
    for segment in &g.segments {
        if segment.points.len() == 1 {
            fill_circle(segment.points[0], 3.0, &NSColor::systemBlueColor());
            continue;
        }
        let path = NSBezierPath::bezierPath();
        path.moveToPoint(NSPoint::new(segment.points[0].x, segment.points[0].y));
        for point in &segment.points[1..] {
            path.lineToPoint(NSPoint::new(point.x, point.y));
        }
        NSColor::systemBlueColor().setStroke();
        path.setLineWidth(2.0);
        path.stroke();
    }
}
```

总览必须显示 `snapshot.total_bytes()`、来源文案、压力和 `history.summary()`；无快照时显示「正在读取进程数据」。`stale=true` 且有快照时显示「部分数据暂不可用 · 显示上一有效快照」，不追加新点。来源映射固定为 `Actual → 实际内存`、`Rss → 常驻内存（RSS）`、`Mixed → 内存（含 RSS 估算）`；压力映射为 `Some(1) → 正常`、`Some(2) → 警告`、`Some(4) → 严重`、其他值或 `None → 不可用`。

趋势纵轴依次绘制 `Scale.ticks`，`max_bytes >= 1 GB` 时全部用 GB，否则全部用 MB。积满窗口时横轴为「10 分钟前 / 5 分钟前 / 现在」；未积满时左端为「记录开始」，中点与右端使用真实本地 `HH:mm:ss`。净变化标题由 `Baseline` 决定，数值使用 `fmt_delta`。

窄屏总览把净变化放在大数字下一行；宽屏总览把大数字放左侧、口径与压力放右侧。窄屏趋势统计在图下三项均分剩余宽度；宽屏使用 `trend_chart_rect` 左侧绘图，并把三项统计放进右侧 150pt 纵列。窄屏构成按「比例条在上、双列图例在下」绘制；宽屏把比例条放左半栏、图例放右半栏。四个绘制函数都必须从 `LayoutMode::for_width(bounds.size.width)` 取模式，不能读取窗口总宽。

构成用 `composition_parts(kernel_total, pages_total)` 计算分段宽度。进程区使用 `visible_processes(snapshot, state.filter)`，默认 `.take(3)`，展开后取全部；条形用 `bar_fraction(row.bytes, first_row.bytes)`，不是字符串长度或独立刻度。共享网页名称格式为 `首个标题 · N 个标签共享`。筛选后的总数大于 3 时显示底部按钮：未展开写「查看全部 {total} 个进程 →」，已展开写「收起」；总数不超过 3 时不占用按钮行。

颜色固定：本体 `systemBlueColor`，GPU `systemIndigoColor`，Network/Model `systemGrayColor`；网页和网页构成统一调用 `NSColor::colorWithSRGBRed_green_blue_alpha(0.25, 0.78, 0.88, 1.0)`，不依赖可选的系统青色 API。内核构成使用系统蓝。

- [ ] **Step 7: 加入六种宽度的离屏预览并运行**

把旧 `render_preview_png` 移到 `view.rs`，构造内核、共享网页、长中文标题、长英文进程名、RSS 标记等固定 fixture，并分别覆盖无样本、单样本、完整历史、超过 30 秒断线、读取失败沿用旧快照、压力正常/警告/严重/不可用。六种宽度各输出一张基础图，其余状态使用默认 440pt 单独输出，文件名在基础名后追加 `-empty`、`-single`、`-gap`、`-stale`、`-pressure-warning` 等状态后缀。基础图分别用 280、440、519、520、640、1200pt 渲染到：

```text
/tmp/lite-stats-280.png
/tmp/lite-stats-440.png
/tmp/lite-stats-519.png
/tmp/lite-stats-520.png
/tmp/lite-stats-640.png
/tmp/lite-stats-1200.png
```

Run:

```bash
cargo test -p shell-macos stats::view -- --nocapture
cargo test -p shell-macos stats::view::preview::render_preview_png -- --ignored --nocapture
```

每个 fixture 在渲染前调用下面的幂等断言，并额外把一个 280pt fixture 的 `scroll.setAutohidesScrollers(false)`，以实际可视宽度重新布局：

```rust
fn assert_layout_idempotent(content: &StatsContent) {
    content.relayout();
    let before = [content.summary.frame(), content.trend.frame(),
                  content.composition.frame(), content.processes.frame()];
    content.relayout();
    content.relayout();
    let after = [content.summary.frame(), content.trend.frame(),
                 content.composition.frame(), content.processes.frame()];
    assert_eq!(before, after);
    for pair in before.windows(2) {
        assert!((pair[0].origin.y + pair[0].size.height - pair[1].origin.y).abs() < 0.01);
    }
}
```

Expected: 布局断言通过；命令输出六张基础 PNG 和各状态 PNG 的实际路径；测试进程不创建可见窗口。人工复核时重点看长文本、数值右缘、双栏断点和滚动条占位。

- [ ] **Step 8: 提交本任务**

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/stats/view.rs
git diff --cached --name-only
git commit -m "feat(macos): 状态抽屉改为原生内存仪表盘"
```

---

### Task 5: 筛选、展开、进程提示与趋势悬停

**Files:**
- Modify: `crates/shell-macos/src/stats/model.rs`
- Modify: `crates/shell-macos/src/stats/view.rs`
- Modify: `crates/shell-macos/src/stats.rs`

**Interfaces:**
- Produces: `DashboardState::set_filter(ProcessFilter)`, `toggle_expanded()`, `set_hover_x(Option<f64>)`。
- Produces: `ProcessHit::{Filter(ProcessFilter), ToggleExpanded, Row(usize), None}` 与 `process_hit(point, width, row_count, can_expand)`。
- Produces: 父模块 `set_filter`, `toggle_process_expansion`, `set_trend_hover`，由视图鼠标回调调用。
- Consumes: `nearest(&ChartGeometry, x)` 和 `visible_processes`。

- [ ] **Step 1: 写状态保持与进程命中的失败测试**

在 `model.rs` 添加：

```rust
#[test]
fn interactions_survive_new_snapshots_and_hover_is_transient() {
    let mut state = DashboardState::default();
    state.set_filter(ProcessFilter::Web);
    state.toggle_expanded();
    state.set_hover_x(Some(42.0));
    let kernel = vec![KernelProcess { pid: 10, flavor: ProcessFlavor::Browser }];
    let readings = HashMap::from([(10, MemoryReading {
        bytes: 80 * 1024 * 1024, source: MemorySource::PhysFootprint,
    })]);
    let snapshot = aggregate_snapshot(Instant::now(), SystemTime::now(), kernel, vec![],
                                      &readings, Some(1)).unwrap();
    state.accept(snapshot);
    assert_eq!(state.filter, ProcessFilter::Web);
    assert!(state.expanded);
    state.set_hover_x(None);
    assert_eq!(state.hover_x, None);
}
```

在 `view.rs` 为 `process_hit` 添加固定几何测试，坐标直接使用绘制共用的常量：

```rust
#[test]
fn process_hit_matches_filter_rows_and_expander() {
    let width = 440.0;
    let filter_x = width - 18.0 - 150.0;
    assert_eq!(process_hit((filter_x + 25.0, 20.0), width, 3, true),
               ProcessHit::Filter(ProcessFilter::All));
    assert_eq!(process_hit((filter_x + 75.0, 20.0), width, 3, true),
               ProcessHit::Filter(ProcessFilter::Kernel));
    assert_eq!(process_hit((filter_x + 125.0, 20.0), width, 3, true),
               ProcessHit::Filter(ProcessFilter::Web));
    assert_eq!(process_hit((30.0, PROCESS_ROWS_TOP + 14.0), width, 3, true),
               ProcessHit::Row(0));
    assert_eq!(process_hit((30.0, PROCESS_ROWS_TOP + 2.0 * PROCESS_ROW_H + 14.0), width, 3, true),
               ProcessHit::Row(2));
    let expand_y = PROCESS_ROWS_TOP + 3.0 * PROCESS_ROW_H + 12.0;
    assert_eq!(process_hit((30.0, expand_y), width, 3, true), ProcessHit::ToggleExpanded);
    assert_eq!(process_hit((5.0, 5.0), width, 3, true), ProcessHit::None);
    assert_eq!(process_hit((30.0, expand_y), width, 0, false), ProcessHit::None);
}
```

- [ ] **Step 2: 运行测试并确认交互方法未实现**

Run: `cargo test -p shell-macos stats:: -- --nocapture`
Expected: 编译失败，缺少 `set_filter`, `toggle_expanded`, `set_hover_x`, `process_hit`。

- [ ] **Step 3: 实现状态方法与命中模型**

```rust
impl DashboardState {
    pub fn set_filter(&mut self, filter: ProcessFilter) {
        self.filter = filter;
        self.expanded = false;
    }
    pub fn toggle_expanded(&mut self) { self.expanded = !self.expanded; }
    pub fn set_hover_x(&mut self, x: Option<f64>) { self.hover_x = x; }
}
```

筛选切换时收起列表是确定行为，避免从「全部展开」切到「网页」后留下不符合 Top 3 设计的长列表；之后的新快照只调用 `accept`，不重置筛选和展开状态。

`process_hit` 使用与 Task 4 相同的常量，完整命中规则为：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessHit {
    Filter(ProcessFilter),
    ToggleExpanded,
    Row(usize),
    None,
}

pub fn process_hit(
    point: (f64, f64),
    width: f64,
    row_count: usize,
    can_expand: bool,
) -> ProcessHit {
    let (x, y) = point;
    let filter_x = width - 18.0 - 150.0;
    if (8.0..30.0).contains(&y) && x >= filter_x && x <= filter_x + 150.0 {
        let index = ((x - filter_x) / 50.0).floor().clamp(0.0, 2.0) as usize;
        return ProcessHit::Filter([ProcessFilter::All, ProcessFilter::Kernel,
                                   ProcessFilter::Web][index]);
    }
    let rows_bottom = PROCESS_ROWS_TOP + row_count as f64 * PROCESS_ROW_H;
    if can_expand && y >= rows_bottom && y <= rows_bottom + PROCESS_EXPAND_H {
        return ProcessHit::ToggleExpanded;
    }
    if y >= PROCESS_ROWS_TOP && y < rows_bottom {
        return ProcessHit::Row(((y - PROCESS_ROWS_TOP) / PROCESS_ROW_H).floor() as usize);
    }
    ProcessHit::None
}
```

父模块动作只改状态并重绘必要视图：

```rust
pub(super) fn set_trend_hover(x: Option<f64>) {
    STATS.with(|s| s.borrow_mut().set_hover_x(x));
    WINDOW.with(|w| if let Some(c) = w.borrow().as_ref() { c.redraw_trend(); });
}

pub(super) fn set_filter(filter: ProcessFilter) {
    STATS.with(|s| s.borrow_mut().set_filter(filter));
    update_layout();
    WINDOW.with(|w| if let Some(c) = w.borrow().as_ref() { c.redraw_processes(); });
}

pub(super) fn toggle_process_expansion() {
    STATS.with(|s| s.borrow_mut().toggle_expanded());
    update_layout();
    WINDOW.with(|w| if let Some(c) = w.borrow().as_ref() { c.redraw_processes(); });
}
```

为 `StatsContent` 增加定向重绘，避免悬停时重绘整个仪表盘：

```rust
impl StatsContent {
    pub fn redraw_trend(&self) { self.trend.setNeedsDisplay(true); }
    pub fn redraw_processes(&self) { self.processes.setNeedsDisplay(true); }
}
```

- [ ] **Step 4: 接入原生跟踪区域和鼠标事件**

在 `view.rs` 的既有 import 中追加 `nearest`、`MemorySource`、`ProcessFilter`，并从 `objc2_app_kit` 追加 `NSEvent`, `NSTrackingArea`, `NSTrackingAreaOptions`。趋势绘制和命中必须共用 Task 4 已定义的 `trend_chart_rect`，避免视觉位置与鼠标位置各算一遍：

`render_trend` 中传给 `geometry` 的宽高必须取自 `trend_chart_rect(self.bounds())`。`SectionView` 的跟踪区域沿用 `hover.rs` 的现有写法，但增加 `MouseMoved`，并且只在 `kind` 为 `Trend` 或 `Processes` 时安装：

```rust
let options = NSTrackingAreaOptions::MouseEnteredAndExited
    | NSTrackingAreaOptions::MouseMoved
    | NSTrackingAreaOptions::ActiveAlways
    | NSTrackingAreaOptions::InVisibleRect;
let area = NSTrackingArea::initWithRect_options_owner_userInfo(
    mtm.alloc(), self.bounds(), options, Some(owner), None,
);
self.addTrackingArea(&area);
```

`SectionKind::Trend` 的 `mouseMoved` 把窗口坐标转换为区段本地坐标，先检查点是否落在 `trend_chart_rect` 的 min/max x、y 内，再调用 `set_trend_hover(Some(point.x - chart.origin.x))`；不在图内或 `mouseExited` 时调用 `set_trend_hover(None)`。绘制时使用同一个矩形和 `ChartGeometry`，用 `nearest` 找点，画 1pt 竖线，并显示 `clock_text(point.sample.wall_time) + fmt_bytes(point.sample.total_bytes)`；不能拿 `Instant` 当时钟时间。

`SectionKind::Processes` 的 `mouseDown` 消费 `process_hit`：筛选调用 `set_filter`，底部调用 `toggle_process_expansion`，`Row` 不触发页面导航。`mouseMoved` 命中行时用 `setToolTip` 显示 `PID`、完整进程名、所有关联标签和 `phys_footprint/RSS`；命中空白时清空提示，离开区段时也清空。筛选和展开后的 `relayout` 会更新区段 frame，`updateTrackingAreas` 按新 bounds 重建跟踪区域，不创建第二个定时器。

- [ ] **Step 5: 运行交互测试与离屏预览**

Run:

```bash
cargo test -p shell-macos stats:: -- --nocapture
cargo test -p shell-macos stats::view::preview::render_preview_png -- --ignored --nocapture
```

Expected: 所有状态与命中测试通过；预览增加一个「网页筛选 + 展开」fixture 和一个「趋势悬停」fixture，二者均不上屏。

- [ ] **Step 6: 提交本任务**

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/stats/model.rs crates/shell-macos/src/stats/view.rs
git diff --cached --name-only
git commit -m "feat(macos): 添加状态图表筛选展开与悬停读数"
```

---

### Task 6: 打开高频、关闭低频的采样调度与自检

**Files:**
- Modify: `crates/shell-macos/src/stats.rs`
- Modify: `crates/shell-macos/src/shell.rs:1862`
- Modify: `crates/shell-macos/examples/stats_selftest.rs`

**Interfaces:**
- Produces: `stats::tick()`，替代 `refresh_if_open()`。
- Keeps: `refresh_data()` 作为 Shell 打开抽屉时的立即采样入口。
- Produces diagnostics: `#[doc(hidden)] debug_counters() -> (usize, u64)`，依次返回历史样本数和累计状态视图重绘请求次数，供不上屏自检使用。
- Consumes: `DashboardState::accept/reject_sample` 与现有 0.3 秒 `Shell::poll_current()`。

- [ ] **Step 1: 写调度边界的失败测试**

调度核心直接接收相对 `Duration`，生产代码再包装 `Instant`，避免单元测试等待真实秒数：

```rust
#[cfg(test)]
mod schedule_tests {
    use super::*;

    #[test]
    fn visible_and_hidden_have_independent_deadlines() {
        assert!(!due_at(None, Duration::from_secs(9), false));
        assert!(due_at(None, Duration::from_secs(10), false));
        let sampled_at_10 = Some(Duration::from_secs(10));
        assert!(!due_at(sampled_at_10, Duration::from_millis(10_900), true));
        assert!(due_at(sampled_at_10, Duration::from_secs(11), true));
        let sampled_at_11 = Some(Duration::from_secs(11));
        assert!(!due_at(sampled_at_11, Duration::from_secs(20), false));
        assert!(due_at(sampled_at_11, Duration::from_secs(21), false));
    }
}
```

- [ ] **Step 2: 确认调度测试失败**

Run: `cargo test -p shell-macos stats::schedule_tests -- --nocapture`
Expected: 缺少 `due_at`。

- [ ] **Step 3: 实现统一采样入口**

纯到期判断和生产调度状态只有这一套接口：

```rust
fn due_at(last: Option<Duration>, elapsed: Duration, visible: bool) -> bool {
    let interval = if visible { Duration::from_secs(1) } else { Duration::from_secs(10) };
    match last {
        Some(last) => elapsed.saturating_sub(last) >= interval,
        None => elapsed >= Duration::from_secs(10),
    }
}

struct SamplingSchedule {
    started_at: Instant,
    last_elapsed: Option<Duration>,
}

impl SamplingSchedule {
    fn new() -> Self {
        Self { started_at: Instant::now(), last_elapsed: None }
    }
}

thread_local! {
    static SCHEDULE: RefCell<SamplingSchedule> = RefCell::new(SamplingSchedule::new());
    static REDRAWS: Cell<u64> = const { Cell::new(0) };
}

#[doc(hidden)]
pub fn debug_counters() -> (usize, u64) {
    let samples = STATS.with(|s| s.borrow().history.len());
    let redraws = REDRAWS.with(Cell::get);
    (samples, redraws)
}
```

统一入口：

```rust
pub fn tick() {
    let visible = with_shell(|sh| !sh.stats_drawer.isHidden()).unwrap_or(false);
    SCHEDULE.with(|schedule| {
        let mut schedule = schedule.borrow_mut();
        let elapsed = schedule.started_at.elapsed();
        if !due_at(schedule.last_elapsed, elapsed, visible) { return; }
        schedule.last_elapsed = Some(elapsed);
        drop(schedule);
        sample_and_maybe_redraw(visible);
    });
}

pub fn refresh_data() {
    SCHEDULE.with(|s| {
        let mut s = s.borrow_mut();
        let elapsed = s.started_at.elapsed();
        s.last_elapsed = Some(elapsed);
    });
    sample_and_maybe_redraw(true);
}

fn sample_and_maybe_redraw(redraw: bool) {
    match collect_snapshot() {
        Ok(snapshot) => STATS.with(|s| s.borrow_mut().accept(snapshot)),
        Err(_) => STATS.with(|s| s.borrow_mut().reject_sample()),
    }
    if redraw {
        REDRAWS.with(|n| n.set(n.get() + 1));
        update_layout();
        WINDOW.with(|w| if let Some(c) = w.borrow().as_ref() { c.redraw(); });
    }
}
```

`sample_and_maybe_redraw(false)` 仍更新内存快照和历史，但不能调用 `update_layout`、`setNeedsDisplay` 或任何绘制函数。失败样本只设置 `stale`，不追加历史。接入 `SCHEDULE` 后删除旧 `LAST_REFRESH` 和旧 `refresh()` 节流实现，避免两个采样时钟并存。

- [ ] **Step 4: 修改 Shell 的唯一轮询调用**

把 `crates/shell-macos/src/shell.rs:1862` 的：

```rust
crate::stats::refresh_if_open();
```

改为：

```rust
crate::stats::tick();
```

保留 `shell.rs:1401` 的 `refresh_data()`，它负责重新打开时立即采样。删除旧 `refresh_if_open()`，避免以后误用绕过后台采样。

- [ ] **Step 5: 更新不上屏自检**

将 `stats_selftest.rs` 的就绪判断改为：

```rust
let ready = wait_until(&sh, 10.0, || {
    stats::report_text().contains("[网页]") && stats::page_memory_total() > 0
});
```

在自检顶部把 `std::time` 导入扩展为 `Duration, Instant, SystemTime, UNIX_EPOCH`，并加入只遍历本次临时 HOME 的文件指纹函数：

```rust
fn file_fingerprint(root: &std::path::Path)
    -> std::collections::BTreeMap<std::path::PathBuf, (u64, SystemTime)>
{
    fn visit(dir: &std::path::Path, root: &std::path::Path,
             out: &mut std::collections::BTreeMap<std::path::PathBuf, (u64, SystemTime)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                visit(&path, root, out);
            } else if kind.is_file() {
                let metadata = entry.metadata().unwrap();
                out.insert(path.strip_prefix(root).unwrap().to_path_buf(),
                           (metadata.len(), metadata.modified().unwrap_or(UNIX_EPOCH)));
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    visit(root, root, &mut out);
    out
}
```

广告规则初始化完成且进程报告已就绪后、首次主动采样前取 `let files_before = file_fingerprint(&root);`。在现有报告与进程断言之后加入真实调度检查：

```rust
let (before_samples, before_redraws) = stats::debug_counters();
sh.stats_drawer.setHidden(false);
stats::refresh_data();
let (open_samples, open_redraws) = stats::debug_counters();
assert_eq!(open_samples, before_samples + 1, "打开必须立即追加有效样本");
assert_eq!(open_redraws, before_redraws + 1, "打开必须重绘一次");

sh.stats_drawer.setHidden(true);
let (hidden_samples, hidden_redraws) = stats::debug_counters();
let hidden_until = Instant::now() + Duration::from_secs(11);
while Instant::now() < hidden_until {
    sh.poll_current();
    pump(0.05);
}
let (after_samples, after_redraws) = stats::debug_counters();
assert!(after_samples >= hidden_samples + 1, "关闭后十秒仍记录总量");
assert_eq!(after_redraws, hidden_redraws, "关闭后不得重绘");

sh.stats_drawer.setHidden(false);
stats::refresh_data();
let (reopened_samples, _) = stats::debug_counters();
assert_eq!(reopened_samples, after_samples + 1, "重开不等待下一秒");
```

如果运行环境恰好有进程读取失败，以上计数断言会合法失败；自检应先通过 `report_text()` 确认完整快照，并把失败信息打印为「进程读取不完整」，不能通过把失败样本算作 0 来消除偶发失败。

无落盘断言放在所有调度检查之后、退出之前：

```rust
let files_after = file_fingerprint(&root);
assert_eq!(files_after, files_before, "状态采样不得创建或修改历史文件");
sh.stats_drawer.setHidden(true);
assert!(!sh.window.isVisible());
```

最后的 `ok` 还必须包含 `files_after == files_before` 的已计算布尔值；自检打印「无状态历史落盘」后再退出。

- [ ] **Step 6: 运行调度、自检与休眠回归**

Run:

```bash
cargo test -p shell-macos stats:: -- --nocapture
cargo run -p shell-macos --example stats_selftest
cargo run -p shell-macos --example tab_sleep_selftest
```

Expected:

- 调度测试通过，1 秒和 10 秒边界无需真实等待。
- 状态自检输出 `[网页]`，包含总量与共享标签数，后台有新增样本、零新增重绘、无历史文件变化。
- 状态自检与后台标签休眠自检均退出码 0，所有窗口始终不可见。

- [ ] **Step 7: 提交本任务**

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/shell.rs crates/shell-macos/examples/stats_selftest.rs
git diff --cached --name-only
git commit -m "feat(macos): 状态趋势支持关闭时低频采样"
```

---

### Task 7: 全量验证与交付检查

**Files:**
- Verify only: `crates/shell-macos/src/stats.rs`
- Verify only: `crates/shell-macos/src/stats/chart.rs`
- Verify only: `crates/shell-macos/src/stats/model.rs`
- Verify only: `crates/shell-macos/src/stats/view.rs`
- Verify only: `crates/shell-macos/src/shell.rs`
- Verify only: `crates/shell-macos/examples/stats_selftest.rs`

**Interfaces:**
- Consumes: Tasks 1～6 的全部公开接口。
- Produces: 可复核的命令输出、离屏 PNG 和干净的验证结论；本任务不预先安排功能改动。

- [ ] **Step 1: 检查格式和全部目标编译**

Run:

```bash
cargo fmt --all -- --check
cargo check -p shell-macos --all-targets
```

Expected: 两条命令均退出码 0。`cargo check --all-targets` 必须包含 examples，不能只跑 `cargo test` 来推断 example 没有警告或接口错误。若格式检查只命中并行会话的未提交文件，记录文件归属并用 `git diff --check` 与本次文件的 `rustfmt --check` 分开验证，不得为重排无关代码而修改它们。

- [ ] **Step 2: 运行状态相关测试与自检**

Run:

```bash
cargo test -p shell-macos stats:: -- --nocapture
cargo run -p shell-macos --example stats_selftest
cargo run -p shell-macos --example tab_sleep_selftest
```

Expected: 全部通过；保存完整输出作为交付证据。若失败，交付报告必须列出失败测试和原始错误，不能宣称完成。

- [ ] **Step 3: 生成并复核离屏视觉结果**

Run: `cargo test -p shell-macos stats::view::preview::render_preview_png -- --ignored --nocapture`

Expected: 重新生成 280、440、519、520、640、1200pt 六张基础预览，以及筛选展开、悬停、空状态、读取失败、断线、压力警告等 fixture。逐项核对：

- 280pt 无标签、条形和数值重叠，三项统计不越界。
- 519/520pt 按断点切换，520pt 起确实使用双栏。
- 超宽状态数值右缘稳定，长标题有完整悬停信息。
- 无样本不画零线，单样本只画点，断线不被连接。
- RSS 与读取失败有明确文案，正常增长没有误导性红色报警。

- [ ] **Step 4: 核对提交边界与工作区归属**

Run:

```bash
git log -6 --oneline
git status --short
git diff --check
```

Expected: 本功能的 6 个提交各自只包含计划列出的文件；站点图标、收藏栏和其他并行改动仍保留且未被混入。`git diff --check` 不报告本功能引入的空白错误。

- [ ] **Step 5: 报告真实交付状态**

交付说明必须包含：

1. 已实现的图表与交互。
2. 采样窗口、后台节奏和内存-only 历史。
3. 实际运行过的命令及结果。
4. 离屏预览路径。
5. 尚未由用户可见窗口人工确认的项目；只能请用户截图复核，不能擅自启动窗口、点击或截图。
