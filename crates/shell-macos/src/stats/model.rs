use super::chart::{TrendHistory, TrendRange, TrendSample};
use core::cmp::Ordering;
use objc2_foundation::{NSComparisonResult, NSString};
use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySource {
    PhysFootprint,
    Rss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySourceSummary {
    Actual,
    Rss,
    Mixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryReading {
    pub bytes: u64,
    pub source: MemorySource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessCategory {
    Kernel,
    Web,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessFlavor {
    Browser,
    Gpu,
    Network,
    Model,
    Web,
}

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
    pub wall_time: SystemTime,
    pub kernel_total: u64,
    pub pages_total: u64,
    pub processes: Vec<ProcessMetric>,
    pub pressure: Option<i32>,
    pub memory_source: MemorySourceSummary,
}

impl StatsSnapshot {
    pub fn total_bytes(&self) -> u64 {
        self.kernel_total + self.pages_total
    }
}

#[derive(Clone, Copy, Debug)]
pub struct KernelProcess {
    pub pid: i32,
    pub flavor: ProcessFlavor,
}

#[derive(Clone, Debug)]
pub struct RawTab {
    pub title: String,
    pub pid: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectError {
    MissingReading(i32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessFilter {
    #[default]
    All,
    Kernel,
    Web,
}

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

    /// 同一个排序键，方向相反。
    pub fn flipped(self) -> Self {
        Self {
            key: self.key,
            descending: !self.descending,
        }
    }

    /// 点击排序项：未激活时切过去并用该项的默认方向，已激活时翻转方向。
    pub fn clicked(self, key: ProcessSortKey) -> Self {
        if self.key == key {
            self.flipped()
        } else {
            Self::default_for(key)
        }
    }
}

pub fn aggregate_snapshot(
    wall_time: SystemTime,
    kernel: Vec<KernelProcess>,
    tabs: Vec<RawTab>,
    readings: &HashMap<i32, MemoryReading>,
    pressure: Option<i32>,
) -> Result<StatsSnapshot, CollectError> {
    fn required(
        readings: &HashMap<i32, MemoryReading>,
        pid: i32,
    ) -> Result<MemoryReading, CollectError> {
        readings
            .get(&pid)
            .copied()
            .ok_or(CollectError::MissingReading(pid))
    }

    let mut seen_kernel = HashSet::new();
    let mut processes = Vec::new();
    let mut kernel_total = 0;
    for item in kernel {
        if !seen_kernel.insert(item.pid) {
            continue;
        }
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
            pid: item.pid,
            display_name: name.into(),
            category,
            flavor: item.flavor,
            bytes: reading.bytes,
            related_tabs: Vec::new(),
            source: reading.source,
        });
    }

    let mut web_indices: HashMap<i32, usize> = HashMap::new();
    let mut web_rows: Vec<ProcessMetric> = Vec::new();
    let mut pages_total = 0;
    for tab in tabs {
        let Some(pid) = tab.pid else { continue };
        if let Some(&index) = web_indices.get(&pid) {
            web_rows[index].related_tabs.push(tab.title);
            continue;
        }
        let reading = required(readings, pid)?;
        web_indices.insert(pid, web_rows.len());
        pages_total += reading.bytes;
        web_rows.push(ProcessMetric {
            pid,
            display_name: tab.title.clone(),
            category: ProcessCategory::Web,
            flavor: ProcessFlavor::Web,
            bytes: reading.bytes,
            related_tabs: vec![tab.title],
            source: reading.source,
        });
    }
    processes.extend(web_rows);

    let mut sources = processes.iter().map(|p| p.source);
    let first_source = sources.next().unwrap_or(MemorySource::PhysFootprint);
    let memory_source = if sources.all(|s| s == first_source) {
        match first_source {
            MemorySource::PhysFootprint => MemorySourceSummary::Actual,
            MemorySource::Rss => MemorySourceSummary::Rss,
        }
    } else {
        MemorySourceSummary::Mixed
    };
    Ok(StatsSnapshot {
        wall_time,
        kernel_total,
        pages_total,
        processes,
        pressure,
        memory_source,
    })
}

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

pub struct DashboardState {
    pub snapshot: Option<StatsSnapshot>,
    pub history: TrendHistory,
    pub trend_range: TrendRange,
    pub filter: ProcessFilter,
    pub sort: ProcessSort,
    pub expanded: bool,
    pub hover_x: Option<f64>,
    pub stale: bool,
}

impl Default for DashboardState {
    fn default() -> Self {
        Self {
            snapshot: None,
            history: TrendHistory::default(),
            trend_range: TrendRange::OneMinute,
            filter: ProcessFilter::All,
            sort: ProcessSort::default(),
            expanded: false,
            hover_x: None,
            stale: false,
        }
    }
}

impl DashboardState {
    pub fn set_trend_range(&mut self, range: TrendRange) {
        self.trend_range = range;
    }

    pub fn set_filter(&mut self, filter: ProcessFilter) {
        self.filter = filter;
        self.expanded = false;
    }

    pub fn set_sort(&mut self, sort: ProcessSort) {
        self.sort = sort;
    }

    pub fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
    }

    pub fn set_hover_x(&mut self, x: Option<f64>) {
        self.hover_x = x;
    }

    pub fn accept(&mut self, snapshot: StatsSnapshot) {
        self.history.push(TrendSample {
            wall_time: snapshot.wall_time,
            total_bytes: snapshot.total_bytes(),
        });
        self.snapshot = Some(snapshot);
        self.stale = false;
    }

    pub fn reject_sample(&mut self) {
        self.stale = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::SystemTime;

    fn reading(mb: u64) -> MemoryReading {
        MemoryReading {
            bytes: mb * 1024 * 1024,
            source: MemorySource::PhysFootprint,
        }
    }

    #[test]
    fn shared_web_process_is_counted_once_with_all_titles() {
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let tabs = vec![
            RawTab {
                title: "标签 A".into(),
                pid: Some(20),
            },
            RawTab {
                title: "标签 B".into(),
                pid: Some(20),
            },
            RawTab {
                title: "休眠标签".into(),
                pid: None,
            },
        ];
        let readings = HashMap::from([(10, reading(80)), (20, reading(30))]);
        let s = aggregate_snapshot(SystemTime::now(), kernel, tabs, &readings, Some(1)).unwrap();
        assert_eq!(s.kernel_total, 80 * 1024 * 1024);
        assert_eq!(s.pages_total, 30 * 1024 * 1024);
        assert_eq!(s.total_bytes(), 110 * 1024 * 1024);
        let web = s.processes.iter().find(|p| p.pid == 20).unwrap();
        assert_eq!(web.related_tabs, vec!["标签 A", "标签 B"]);
        assert_eq!(s.memory_source, MemorySourceSummary::Actual);
    }

    #[test]
    fn missing_reading_is_an_error_not_zero() {
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let tabs = vec![RawTab {
            title: "A".into(),
            pid: Some(20),
        }];
        let readings = HashMap::from([(10, reading(80))]);
        let error =
            aggregate_snapshot(SystemTime::now(), kernel, tabs, &readings, None).unwrap_err();
        assert_eq!(error, CollectError::MissingReading(20));
    }

    #[test]
    fn rss_fallback_is_visible_in_summary() {
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let readings = HashMap::from([(
            10,
            MemoryReading {
                bytes: 80 * 1024 * 1024,
                source: MemorySource::Rss,
            },
        )]);
        let s = aggregate_snapshot(SystemTime::now(), kernel, vec![], &readings, None).unwrap();
        assert_eq!(s.memory_source, MemorySourceSummary::Rss);
    }

    #[test]
    fn rejected_sample_keeps_last_valid_snapshot_and_history() {
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let readings = HashMap::from([(10, reading(80))]);
        let snapshot =
            aggregate_snapshot(SystemTime::now(), kernel, vec![], &readings, Some(1)).unwrap();
        let expected_total = snapshot.total_bytes();
        let mut state = DashboardState::default();
        state.accept(snapshot);
        let history_len = state.history.len();
        state.reject_sample();
        assert!(state.stale);
        assert_eq!(state.history.len(), history_len);
        assert_eq!(
            state.snapshot.as_ref().unwrap().total_bytes(),
            expected_total
        );
    }

    #[test]
    fn interactions_survive_new_snapshots_and_hover_is_transient() {
        let mut state = DashboardState::default();
        state.set_filter(ProcessFilter::Web);
        state.toggle_expanded();
        state.set_hover_x(Some(42.0));
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let readings = HashMap::from([(
            10,
            MemoryReading {
                bytes: 80 * 1024 * 1024,
                source: MemorySource::PhysFootprint,
            },
        )]);
        let snapshot =
            aggregate_snapshot(SystemTime::now(), kernel, vec![], &readings, Some(1)).unwrap();
        state.accept(snapshot);
        assert_eq!(state.filter, ProcessFilter::Web);
        assert!(state.expanded);
        state.set_hover_x(None);
        assert_eq!(state.hover_x, None);
    }

    #[test]
    fn changing_process_filter_collapses_expanded_rows() {
        let mut state = DashboardState::default();
        state.toggle_expanded();
        assert!(state.expanded);
        state.set_filter(ProcessFilter::Web);
        assert_eq!(state.filter, ProcessFilter::Web);
        assert!(!state.expanded);
    }

    #[test]
    fn trend_range_defaults_to_one_minute_and_survives_accept() {
        let mut state = DashboardState::default();
        assert_eq!(
            state.trend_range,
            super::super::chart::TrendRange::OneMinute
        );
        state.set_trend_range(super::super::chart::TrendRange::FiveMinutes);
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let readings = HashMap::from([(10, reading(80))]);
        let snapshot =
            aggregate_snapshot(SystemTime::now(), kernel, vec![], &readings, Some(1)).unwrap();
        state.accept(snapshot);
        assert_eq!(
            state.trend_range,
            super::super::chart::TrendRange::FiveMinutes
        );
    }

    #[test]
    fn process_filter_sorts_by_numeric_bytes() {
        let kernel = vec![
            KernelProcess {
                pid: 10,
                flavor: ProcessFlavor::Browser,
            },
            KernelProcess {
                pid: 11,
                flavor: ProcessFlavor::Gpu,
            },
        ];
        let tabs = vec![RawTab {
            title: "最大网页".into(),
            pid: Some(20),
        }];
        let readings = HashMap::from([(10, reading(100)), (11, reading(20)), (20, reading(300))]);
        let s = aggregate_snapshot(SystemTime::now(), kernel, tabs, &readings, None).unwrap();
        let all = visible_processes(&s, ProcessFilter::All, ProcessSort::BY_MEMORY);
        assert_eq!(
            all.iter().map(|p| p.pid).collect::<Vec<_>>(),
            vec![20, 10, 11]
        );
        assert!(
            visible_processes(&s, ProcessFilter::Kernel, ProcessSort::BY_MEMORY)
                .iter()
                .all(|p| p.category == ProcessCategory::Kernel)
        );
        assert_eq!(
            visible_processes(&s, ProcessFilter::Web, ProcessSort::BY_MEMORY).len(),
            1
        );
    }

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
        let position =
            |names: &[&str], name: &str| names.iter().position(|found| *found == name).unwrap();
        let pids_of = |sort: ProcessSort| -> Vec<i32> {
            visible_processes(&snapshot, ProcessFilter::All, sort)
                .into_iter()
                .map(|process| process.pid)
                .collect()
        };
        // 内存相同（50、20 各一对）时按 PID 升序，保证顺序确定。
        assert_eq!(
            names_of(&snapshot, ProcessSort::BY_MEMORY),
            [
                "X1Browser（本体）",
                "标签 2",
                "alpha",
                "标签 10",
                "same",
                "same",
                "Beta"
            ]
        );
        assert_eq!(
            names_of(
                &snapshot,
                ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory)
            ),
            [
                "Beta",
                "same",
                "same",
                "标签 10",
                "标签 2",
                "alpha",
                "X1Browser（本体）"
            ]
        );
        // 系统名称排序：忽略大小写、数字按数值。中英文的先后跟随系统区域设置，
        // 所以只断言同组内的相对顺序。
        let name_asc = names_of(&snapshot, ProcessSort::BY_NAME);
        assert!(
            position(&name_asc, "标签 2") < position(&name_asc, "标签 10"),
            "{name_asc:?}"
        );
        assert!(
            position(&name_asc, "alpha") < position(&name_asc, "Beta"),
            "{name_asc:?}"
        );
        let name_desc = names_of(
            &snapshot,
            ProcessSort::BY_NAME.clicked(ProcessSortKey::Name),
        );
        assert!(
            position(&name_desc, "标签 10") < position(&name_desc, "标签 2"),
            "{name_desc:?}"
        );
        assert!(
            position(&name_desc, "Beta") < position(&name_desc, "alpha"),
            "{name_desc:?}"
        );
        // 名称相同的进程，两个方向下都按 PID 升序。
        for sort in [
            ProcessSort::BY_NAME,
            ProcessSort::BY_NAME.clicked(ProcessSortKey::Name),
        ] {
            assert_eq!(
                pids_of(sort)
                    .into_iter()
                    .filter(|pid| *pid >= 25)
                    .collect::<Vec<_>>(),
                [25, 26],
                "{sort:?}"
            );
        }
        // 名称各不相同时，降序就是升序的整体反转，与系统区域无关。
        fn distinct<'a>(names: &[&'a str]) -> Vec<&'a str> {
            names
                .iter()
                .copied()
                .filter(|name| *name != "same" && *name != "X1Browser（本体）")
                .collect()
        }
        let mut reversed = distinct(&name_asc);
        reversed.reverse();
        assert_eq!(reversed, distinct(&name_desc));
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
}
