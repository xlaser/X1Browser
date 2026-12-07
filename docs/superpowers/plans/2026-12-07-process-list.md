# 状态抽屉进程区：折叠行数、名称列宽与排序 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 进程区折叠时最多显示 5 行、名称列显著加宽，并可在按内存与按名称之间排序，两者都支持正序与倒序。

**Architecture:** 排序是纯模型概念（`model.rs` 的 `ProcessSort` 与 `visible_processes`），界面只负责标题行内的文字控件与命中。列宽、行起始位置、控件几何都是抽屉宽度的纯函数，放在 `view.rs`；`stats.rs` 只新增一个切换排序的动作。

**Tech Stack:** Rust 2021、objc2 0.6、objc2-foundation 0.3（`NSString.localizedStandardCompare`）、既有 `NSView` 绘制、离屏预览与不上屏自检。

**设计依据:** `docs/superpowers/specs/2026-12-07-process-list-design.md`

## Global Constraints

- 折叠时最多显示 5 行；超过 5 行才出现「查看全部 N 个进程 → / 收起」。
- 名称列宽：窄屏 `clamp(available × 0.60, 88, 190)`，宽屏 `clamp(available × 0.40, 190, 260)`，`available = value_x - 8 - 26`。
- 默认按内存降序；名称默认升序；点击已激活项翻转方向。
- 名称比较用 `NSString.localizedStandardCompare`；名称或内存相同时按 PID 升序。
- 条形基准是筛选后全部行里的最大值。
- 折叠且按内存降序时标题为「高占用进程」，其余为「进程明细」。
- 排序控件在标题行、筛选控件左侧，两组间隔 20pt；标题右侧放不下时退到第二行，进程行下移 22pt。
- 排序方式只驻留内存，不写任何文件；切换排序不采样、不重排布局。
- 不改内存口径、共享 PID 去重、采样调度和按变化重绘的规则。
- 工作区直接在 `main` 实施已获许可；每个提交只暂存本任务文件，提交前核对 `git diff --cached --name-only`。
- `stats` 的四个源文件可以整体 `rustfmt`；example 文件只手改本次的代码段（直接运行 rustfmt 会连带重排它引入的十几个源码模块）。

## File Structure

- Modify `crates/shell-macos/Cargo.toml`：`objc2-foundation` 显式加上 `"NSObjCRuntime"`（该开关已被依赖间接打开，这里只是声明我们直接用到的接口；不改变锁文件）。
- Modify `crates/shell-macos/src/stats/model.rs`：`ProcessSortKey`、`ProcessSort`、`DashboardState.sort`、带排序的 `visible_processes`。
- Modify `crates/shell-macos/src/stats/view.rs`：列宽、折叠行数、条形基准、排序控件几何与绘制、行起始位置、显示键、预览样本。
- Modify `crates/shell-macos/src/stats.rs`：`set_sort`、导出 `ProcessSort`、显示键比较传入排序。
- Modify `crates/shell-macos/examples/stats_selftest.rs`：切换排序不采样的断言。

---

### Task 1: 排序模型

**Files:**
- Modify: `crates/shell-macos/Cargo.toml`
- Modify: `crates/shell-macos/src/stats/model.rs`
- Modify: `crates/shell-macos/src/stats/view.rs`（仅 `visible_processes`、`process_display`、`process_content_changed` 的签名与调用点，先传默认排序，行为不变）
- Modify: `crates/shell-macos/src/stats.rs`（仅 `process_content_changed` 的调用点）

**Interfaces:**
- Produces: `ProcessSortKey::{Memory, Name}` 与 `ProcessSortKey::ALL: [ProcessSortKey; 2]`。
- Produces: `ProcessSort { key: ProcessSortKey, descending: bool }`，`Default` 为 `BY_MEMORY`；常量 `BY_MEMORY`、`BY_NAME`；`ProcessSort::default_for(key)`；`ProcessSort::clicked(self, key) -> ProcessSort`。
- Produces: `DashboardState.sort: ProcessSort` 与 `DashboardState::set_sort(&mut self, sort)`。
- Changes: `visible_processes(snapshot, filter, sort) -> Vec<&ProcessMetric>`。
- Changes: `process_display(snapshot, filter, shown, sort)`。
- Changes: `process_content_changed(old, new, filter, expanded, sort) -> bool`。

- [x] **Step 1: 写排序与点击语义的失败测试**

在 `model.rs` 的 `tests` 模块里加一个带 PID 的快照构造，再写两个测试：

```rust
    /// 测试快照：本体之外再给若干网页进程，每项是 (PID, 名称, MB)。
    fn sorted_snapshot_for_test(web: &[(i32, &str, u64)]) -> StatsSnapshot {
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let tabs = web
            .iter()
            .map(|(pid, title, _)| RawTab {
                title: (*title).to_string(),
                pid: Some(*pid),
            })
            .collect();
        let mut readings = HashMap::from([(10, reading(70))]);
        for (pid, _, mb) in web {
            readings.insert(*pid, reading(*mb));
        }
        aggregate_snapshot(SystemTime::now(), kernel, tabs, &readings, Some(1)).unwrap()
    }

    fn names_of(snapshot: &StatsSnapshot, sort: ProcessSort) -> Vec<&str> {
        visible_processes(snapshot, ProcessFilter::All, sort)
            .into_iter()
            .map(|process| process.display_name.as_str())
            .collect()
    }

    #[test]
    fn processes_sort_by_memory_and_name_in_both_directions() {
        let snapshot = sorted_snapshot_for_test(&[
            (21, "标签 10", 30),
            (22, "标签 2", 50),
            (23, "alpha", 50),
            (24, "Beta", 10),
            (25, "same", 20),
            (26, "same", 20),
        ]);
        let position = |names: &[&str], name: &str| {
            names.iter().position(|found| *found == name).unwrap()
        };
        // 内存相同（50、20 各一对）时按 PID 升序，保证顺序确定。
        assert_eq!(
            names_of(&snapshot, ProcessSort::BY_MEMORY),
            ["X1Browser（本体）", "标签 2", "alpha", "same", "same", "标签 10", "Beta"]
        );
        assert_eq!(
            names_of(&snapshot, ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory)),
            ["Beta", "标签 10", "same", "same", "标签 2", "alpha", "X1Browser（本体）"]
        );
        // 系统名称排序：忽略大小写、数字按数值。中英文的先后跟随系统区域设置，
        // 所以只断言同组内的相对顺序。
        let name_asc = names_of(&snapshot, ProcessSort::BY_NAME);
        assert!(position(&name_asc, "标签 2") < position(&name_asc, "标签 10"), "{name_asc:?}");
        assert!(position(&name_asc, "alpha") < position(&name_asc, "Beta"), "{name_asc:?}");
        let name_desc = names_of(&snapshot, ProcessSort::BY_NAME.clicked(ProcessSortKey::Name));
        assert!(position(&name_desc, "标签 10") < position(&name_desc, "标签 2"), "{name_desc:?}");
        assert!(position(&name_desc, "Beta") < position(&name_desc, "alpha"), "{name_desc:?}");
    }

    #[test]
    fn clicking_a_sort_key_picks_its_default_direction_then_flips() {
        let start = ProcessSort::BY_MEMORY;
        assert_eq!(start, ProcessSort::default());
        // 点未激活的「名称」：切过去并用名称的默认方向（升序）。
        let by_name = start.clicked(ProcessSortKey::Name);
        assert_eq!(by_name, ProcessSort::BY_NAME);
        // 再点已激活的「名称」：翻转。
        assert_eq!(
            by_name.clicked(ProcessSortKey::Name),
            ProcessSort {
                key: ProcessSortKey::Name,
                descending: true
            }
        );
        // 点未激活的「内存」：切过去并用内存的默认方向（降序），不受上一次方向影响。
        assert_eq!(
            by_name
                .clicked(ProcessSortKey::Name)
                .clicked(ProcessSortKey::Memory),
            ProcessSort::BY_MEMORY
        );
    }
```

- [x] **Step 2: 运行并确认失败**

Run: `cargo test -p shell-macos stats::model`
Expected: 编译失败，缺少 `ProcessSort`、`ProcessSortKey`，且 `visible_processes` 参数个数不符。

- [x] **Step 3: 实现排序类型与带排序的筛选**

`Cargo.toml` 的 `objc2-foundation` features 里，在 `"NSString"` 后面加上 `"NSObjCRuntime"`。

`model.rs` 顶部：

```rust
use core::cmp::Ordering;
use objc2_foundation::{NSComparisonResult, NSString};
```

在 `ProcessFilter` 之后加：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessSortKey {
    Memory,
    Name,
}

impl ProcessSortKey {
    pub const ALL: [ProcessSortKey; 2] = [ProcessSortKey::Memory, ProcessSortKey::Name];
}

/// 进程列表的排序方式。只驻留内存，重启回到按内存降序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessSort {
    pub key: ProcessSortKey,
    pub descending: bool,
}

impl Default for ProcessSort {
    fn default() -> Self {
        Self::BY_MEMORY
    }
}

impl ProcessSort {
    pub const BY_MEMORY: Self = Self {
        key: ProcessSortKey::Memory,
        descending: true,
    };
    pub const BY_NAME: Self = Self {
        key: ProcessSortKey::Name,
        descending: false,
    };

    pub fn default_for(key: ProcessSortKey) -> Self {
        match key {
            ProcessSortKey::Memory => Self::BY_MEMORY,
            ProcessSortKey::Name => Self::BY_NAME,
        }
    }

    /// 点击排序项：未激活时切过去并用该项的默认方向，已激活时翻转方向。
    pub fn clicked(self, key: ProcessSortKey) -> Self {
        if self.key == key {
            Self {
                key,
                descending: !self.descending,
            }
        } else {
            Self::default_for(key)
        }
    }
}
```

`visible_processes` 改成：

```rust
/// 与系统名称排序一致：忽略大小写、数字按数值、中文按拼音。
fn compare_names(left: &str, right: &str) -> Ordering {
    let left = NSString::from_str(left);
    let right = NSString::from_str(right);
    match left.localizedStandardCompare(&right) {
        NSComparisonResult::Ascending => Ordering::Less,
        NSComparisonResult::Same => Ordering::Equal,
        NSComparisonResult::Descending => Ordering::Greater,
    }
}

pub fn visible_processes(
    snapshot: &StatsSnapshot,
    filter: ProcessFilter,
    sort: ProcessSort,
) -> Vec<&ProcessMetric> {
    let mut rows: Vec<_> = snapshot
        .processes
        .iter()
        .filter(|p| match filter {
            ProcessFilter::All => true,
            ProcessFilter::Kernel => p.category == ProcessCategory::Kernel,
            ProcessFilter::Web => p.category == ProcessCategory::Web,
        })
        .collect();
    rows.sort_by(|a, b| {
        let ordering = match sort.key {
            ProcessSortKey::Memory => a.bytes.cmp(&b.bytes),
            ProcessSortKey::Name => compare_names(&a.display_name, &b.display_name),
        };
        let ordering = if sort.descending {
            ordering.reverse()
        } else {
            ordering
        };
        // 名称或内存相同时按 PID 升序，保证顺序确定。
        ordering.then_with(|| a.pid.cmp(&b.pid))
    });
    rows
}
```

`DashboardState` 加字段与方法，`Default` 里初始化为 `ProcessSort::default()`：

```rust
    pub sort: ProcessSort,
```

```rust
    pub fn set_sort(&mut self, sort: ProcessSort) {
        self.sort = sort;
    }
```

把 `view.rs` 里现有的 `visible_processes(x, filter)` 调用（`process_display`、`process_layout_counts_for`、`process_tooltip_at`、`render_processes` 和测试）全部加上第三个参数。`process_display` 与 `process_content_changed` 各加一个末尾参数 `sort: ProcessSort` 并向下传递，`stats.rs` 的调用点传 `state.sort`；其余调用点先传 `ProcessSort::BY_MEMORY`，`process_tooltip_at` 与 `render_processes` 里用 `state.sort`。`model.rs` 里已有的测试调用同样加 `ProcessSort::BY_MEMORY`。顶部导入补上 `ProcessSort`、`ProcessSortKey`。

- [x] **Step 4: 运行测试并提交**

Run: `cargo test -p shell-macos stats::` 与 `cargo check --workspace --all-targets`
Expected: 全部通过、零警告（界面行为与改动前完全一致）。

```bash
git add crates/shell-macos/Cargo.toml crates/shell-macos/src/stats/model.rs crates/shell-macos/src/stats/view.rs
git diff --cached --name-only
git commit -m "feat(macos): 进程列表支持按名称排序与升降序"
```

---

### Task 2: 折叠 5 行、名称列加宽与条形基准

**Files:**
- Modify: `crates/shell-macos/src/stats/view.rs`

**Interfaces:**
- Changes: `PROCESS_COLLAPSED_ROWS` 为 5。
- Changes: `columns(width, measured_value_width)` 的 `label_width` 规则。
- Changes: `process_display` 与 `render_processes` 的条形基准。

- [x] **Step 1: 写列宽、条形基准与折叠行数的失败测试**

在 `view.rs` 的 `layout_tests` 里加：

```rust
    #[test]
    fn process_columns_give_names_most_of_the_room_without_crushing_bars() {
        // 数值列不带「· RSS」后缀时是 52pt。
        for (width, label, bar) in [
            (263.0, 95.0, 64.0),
            (280.0, 106.0, 70.0),
            (440.0, 190.0, 146.0),
            (519.0, 190.0, 225.0),
            (520.0, 190.0, 226.0),
            (526.0, 190.0, 232.0),
            (1200.0, 260.0, 836.0),
        ] {
            let c = columns(width, 52.0);
            assert!((c.label_width - label).abs() <= 1.5, "width={width} {:?}", c);
            assert!((c.bar_width - bar).abs() <= 1.5, "width={width} {:?}", c);
            // 名称、条形、数值三列不重叠，数值列贴齐内容右缘。
            assert!(c.bar_x >= c.label_x + c.label_width);
            assert!(c.value_x >= c.bar_x + c.bar_width);
            assert!((c.value_x + c.value_width - (width - PAGE_INSET)).abs() < 0.01);
        }
        // 最窄处名称列不比改动前窄；条形 64pt，比改动前的 71pt 短但仍能清楚表达比例。
        assert!(columns(263.0, 52.0).label_width >= 88.0);
        assert!(columns(263.0, 52.0).bar_width >= 60.0);
        // 数值列因「· RSS」变宽时，440pt 下名称文字仍有 170pt 以上。
        assert!(columns(440.0, 85.0).label_width - 10.0 >= 170.0);
    }
```

把 `redraw_follows_displayed_content_not_raw_bytes` 里「折叠时第四行不显示」的一段改成 6 行数据、折叠 5 行：

```rust
        // 折叠时第六行不显示：它变了不重绘，展开后才重绘；行数变化则都重绘。
        let rows = |rest: Option<(i32, u64)>| {
            let mut web: Vec<(i32, u64, &[&str])> = vec![
                (21, 60 * mib, &["甲"]),
                (22, 50 * mib, &["乙"]),
                (23, 40 * mib, &["丙"]),
                (24, 30 * mib, &["丁"]),
                (25, 20 * mib, &["戊"]),
            ];
            if let Some((pid, bytes)) = rest {
                web.push((pid, bytes, &["己"]));
            }
            snapshot_for_test(110, 80 * mib, &web)
        };
        let six = rows(Some((26, 5 * mib)));
        let sixth_grew = rows(Some((26, 6 * mib)));
        assert!(!process_content_changed(
            Some(&six),
            &sixth_grew,
            ProcessFilter::Web,
            false,
            ProcessSort::BY_MEMORY
        ));
        assert!(process_content_changed(
            Some(&six),
            &sixth_grew,
            ProcessFilter::Web,
            true,
            ProcessSort::BY_MEMORY
        ));
        assert!(process_content_changed(
            Some(&six),
            &rows(None),
            ProcessFilter::Web,
            false,
            ProcessSort::BY_MEMORY
        ));
```

`process_layout_counts_follow_rows_filter_and_snapshot_presence` 改用 6 行数据：

```rust
        let web: Vec<(i32, u64, &[&str])> = vec![
            (21, 60 * mib, &["甲"]),
            (22, 50 * mib, &["乙"]),
            (23, 40 * mib, &["丙"]),
            (24, 30 * mib, &["丁"]),
            (25, 20 * mib, &["戊"]),
            (26, 5 * mib, &["己"]),
        ];
        let snapshot = snapshot_for_test(100, 80 * mib, &web);
        let mut resized = web.clone();
        resized[0].1 += 300 * 1024;
        let same_rows = snapshot_for_test(101, 90 * mib, &resized);
        let five = snapshot_for_test(102, 80 * mib, &web[..5]);

        assert_eq!(
            process_layout_counts_for(Some(&snapshot), ProcessFilter::Web, false),
            (5, true)
        );
        assert_eq!(
            process_layout_counts_for(Some(&snapshot), ProcessFilter::Web, true),
            (6, true)
        );
        assert_eq!(
            process_layout_counts_for(Some(&snapshot), ProcessFilter::All, false),
            (5, true)
        );
        assert_eq!(
            process_layout_counts_for(Some(&same_rows), ProcessFilter::Web, false),
            process_layout_counts_for(Some(&snapshot), ProcessFilter::Web, false)
        );
        // 恰好 5 行时不出现展开行。
        assert_eq!(
            process_layout_counts_for(Some(&five), ProcessFilter::Web, false),
            (5, false)
        );
        assert_eq!(
            process_layout_counts_for(None, ProcessFilter::Web, false),
            (0, false)
        );
```

再加条形基准的测试：

```rust
    #[test]
    fn bars_are_scaled_by_the_largest_row_whatever_the_order() {
        let mib = MIB_FOR_TEST;
        let snapshot = snapshot_for_test(
            100,
            80 * mib,
            &[(20, 400 * mib, &["大"]), (21, 100 * mib, &["小"])],
        );
        let descending = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_MEMORY);
        let ascending =
            process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory));
        assert_eq!(descending.rows[0].bar, 4096, "最大的一行满格");
        assert_eq!(descending.rows[1].bar, 1024);
        assert_eq!(ascending.rows[0].bar, 1024, "升序时第一行不是满格");
        assert_eq!(ascending.rows[1].bar, 4096);
    }
```

- [x] **Step 2: 运行并确认失败**

Run: `cargo test -p shell-macos stats::`
Expected: 列宋试取到的还是旧值（440pt 名称 108、条形 217），折叠行数与条形基准的断言失败。

- [x] **Step 3: 实现**

```rust
const PROCESS_COLLAPSED_ROWS: usize = 5;
```

```rust
pub fn columns(width: f64, measured_value_width: f64) -> Columns {
    let value_width = measured_value_width.max(52.0);
    let gap = 8.0;
    let label_x = 18.0;
    let value_x = width - 18.0 - value_width;
    // 名称与条形平分扣除数值列后的剩余宽度：最窄时条形不会被挤没，
    // 最宽时名称也不会停在固定值上。
    let available = value_x - gap - (label_x + gap);
    let (ratio, min, max) = if LayoutMode::for_width(width).is_wide() {
        (0.40, 190.0, 260.0)
    } else {
        (0.60, 88.0, 190.0)
    };
    let label_width = (available * ratio).clamp(min, max);
    let bar_x = label_x + label_width + gap;
    let bar_width = (value_x - gap - bar_x).max(20.0);
    Columns {
        label_x,
        label_width,
        bar_x,
        bar_width,
        value_x,
        value_width,
    }
}
```

`process_display` 与 `render_processes` 里的

```rust
    let max_bytes = rows.first().map(|row| row.bytes).unwrap_or(0);
```

都改成

```rust
    // 排序方向一变第一行就不再是最大值，条形必须按全部行里的最大值换算。
    let max_bytes = rows.iter().map(|row| row.bytes).max().unwrap_or(0);
```

- [x] **Step 4: 运行测试并提交**

Run: `cargo test -p shell-macos stats::`
Expected: 全部通过。列宽规则变了，`shared_suffix_is_fully_reserved_even_at_263_points` 等既有断言继续成立。

```bash
git add crates/shell-macos/src/stats/view.rs
git diff --cached --name-only
git commit -m "feat(macos): 进程区折叠显示五行并加宽名称列"
```

---

### Task 3: 标题行内排序控件

**Files:**
- Modify: `crates/shell-macos/src/stats/view.rs`
- Modify: `crates/shell-macos/src/stats.rs`

**Interfaces:**
- Consumes: Task 1 的 `ProcessSort`、`ProcessSortKey`、`DashboardState.sort`。
- Produces: `process_rows_top(width) -> f64`（进程行起始 y）。
- Produces: `process_sort_geometry(width) -> ProcessSortGeometry`。
- Produces: `ProcessHit::Sort(ProcessSortKey)`。
- Produces: `stats::set_sort(ProcessSort)`，导出 `stats::ProcessSort`。

- [x] **Step 1: 写控件几何、命中与标题文案的失败测试**

```rust
    #[test]
    fn sort_control_shares_the_title_row_when_it_fits_and_drops_below_otherwise() {
        // 440pt 及以上与筛选控件同处标题行，且两组的命中区域不重叠。
        for width in [440.0, 519.0, 520.0, 526.0, 640.0, 1200.0] {
            let sort = process_sort_geometry(width);
            let filter = process_filter_geometry(width);
            assert!(!sort.second_line, "width={width}");
            assert!(sort.cells[1].cell.origin.x + sort.cells[1].cell.size.width <= filter.hit_left - 20.0 + 0.01);
            let title_right = 18.0 + unsafe {
                text_size("高占用进程", &NSFont::boldSystemFontOfSize(12.0)).width
            };
            assert!(sort.cells[0].cell.origin.x >= title_right + 20.0, "width={width}");
            assert_eq!(process_rows_top(width), SECTION_CONTENT_TOP);
        }
        // 标题右侧放不下时退到第二行，进程行下移一行。
        for width in [263.0, 280.0] {
            let sort = process_sort_geometry(width);
            assert!(sort.second_line, "width={width}");
            assert!((sort.cells[0].cell.origin.x - 18.0).abs() < 0.01);
            assert_eq!(process_rows_top(width), SECTION_CONTENT_TOP + PROCESS_SORT_LINE_H);
        }
    }

    #[test]
    fn sort_hits_follow_the_drawn_cells_and_never_overlap_the_filter() {
        let width = 440.0;
        let sort = process_sort_geometry(width);
        for (index, key) in ProcessSortKey::ALL.into_iter().enumerate() {
            let cell = sort.cells[index].cell;
            let center = (cell.origin.x + cell.size.width / 2.0, cell.origin.y + cell.size.height / 2.0);
            assert_eq!(process_hit(center, width, 5, true), ProcessHit::Sort(key));
        }
        // 排序控件右缘再往右属于筛选控件。
        let filter_left = process_filter_geometry(width).hit_left;
        assert_eq!(
            process_hit((filter_left + 1.0, 18.0), width, 5, true),
            ProcessHit::Filter(ProcessFilter::All)
        );
        // 263pt 时排序控件在第二行：第一行只剩筛选，第二行左侧是排序。
        let narrow = process_sort_geometry(263.0);
        assert_eq!(
            process_hit((18.0, 18.0), 263.0, 5, true),
            ProcessHit::None
        );
        let cell = narrow.cells[0].cell;
        assert_eq!(
            process_hit((cell.origin.x + 2.0, cell.origin.y + 12.0), 263.0, 5, true),
            ProcessHit::Sort(ProcessSortKey::Memory)
        );
    }

    #[test]
    fn process_title_only_claims_top_consumers_for_memory_descending() {
        let mut state = DashboardState::default();
        state.expanded = false;
        state.sort = ProcessSort::BY_MEMORY;
        assert_eq!(process_title(&state), "高占用进程");
        state.sort = ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory);
        assert_eq!(process_title(&state), "进程明细");
        state.sort = ProcessSort::BY_MEMORY;
        state.expanded = true;
        assert_eq!(process_title(&state), "进程明细");
    }

    #[test]
    fn process_display_is_sensitive_to_row_order() {
        let mib = MIB_FOR_TEST;
        let snapshot = snapshot_for_test(
            100,
            80 * mib,
            &[(20, 400 * mib, &["乙"]), (21, 100 * mib, &["甲"])],
        );
        // 同一批进程换了排序就是换了画面：按名称排序时内存的字节级波动
        // 不会换行，但排序本身的切换仍然算变化。
        let by_memory = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_MEMORY);
        let by_name = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_NAME);
        assert_eq!(by_memory.rows[0].name, "乙");
        assert_eq!(by_name.rows[0].name, "甲");
        assert_ne!(by_memory, by_name);
    }
```

- [x] **Step 2: 运行并确认失败**

Run: `cargo test -p shell-macos stats::`
Expected: 编译失败，缺少 `process_sort_geometry`、`process_rows_top`、`process_title`、`ProcessHit::Sort`。

- [x] **Step 3: 实现几何、行起始位置与命中**

常量：

```rust
const PROCESS_SORT_LINE_H: f64 = 22.0;
const PROCESS_CONTROL_GAP: f64 = 8.0;
const PROCESS_CONTROL_GROUP_GAP: f64 = 20.0;
```

在 `process_filter_geometry` 之后加：

```rust
fn process_sort_label(key: ProcessSortKey, descending: bool, active: bool) -> String {
    let name = match key {
        ProcessSortKey::Memory => "内存",
        ProcessSortKey::Name => "名称",
    };
    if active {
        let arrow = if descending { "↓" } else { "↑" };
        format!("{name} {arrow}")
    } else {
        name.to_string()
    }
}

/// 每项的格子宽取它所有可能文字（带不带箭头、两种字重）的最大值，
/// 切换排序或方向时文字不位移。
fn process_sort_cell_widths() -> &'static [f64; 2] {
    static WIDTHS: OnceLock<[f64; 2]> = OnceLock::new();
    WIDTHS.get_or_init(|| {
        let mut widths = [0.0; 2];
        for (slot, key) in widths.iter_mut().zip(ProcessSortKey::ALL) {
            *slot = unsafe {
                [(true, true), (true, false), (false, false)]
                    .map(|(active, descending)| {
                        widest_text_width(&process_sort_label(key, descending, active))
                    })
                    .into_iter()
                    .fold(0.0, f64::max)
            };
        }
        widths
    })
}

#[derive(Clone, Copy, Debug)]
struct ProcessSortCell {
    key: ProcessSortKey,
    /// 紧贴文字的格子。
    cell: NSRect,
}

#[derive(Clone, Copy, Debug)]
struct ProcessSortGeometry {
    /// 依次是内存、名称。
    cells: [ProcessSortCell; 2],
    separator_x: f64,
    baseline: f64,
    /// 标题右侧放不下时退到标题下方的第二行。
    second_line: bool,
}

fn process_sort_geometry(width: f64) -> ProcessSortGeometry {
    let widths = process_sort_cell_widths();
    let separator_width = unsafe { text_size("/", &NSFont::systemFontOfSize(9.0)).width };
    let total = widths[0] + PROCESS_CONTROL_GAP + separator_width + PROCESS_CONTROL_GAP + widths[1];
    let content = content_grid(width);
    // 标题按较宽的「高占用进程」判断，排布不随展开状态跳动。
    let title_width =
        unsafe { text_size("高占用进程", &NSFont::boldSystemFontOfSize(12.0)).width };
    let same_line_right = process_filter_geometry(width).hit_left - PROCESS_CONTROL_GROUP_GAP;
    let second_line = same_line_right - total < content.left + title_width + PROCESS_CONTROL_GROUP_GAP;
    let right = if second_line {
        content.left + total
    } else {
        same_line_right
    };
    let name_x = right - widths[1];
    let memory_x = name_x - widths[0] - PROCESS_CONTROL_GAP * 2.0 - separator_width;
    let top = if second_line {
        HEADER_CONTROL_TOP + PROCESS_SORT_LINE_H
    } else {
        HEADER_CONTROL_TOP
    };
    let cell = |key: ProcessSortKey, x: f64, label_width: f64| ProcessSortCell {
        key,
        cell: NSRect::new(
            NSPoint::new(x, top),
            NSSize::new(label_width, HEADER_CONTROL_HEIGHT),
        ),
    };
    ProcessSortGeometry {
        cells: [
            cell(ProcessSortKey::Memory, memory_x, widths[0]),
            cell(ProcessSortKey::Name, name_x, widths[1]),
        ],
        separator_x: (memory_x + widths[0] + name_x) / 2.0,
        baseline: if second_line {
            TITLE_BASELINE + PROCESS_SORT_LINE_H
        } else {
            TITLE_BASELINE
        },
        second_line,
    }
}

/// 进程行的起始 y：排序控件退到第二行时整体下移一行。
fn process_rows_top(width: f64) -> f64 {
    if process_sort_geometry(width).second_line {
        SECTION_CONTENT_TOP + PROCESS_SORT_LINE_H
    } else {
        SECTION_CONTENT_TOP
    }
}
```

删除常量 `PROCESS_ROWS_TOP`，把所有用到它的地方换成 `process_rows_top(width)`：

```rust
fn process_row_geometry(width: f64, index: usize) -> ProcessRowGeometry {
    let top = process_rows_top(width) + index as f64 * PROCESS_ROW_H;
```

```rust
fn process_footer_baseline(width: f64, row_count: usize, can_expand: bool) -> f64 {
    process_rows_top(width)
        + row_count.max(1) as f64 * PROCESS_ROW_H
        + if can_expand { PROCESS_EXPAND_H } else { 0.0 }
        + PROCESS_FOOTER_BASELINE_GAP
}

fn process_footer_layout(width: f64, row_count: usize, can_expand: bool) -> (f64, f64, f64) {
    let content = content_grid(width);
    (
        content.left,
        process_footer_baseline(width, row_count, can_expand),
        content.right - content.left,
    )
}

fn process_height(width: f64, row_count: usize, can_expand: bool) -> f64 {
    section_height_for_baseline(process_footer_baseline(width, row_count, can_expand))
}
```

`section_frames` 里的 `process_height(row_count, can_expand)` 改为 `process_height(width, row_count, can_expand)`。

`ProcessHit` 加变体，`process_hit` 加排序判定并把行起始位置换成 `process_rows_top(width)`：

```rust
pub enum ProcessHit {
    Filter(ProcessFilter),
    Sort(ProcessSortKey),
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
    let filter = process_filter_geometry(width);
    if HEADER_CONTROL_HIT_Y.contains(&y) && x >= filter.hit_left && x <= content_grid(width).right {
        let index = ((x - filter.hit_left) / PROCESS_FILTER_PITCH)
            .floor()
            .clamp(0.0, 2.0) as usize;
        return ProcessHit::Filter(
            [
                ProcessFilter::All,
                ProcessFilter::Kernel,
                ProcessFilter::Web,
            ][index],
        );
    }
    let sort = process_sort_geometry(width);
    if let Some(key) = process_sort_hit(point, sort) {
        return ProcessHit::Sort(key);
    }
    let rows_top = process_rows_top(width);
    let rows_bottom = rows_top + row_count as f64 * PROCESS_ROW_H;
    if can_expand && y >= rows_bottom && y <= rows_bottom + PROCESS_EXPAND_H {
        return ProcessHit::ToggleExpanded;
    }
    if y >= rows_top && y < rows_bottom {
        return ProcessHit::Row(((y - rows_top) / PROCESS_ROW_H).floor() as usize);
    }
    ProcessHit::None
}

/// 两个格子各认领分隔符的一半，离哪个中心近就选哪个。
fn process_sort_hit(point: (f64, f64), geometry: ProcessSortGeometry) -> Option<ProcessSortKey> {
    let (x, y) = point;
    let first = geometry.cells[0].cell;
    let last = geometry.cells[1].cell;
    if !(first.origin.y..=first.origin.y + first.size.height).contains(&y)
        || x < first.origin.x - PROCESS_CONTROL_GAP / 2.0
        || x > last.origin.x + last.size.width
    {
        return None;
    }
    geometry
        .cells
        .into_iter()
        .min_by(|a, b| {
            let center = |cell: ProcessSortCell| cell.cell.origin.x + cell.cell.size.width / 2.0;
            (x - center(*a)).abs().total_cmp(&(x - center(*b)).abs())
        })
        .map(|cell| cell.key)
}
```

- [x] **Step 4: 实现绘制、标题文案与显示键**

在 `draw_process_filters` 之后加：

```rust
fn draw_process_sort_control(geometry: ProcessSortGeometry, current: ProcessSort) {
    unsafe {
        for cell in geometry.cells {
            let active = current.key == cell.key;
            let font = if active {
                NSFont::boldSystemFontOfSize(HEADER_CONTROL_FONT_SIZE)
            } else {
                NSFont::systemFontOfSize(HEADER_CONTROL_FONT_SIZE)
            };
            let color = if active {
                NSColor::systemBlueColor()
            } else {
                gray(0.46)
            };
            draw_baseline_with_font(
                &process_sort_label(cell.key, current.descending, active),
                cell.cell.origin.x,
                geometry.baseline,
                &font,
                &color,
            );
        }
        draw_baseline_center(
            "/",
            geometry.separator_x,
            geometry.baseline,
            9.0,
            &gray(0.72),
        );
    }
}

/// 折叠且按内存降序时才是「高占用进程」。
fn process_title(state: &DashboardState) -> &'static str {
    if !state.expanded && state.sort == ProcessSort::BY_MEMORY {
        "高占用进程"
    } else {
        "进程明细"
    }
}
```

`render_processes` 里：

```rust
            draw_baseline(
                process_title(&state),
                title.left,
                title.baseline,
                12.0,
                true,
                &dark,
            );
            draw_process_filters(width, state.filter);
            draw_process_sort_control(process_sort_geometry(width), state.sort);
            let rows_top = process_rows_top(width);
```

把函数体内剩余的 `process_row_geometry(0)`、`process_row_geometry(index)`、`PROCESS_ROWS_TOP + shown.len() as f64 * PROCESS_ROW_H` 分别换成 `process_row_geometry(width, 0)`、`process_row_geometry(width, index)`、`rows_top + shown.len() as f64 * PROCESS_ROW_H`。

显示键的排序参数来自 Task 1，这里不再改签名；`stats.rs` 的调用点在 Task 1 已传 `state.sort`。

`process_tooltip_at` 改成先判断命中再排序，鼠标移动时只有在行上才需要排序：

```rust
fn process_tooltip_at(state: &DashboardState, point: (f64, f64), width: f64) -> Option<String> {
    let snapshot = state.snapshot.as_ref()?;
    let total = snapshot
        .processes
        .iter()
        .filter(|process| match state.filter {
            ProcessFilter::All => true,
            ProcessFilter::Kernel => process.category == ProcessCategory::Kernel,
            ProcessFilter::Web => process.category == ProcessCategory::Web,
        })
        .count();
    let row_count = if state.expanded {
        total
    } else {
        total.min(PROCESS_COLLAPSED_ROWS)
    };
    let ProcessHit::Row(index) = process_hit(point, width, row_count, total > PROCESS_COLLAPSED_ROWS)
    else {
        return None;
    };
    visible_processes(snapshot, state.filter, state.sort)
        .into_iter()
        .nth(index)
        .map(process_tooltip)
}
```

`SectionView` 的 `mouse_down` 里，`ProcessHit::Filter(filter)` 分支之后加：

```rust
                        ProcessHit::Sort(key) => {
                            super::set_sort(super::STATS.with(|slot| slot.borrow().sort.clicked(key)))
                        }
```

并把 `ProcessHit::Row(_) | ProcessHit::None => {}` 保持不变。

`stats.rs`：顶部 `pub use model::ProcessSort;`；`set_filter` 旁边加：

```rust
pub(super) fn set_sort(sort: ProcessSort) {
    if STATS.with(|slot| slot.borrow().sort) == sort {
        return;
    }
    STATS.with(|slot| slot.borrow_mut().set_sort(sort));
    // 行数不变，布局不用动，只重绘进程区。
    WINDOW.with(|slot| {
        if let Some(content) = slot.borrow().as_ref() {
            content.redraw_processes();
        }
    });
}
```

- [x] **Step 5: 更新依赖行起始位置的既有测试**

- `process_footer_reserves_one_truncated_line_below_rows_and_expander`：`process_height(0, false)` 等四个调用改为 `process_height(440.0, …)`，数值不变；循环里的 `rows_bottom` 改为 `process_rows_top(263.0) + row_count.max(1) as f64 * PROCESS_ROW_H + expander`，`process_height(row_count, can_expand)` 改为 `process_height(263.0, row_count, can_expand)`。
- `zero_row_states_reserve_state_text_without_fake_process_rows`：`process_height(row_count, can_expand)` 与 `process_height(1, false)` 改为 `process_height(440.0, …)`；`process_row_geometry(0)` 改为 `process_row_geometry(440.0, 0)`；`text_top >= PROCESS_ROWS_TOP` 改为 `text_top >= process_rows_top(440.0)`。
- `process_row_dot_name_bar_and_value_share_one_centerline`：`process_row_geometry(index)` 改为 `process_row_geometry(440.0, index)`，`PROCESS_ROWS_TOP` 改为 `process_rows_top(440.0)`。
- `process_tooltip_contains_identity_all_tabs_and_memory_source`：命中点 `(30.0, PROCESS_ROWS_TOP + PROCESS_ROW_H / 2.0)` 改为 `(30.0, process_rows_top(440.0) + PROCESS_ROW_H / 2.0)`。
- `process_hit_matches_filter_rows_and_expander`：`PROCESS_ROWS_TOP` 改为 `process_rows_top(440.0)`。
- 预览模块 `assert_layout_idempotent` 不变（它通过 `section_frames` 间接取行起始位置）。

- [x] **Step 6: 运行测试、出预览并提交**

Run: `cargo test -p shell-macos stats::`、`cargo check --workspace --all-targets`、`LITE_STATS_PREVIEW=1 cargo run -p shell-macos --example stats_selftest`
Expected: 全部通过、零警告。在预览 fixture 列表里加：

```rust
    fn sorted_state(sort: ProcessSort) -> DashboardState {
        let mut state = full_state(Some(1));
        state.set_sort(sort);
        state
    }

    ("sort-name", sorted_state(ProcessSort::BY_NAME)),
    ("sort-memory-ascending", sorted_state(ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory))),
```

逐张看 `/tmp/lite-stats-440-sort-name.png`、`sort-memory-ascending.png`、`lite-stats-280.png`（排序控件在第二行）、`lite-stats-526.png`，核对：440pt 及以上排序控件在标题行且不与标题、筛选重叠；箭头与顺序一致；263pt 在第二行。

```bash
git add crates/shell-macos/src/stats.rs crates/shell-macos/src/stats/view.rs
git diff --cached --name-only
git commit -m "feat(macos): 进程区标题行内增加排序切换"
```

---

### Task 4: 自检、最终验证与收尾

**Files:**
- Modify: `crates/shell-macos/examples/stats_selftest.rs`
- Modify: `docs/superpowers/specs/2026-12-07-process-list-design.md`（状态行）

- [x] **Step 1: 自检覆盖切换排序**

在「三档连续切换」之后加：

```rust
        // 切换排序：不采样，不改变行数与布局。
        let before_sort = stats::debug_counters();
        stats::set_sort(stats::ProcessSort::BY_NAME);
        stats::set_sort(stats::ProcessSort::BY_NAME.clicked(stats::debug_sort_name_key()));
        stats::set_sort(stats::ProcessSort::BY_MEMORY);
        assert_eq!(stats::debug_counters(), before_sort, "切换排序不得触发采样");
        assert!(
            stats::debug_sections_match_layout(),
            "切换排序后各区段排版必须一致"
        );
        println!("切换排序 3 次: 不采样，排版不变");
```

翻转方向用 `clicked(key)`，`key` 通过在 `stats.rs` 加一个自检用的取值函数获得（只导出 `ProcessSort`，不导出 `ProcessSortKey`，避免主程序里出现未使用的导入）：

```rust
#[doc(hidden)]
#[allow(dead_code)] // 由不上屏自检使用。
pub fn debug_sort_name_key() -> model::ProcessSortKey {
    model::ProcessSortKey::Name
}
```


- [x] **Step 2: 最终验证**

Run:

```bash
cargo check --workspace --all-targets
cargo test --workspace
cargo run -p shell-macos --example stats_selftest
cargo run -p shell-macos --example tab_sleep_selftest
LITE_STATS_PREVIEW=1 cargo run -p shell-macos --example stats_selftest
```

Expected: 零警告、零失败；两个自检退出码 0；预览全部生成。

- [x] **Step 3: 提交**

设计文档状态行改为「已实施」。提交自检与设计文档的收尾修改，推送前确认 `git status --short` 为空。

---

## 实施记录（2026-12-07）

- **排序文字在格子内居中**：计划是左对齐。左对齐时未激活项（不带箭头）右侧会多出约 10pt 空白，排序组到筛选组的视觉间隔随激活项在 35pt 与 46pt 之间跳；改为居中后位置固定、留白对称。
- **`ProcessSort::flipped`**：翻转方向做成通用方法，`clicked` 复用它；自检据此翻转方向，不需要额外导出排序键类型或调试取值函数（计划里的 `debug_sort_name_key` 未采用）。
- **字体度量统一缓存**：格子宽、分隔符宽、标题宽一并放进 `process_sort_metrics()`，鼠标命中检测不重复测量。
- **悬停提示行数**：初版把折叠行数改到 5 时漏了悬停提示（仍写死 3 行），第 4、5 行没有提示；已改为共用折叠行数，并先判断指针是否落在行上再排序。
- **趋势功能复审的加固一并完成**：哪些区段需要重绘改为纯函数 `plan_section_redraw` 并加单测（打开时恒整幅重绘）；状态自检的打开、关闭、重开改走 `toggle_drawer` / `show_drawer` / `hide_drawer`，与工具栏按钮是同一个入口。
- **独立审查后修复**：渲染里「是否给口径行预留展开行高度」的判断漏改（仍写死超过 3 行），进程数为 4 或 5 时口径行被挤出区段。`process_rows_plan` 成为「显示几行、画不画展开行」的唯一来源；预览新增像素守卫（进程区底部与分隔线之间必须空白）；预览与几何测试补上 320pt（抽屉最小宽度）。排序测试补上「名称并列按 PID 升序」「降序是升序的反转」；自检改为验证切换排序确实发出了进程区的重绘请求（原先那条「不计入采样重绘」的断言恒真，已删）。
