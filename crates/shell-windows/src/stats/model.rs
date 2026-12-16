//! 状态面板的数据模型：一次快照、进程排行的筛选与排序、面板记着的交互状态。
//! 和 macOS 版是同一份规则。差别只有两处，都是平台决定的：
//! - Windows 这边读数只有一种（各进程的专用提交），没有 macOS 那边「实际内存 / RSS 兜底」之分；
//! - WebView2 不公开「哪个页面进程属于哪个标签」：这层对应关系由 stats::pids 自己探出来，
//!   探到的页面进程显示标签标题，探不到的按编号列。

use super::chart::{TrendHistory, TrendRange, TrendSample};
use core::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::SystemTime;
use windows::Win32::Globalization::{
    CompareStringW, GetUserDefaultLCID, CSTR_GREATER_THAN, CSTR_LESS_THAN, NORM_IGNORECASE,
    SORT_DIGITSASNUMBERS,
};

/// 进程归哪一类：所有标签共用的，还是某个（些）标签自己的
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessCategory {
    /// 共用的：浏览器自己 + 页面引擎的主进程、GPU、辅助进程
    Kernel,
    /// 渲染网页的进程
    Web,
}

/// 进程是干什么的
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessFlavor {
    /// 浏览器自己的进程（界面、标签栏这些）
    Shell,
    /// 页面引擎的主进程
    Browser,
    Gpu,
    /// 网络、存储、音频这一类辅助进程
    Utility,
    SandboxHelper,
    /// 渲染网页的进程
    Web,
}

#[derive(Clone, Debug)]
pub struct ProcessMetric {
    pub pid: u32,
    pub display_name: String,
    pub category: ProcessCategory,
    pub flavor: ProcessFlavor,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct StatsSnapshot {
    pub wall_time: SystemTime,
    pub kernel_total: u64,
    pub pages_total: u64,
    pub processes: Vec<ProcessMetric>,
    pub pressure: Option<i32>,
}

impl StatsSnapshot {
    pub fn total_bytes(&self) -> u64 {
        self.kernel_total + self.pages_total
    }
}

/// 一个共用的进程
#[derive(Clone, Copy, Debug)]
pub struct KernelProcess {
    pub pid: u32,
    pub flavor: ProcessFlavor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectError {
    MissingReading(u32),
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
/// 把此刻读到的进程合成一份快照。`kernel` 是共用的进程，`pages` 是页面进程的编号，`titles` 是
/// 各页面进程渲染着的那个标签的标题（对不上号的没有，见 pids）；`readings` 是各进程读到的字节数。
/// 缺了谁的读数就整份不要（[`CollectError::MissingReading`]），不用零去凑一个假的合计
pub fn aggregate_snapshot(
    wall_time: SystemTime,
    kernel: Vec<KernelProcess>,
    pages: Vec<u32>,
    titles: &HashMap<u32, String>,
    readings: &HashMap<u32, u64>,
    pressure: Option<i32>,
) -> Result<StatsSnapshot, CollectError> {
    fn required(readings: &HashMap<u32, u64>, pid: u32) -> Result<u64, CollectError> {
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
        let bytes = required(readings, item.pid)?;
        kernel_total += bytes;
        // 可能有多个的带上编号，列表里分得清；只有一个的不带
        let display_name = match item.flavor {
            ProcessFlavor::Utility => format!("WebView2 辅助进程 {}", item.pid),
            ProcessFlavor::Shell => "X1Browser（本体）".to_string(),
            ProcessFlavor::Browser => "WebView2（主进程）".to_string(),
            ProcessFlavor::Gpu => "WebView2 GPU".to_string(),
            ProcessFlavor::SandboxHelper => "WebView2 沙箱助手".to_string(),
            ProcessFlavor::Web => unreachable!("页面进程不能进共用进程的输入"),
        };
        processes.push(ProcessMetric {
            pid: item.pid,
            display_name,
            category: ProcessCategory::Kernel,
            flavor: item.flavor,
            bytes,
        });
    }

    let mut seen_pages = HashSet::new();
    let mut pages_total = 0;
    for pid in pages {
        if !seen_pages.insert(pid) {
            continue;
        }
        let bytes = required(readings, pid)?;
        pages_total += bytes;
        // 知道它渲染的是哪个标签就显示那个标签的标题，和 macOS 版一样；对不上号的只有编号
        let display_name = titles.get(&pid).cloned().unwrap_or_else(|| format!("页面进程 {pid}"));
        processes.push(ProcessMetric {
            pid,
            display_name,
            category: ProcessCategory::Web,
            flavor: ProcessFlavor::Web,
            bytes,
        });
    }

    Ok(StatsSnapshot {
        wall_time,
        kernel_total,
        pages_total,
        processes,
        pressure,
    })
}

/// 与系统名称排序一致：忽略大小写、数字按数值（「页面进程 9」排在「页面进程 10」前面）。
/// 中文的先后跟随系统区域设置
pub fn compare_names(left: &str, right: &str) -> Ordering {
    let (left, right) = (wide(left), wide(right));
    let flags = (NORM_IGNORECASE | SORT_DIGITSASNUMBERS).0;
    let result = unsafe { CompareStringW(GetUserDefaultLCID(), flags, &left, &right) };
    if result == CSTR_LESS_THAN {
        Ordering::Less
    } else if result == CSTR_GREATER_THAN {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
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
/// 面板此刻记着的交互状态和最近一份快照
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
            filter: ProcessFilter::default(),
            sort: ProcessSort::default(),
            expanded: false,
            hover_x: None,
            stale: false,
        }
    }
}

// 这些状态变更也直接给各个自检用；产品路径和测试路径共用，不额外包一层测试专用状态
#[allow(dead_code)]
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

    /// 页面进程归到标签上了（见 stats::pids）：给手头这份快照里的页面进程行换上标签标题。
    /// 返回有没有改动——改了才需要重画进程区。不重新读内存，不打乱采样的节律
    pub fn relabel_pages(&mut self, titles: &HashMap<u32, String>) -> bool {
        let Some(snapshot) = self.snapshot.as_mut() else { return false };
        let mut changed = false;
        for process in snapshot.processes.iter_mut().filter(|process| process.category == ProcessCategory::Web) {
            let name = titles.get(&process.pid).cloned().unwrap_or_else(|| format!("页面进程 {}", process.pid));
            if name != process.display_name {
                process.display_name = name;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::SystemTime;

    const MIB: u64 = 1024 * 1024;

    fn shell(pid: u32, flavor: ProcessFlavor) -> KernelProcess {
        KernelProcess { pid, flavor }
    }

    /// 一份快照：共用进程 `kernel`（编号, 类型, MB），页面进程 `pages`（编号, MB）
    fn snapshot(
        kernel: &[(u32, ProcessFlavor, u64)],
        pages: &[(u32, u64)],
    ) -> StatsSnapshot {
        let mut readings = HashMap::new();
        let kernel: Vec<KernelProcess> = kernel
            .iter()
            .map(|(pid, flavor, mb)| {
                readings.insert(*pid, mb * MIB);
                shell(*pid, *flavor)
            })
            .collect();
        let pages: Vec<u32> = pages
            .iter()
            .map(|(pid, mb)| {
                readings.insert(*pid, mb * MIB);
                *pid
            })
            .collect();
        aggregate_snapshot(SystemTime::now(), kernel, pages, &HashMap::new(), &readings, Some(1)).unwrap()
    }

    #[test]
    fn totals_follow_the_categories_and_duplicates_are_dropped() {
        let s = snapshot(
            &[
                (10, ProcessFlavor::Shell, 80),
                (11, ProcessFlavor::Gpu, 20),
                (11, ProcessFlavor::Gpu, 20),
            ],
            &[(20, 30), (20, 30), (21, 5)],
        );
        assert_eq!(s.kernel_total, 100 * MIB);
        assert_eq!(s.pages_total, 35 * MIB);
        assert_eq!(s.total_bytes(), 135 * MIB);
        let pids: Vec<u32> = s.processes.iter().map(|p| p.pid).collect();
        assert_eq!(pids, [10, 11, 20, 21], "同一个编号只算一次");
        let names: Vec<&str> = s.processes.iter().map(|p| p.display_name.as_str()).collect();
        assert_eq!(
            names,
            ["X1Browser（本体）", "WebView2 GPU", "页面进程 20", "页面进程 21"]
        );
    }
    #[test]
    fn missing_reading_is_an_error_not_zero() {
        let kernel = vec![shell(10, ProcessFlavor::Shell)];
        let readings = HashMap::from([(10, 80 * MIB)]);
        let error =
            aggregate_snapshot(SystemTime::now(), kernel, vec![20], &HashMap::new(), &readings, None).unwrap_err();
        assert_eq!(error, CollectError::MissingReading(20));
    }

    #[test]
    fn only_kinds_that_can_have_several_carry_a_pid() {
        let s = snapshot(
            &[
                (10, ProcessFlavor::Shell, 1),
                (11, ProcessFlavor::Browser, 1),
                (12, ProcessFlavor::SandboxHelper, 1),
                (13, ProcessFlavor::Utility, 1),
                (14, ProcessFlavor::Utility, 1),
            ],
            &[(15, 1)],
        );
        let names: Vec<&str> = s.processes.iter().map(|p| p.display_name.as_str()).collect();
        assert_eq!(
            names,
            [
                "X1Browser（本体）",
                "WebView2（主进程）",
                "WebView2 沙箱助手",
                "WebView2 辅助进程 13",
                "WebView2 辅助进程 14",
                "页面进程 15",
            ]
        );
        assert!(s.processes[..5].iter().all(|p| p.category == ProcessCategory::Kernel));
    }

    #[test]
    fn page_processes_are_named_after_the_tab_they_render() {
        let mut readings = HashMap::new();
        let kernel = vec![shell(10, ProcessFlavor::Shell), shell(11, ProcessFlavor::Utility)];
        readings.insert(10, 80 * MIB);
        readings.insert(11, 3 * MIB);
        let pages = vec![20, 21, 22];
        for pid in &pages {
            readings.insert(*pid, 30 * MIB);
        }
        // 21 号对不上号（还没探到，或者它渲染的标签已经关了）
        let titles = HashMap::from([(20, "GitHub".to_string()), (22, "X1Browser 文档".to_string())]);
        let s = aggregate_snapshot(SystemTime::now(), kernel, pages, &titles, &readings, None).unwrap();
        let names: Vec<&str> = s.processes.iter().map(|p| p.display_name.as_str()).collect();
        assert_eq!(
            names,
            ["X1Browser（本体）", "WebView2 辅助进程 11", "GitHub", "页面进程 21", "X1Browser 文档"]
        );
        // 标题只管这一行叫什么：类别、字节、合计都不受影响
        assert!(s.processes[2..].iter().all(|p| p.category == ProcessCategory::Web && p.bytes == 30 * MIB));
        assert_eq!(s.pages_total, 90 * MIB);
    }

    #[test]
    fn relabeling_rewrites_only_page_rows_and_tells_if_anything_changed() {
        let mut state = DashboardState::default();
        assert!(!state.relabel_pages(&HashMap::from([(20, "GitHub".to_string())])), "还没有快照");
        state.accept(snapshot(&[(10, ProcessFlavor::Shell, 80)], &[(20, 30), (21, 5)]));
        let history_len = state.history.len();
        let names = |state: &DashboardState| -> Vec<String> {
            state.snapshot.as_ref().unwrap().processes.iter().map(|p| p.display_name.clone()).collect()
        };
        let github = HashMap::from([(20, "GitHub".to_string())]);
        assert!(state.relabel_pages(&github));
        assert_eq!(names(&state), ["X1Browser（本体）", "GitHub", "页面进程 21"]);
        // 同一份标题再来一次：什么都不改
        assert!(!state.relabel_pages(&github));
        // 标签关了、对不上号了：退回编号
        assert!(state.relabel_pages(&HashMap::new()));
        assert_eq!(names(&state), ["X1Browser（本体）", "页面进程 20", "页面进程 21"]);
        // 共用进程的行不归这里管；换名字不另起采样点
        assert_eq!(state.snapshot.as_ref().unwrap().processes[0].display_name, "X1Browser（本体）");
        assert_eq!(state.history.len(), history_len);
        assert!(!state.stale);
    }

    #[test]
    fn rejected_sample_keeps_last_valid_snapshot_and_history() {
        let mut state = DashboardState::default();
        state.accept(snapshot(&[(10, ProcessFlavor::Shell, 80)], &[]));
        let expected_total = state.snapshot.as_ref().unwrap().total_bytes();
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
        state.accept(snapshot(&[(10, ProcessFlavor::Shell, 80)], &[]));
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
        assert_eq!(state.trend_range, TrendRange::OneMinute);
        state.set_trend_range(TrendRange::FiveMinutes);
        state.accept(snapshot(&[(10, ProcessFlavor::Shell, 80)], &[]));
        assert_eq!(state.trend_range, TrendRange::FiveMinutes);
    }

    #[test]
    fn process_filter_sorts_by_numeric_bytes() {
        let s = snapshot(
            &[(10, ProcessFlavor::Shell, 100), (11, ProcessFlavor::Gpu, 20)],
            &[(20, 300)],
        );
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

    #[test]
    fn processes_sort_by_memory_and_name_in_both_directions() {
        let metric = |pid: u32, name: &str, mb: u64| ProcessMetric {
            pid,
            display_name: name.into(),
            category: ProcessCategory::Web,
            flavor: ProcessFlavor::Web,
            bytes: mb * MIB,
        };
        let mut snapshot = snapshot(&[(10, ProcessFlavor::Shell, 70)], &[]);
        snapshot.processes.extend([
            metric(21, "标签 10", 30),
            metric(22, "标签 2", 50),
            metric(23, "alpha", 50),
            metric(24, "Beta", 10),
            metric(25, "same", 20),
            metric(26, "same", 20),
        ]);
        let position =
            |names: &[&str], name: &str| names.iter().position(|found| *found == name).unwrap();
        let names_of = |sort: ProcessSort| -> Vec<&str> {
            visible_processes(&snapshot, ProcessFilter::All, sort)
                .into_iter()
                .map(|process| process.display_name.as_str())
                .collect()
        };
        let pids_of = |sort: ProcessSort| -> Vec<u32> {
            visible_processes(&snapshot, ProcessFilter::All, sort)
                .into_iter()
                .map(|process| process.pid)
                .collect()
        };
        // 内存相同（50、20 各一对）时按 PID 升序，保证顺序确定。
        assert_eq!(
            names_of(ProcessSort::BY_MEMORY),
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
            names_of(ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory)),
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
        let name_asc = names_of(ProcessSort::BY_NAME);
        assert!(
            position(&name_asc, "标签 2") < position(&name_asc, "标签 10"),
            "{name_asc:?}"
        );
        assert!(
            position(&name_asc, "alpha") < position(&name_asc, "Beta"),
            "{name_asc:?}"
        );
        let name_desc = names_of(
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
            names.iter()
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

    #[test]
    fn name_comparison_ignores_case_and_reads_numbers_as_values() {
        assert_eq!(compare_names("页面进程 9", "页面进程 10"), Ordering::Less);
        assert_eq!(compare_names("页面进程 10", "页面进程 9"), Ordering::Greater);
        assert_eq!(compare_names("Page 2", "page 2"), Ordering::Equal);
        assert_eq!(compare_names("alpha", "Beta"), Ordering::Less);
        assert_eq!(compare_names("标签 2", "标签 10"), Ordering::Less);
    }
}
