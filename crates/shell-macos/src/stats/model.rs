use super::chart::{TrendHistory, TrendRange, TrendSample};
use std::collections::{HashMap, HashSet};
use std::time::{Instant, SystemTime};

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
    #[allow(dead_code)] // Task 4 的进程采集会构造此变体。
    Network,
    #[allow(dead_code)] // Task 4 的进程采集会构造此变体。
    Model,
    Web,
}

#[derive(Clone, Debug)]
pub struct ProcessMetric {
    pub pid: i32,
    #[allow(dead_code)] // Task 4/5 的界面会展示此字段。
    pub display_name: String,
    pub category: ProcessCategory,
    #[allow(dead_code)] // Task 4/5 的界面会按进程类型展示。
    pub flavor: ProcessFlavor,
    pub bytes: u64,
    pub related_tabs: Vec<String>,
    pub source: MemorySource,
}

#[derive(Clone, Debug)]
pub struct StatsSnapshot {
    #[allow(dead_code)] // Task 4 的采样调度会读取此时间戳。
    pub sampled_at: Instant,
    pub wall_time: SystemTime,
    pub kernel_total: u64,
    pub pages_total: u64,
    pub processes: Vec<ProcessMetric>,
    #[allow(dead_code)] // Task 4/5 的界面会展示内存压力。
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

pub fn aggregate_snapshot(
    sampled_at: Instant,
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
        sampled_at,
        wall_time,
        kernel_total,
        pages_total,
        processes,
        pressure,
        memory_source,
    })
}

pub fn visible_processes(snapshot: &StatsSnapshot, filter: ProcessFilter) -> Vec<&ProcessMetric> {
    let mut rows: Vec<_> = snapshot
        .processes
        .iter()
        .filter(|p| match filter {
            ProcessFilter::All => true,
            ProcessFilter::Kernel => p.category == ProcessCategory::Kernel,
            ProcessFilter::Web => p.category == ProcessCategory::Web,
        })
        .collect();
    rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.pid.cmp(&b.pid)));
    rows
}

pub struct DashboardState {
    pub snapshot: Option<StatsSnapshot>,
    pub history: TrendHistory,
    pub trend_range: TrendRange,
    #[allow(dead_code)] // Task 4/5 的筛选交互会读写此字段。
    pub filter: ProcessFilter,
    #[allow(dead_code)] // Task 4/5 的展开交互会读写此字段。
    pub expanded: bool,
    #[allow(dead_code)] // Task 5 的趋势图悬停会读写此字段。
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
    use std::time::{Instant, SystemTime};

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
        let s = aggregate_snapshot(
            Instant::now(),
            SystemTime::now(),
            kernel,
            tabs,
            &readings,
            Some(1),
        )
        .unwrap();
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
        let error = aggregate_snapshot(
            Instant::now(),
            SystemTime::now(),
            kernel,
            tabs,
            &readings,
            None,
        )
        .unwrap_err();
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
        let s = aggregate_snapshot(
            Instant::now(),
            SystemTime::now(),
            kernel,
            vec![],
            &readings,
            None,
        )
        .unwrap();
        assert_eq!(s.memory_source, MemorySourceSummary::Rss);
    }

    #[test]
    fn rejected_sample_keeps_last_valid_snapshot_and_history() {
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let readings = HashMap::from([(10, reading(80))]);
        let snapshot = aggregate_snapshot(
            Instant::now(),
            SystemTime::now(),
            kernel,
            vec![],
            &readings,
            Some(1),
        )
        .unwrap();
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
        let snapshot = aggregate_snapshot(
            Instant::now(),
            SystemTime::now(),
            kernel,
            vec![],
            &readings,
            Some(1),
        )
        .unwrap();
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
        let snapshot = aggregate_snapshot(
            Instant::now(),
            SystemTime::now(),
            kernel,
            vec![],
            &readings,
            Some(1),
        )
        .unwrap();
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
        let s = aggregate_snapshot(
            Instant::now(),
            SystemTime::now(),
            kernel,
            tabs,
            &readings,
            None,
        )
        .unwrap();
        let all = visible_processes(&s, ProcessFilter::All);
        assert_eq!(
            all.iter().map(|p| p.pid).collect::<Vec<_>>(),
            vec![20, 10, 11]
        );
        assert!(visible_processes(&s, ProcessFilter::Kernel)
            .iter()
            .all(|p| p.category == ProcessCategory::Kernel));
        assert_eq!(visible_processes(&s, ProcessFilter::Web).len(), 1);
    }
}
