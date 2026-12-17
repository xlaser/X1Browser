//! 后台标签休眠的共同规则：休眠时长（5 分钟～24 小时，或永不休眠）、哪些标签到点了。
//!
//! 两个壳的主循环每隔几秒（[`CHECK_INTERVAL`]）把窗口里的标签状态交进 [`plan`]，
//! 按它给的结果去关掉页面（休眠）或者顺延正在播放音视频的标签。判断全在这里，壳只负责
//! 取状态和动手，避免两端各写一套、时间一长就不一样。

use std::time::Duration;

/// 永不休眠（[`Prefs::tab_sleep_minutes`](crate::prefs::Prefs::tab_sleep_minutes) 取这个值）
pub const NEVER: i32 = 0;
/// 能设的最短休眠时间（分钟）
pub const MIN_MINUTES: i32 = 5;
/// 能设的最长休眠时间（分钟）：24 小时
pub const MAX_MINUTES: i32 = 24 * 60;
/// 没设过时的默认休眠时间（分钟）：和旧版一样，30 分钟
pub const DEFAULT_MINUTES: i32 = 30;

/// 设置界面里的档位（分钟，文字）。`NEVER`（永不休眠）排在最后
pub const CHOICES: &[(i32, &str)] = &[
    (5, "5 分钟"),
    (10, "10 分钟"),
    (15, "15 分钟"),
    (30, "30 分钟"),
    (60, "1 小时"),
    (120, "2 小时"),
    (240, "4 小时"),
    (480, "8 小时"),
    (720, "12 小时"),
    (1440, "24 小时"),
    (NEVER, "永不休眠"),
];

/// 两次休眠检查至少隔多久：轮询比这勤得多，没必要每次去问一遍进程内存
pub const CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// 内存紧张时提前休眠：系统内存压力 ≥ 2 满这么久（原来就是 10 秒）
const PRESSURE_MIN: Duration = Duration::from_secs(10);
/// 页面进程总占用超预算时提前休眠：满这么久（原来就是 60 秒）
const BUDGET_MIN: Duration = Duration::from_secs(60);

/// 某个分钟数是不是设置里的合法档位（包含 [`NEVER`]）
pub fn is_choice(minutes: i32) -> bool {
    CHOICES.iter().any(|(m, _)| *m == minutes)
}

/// 分钟数在 [`CHOICES`] 里是第几档（下标）；认不出的按默认时长算
pub fn choice_index(minutes: i32) -> usize {
    let target = if is_choice(minutes) { minutes } else { DEFAULT_MINUTES };
    CHOICES.iter().position(|(m, _)| *m == target).unwrap_or(0)
}

/// 第 `index` 档是多少分钟；越界给默认时长
pub fn minutes_at(index: usize) -> i32 {
    CHOICES.get(index).map_or(DEFAULT_MINUTES, |(m, _)| *m)
}

/// 休眠时长在界面上的文字（「30 分钟」「24 小时」「永不休眠」）；认不出的按默认时长显示
pub fn label(minutes: i32) -> &'static str {
    let target = if is_choice(minutes) { minutes } else { DEFAULT_MINUTES };
    CHOICES.iter().find(|(m, _)| *m == target).map(|(_, text)| *text).unwrap_or("30 分钟")
}

/// 设置界面里下拉的每一项文字
pub fn titles() -> Vec<String> {
    CHOICES.iter().map(|(_, text)| text.to_string()).collect()
}

/// 一个标签在休眠检查时的状态（按窗口里的标签顺序传进来）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabStatus {
    /// 当前标签：从不休眠
    pub current: bool,
    /// 已经休眠了
    pub suspended: bool,
    /// 正在加载（地址还没提交完）：这次跳过，免得把正在打开的那一页丢掉
    pub loading: bool,
    /// 距上次被看多久
    pub idle: Duration,
}

/// 一轮休眠检查的结果
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SleepPlan {
    /// 这一轮挑中要休眠的标签下标：最久没看的那个；一轮最多一个
    pub suspend: Option<usize>,
    /// 正在播放音视频、这次被顺延的标签下标：调用方把它们的「上次活跃」改到现在
    pub defer: Vec<usize>,
}

/// 一轮后台标签休眠检查。`minutes` 是休眠时长（[`NEVER`] 表示永不休眠）；
/// `pressure` 是系统内存压力（1 正常 / 2 警告 / 4 严重）；`over_budget` 是页面进程总占用超过了预算；
/// `playing` 问下标对应的标签是不是正在播放音视频（只在真的到点时问，不问遍每个标签）。
///
/// 规则（两个壳一致，旧版固定 30 分钟时的行为原样保留）：
/// - 永不休眠：什么都不做，内存紧张时也不休眠
/// - 当前标签、已经休眠的、正在加载的：跳过
/// - 超过设定时长没看，或者内存紧张（压力 ≥ 2 满 10 秒 / 超预算满 60 秒）：到点
/// - 到点但正在播放音视频：不休眠，顺延（活跃时间改到现在，等停了再算）
/// - 一轮只挑一个，优先最久没看的；下一轮再看其余到点的
pub fn plan(
    minutes: i32,
    pressure: i32,
    over_budget: bool,
    tabs: &[TabStatus],
    mut playing: impl FnMut(usize) -> bool,
) -> SleepPlan {
    let mut result = SleepPlan::default();
    if minutes <= 0 {
        return result;
    }
    let timeout = Duration::from_secs(minutes as u64 * 60);
    let mut best: Option<(usize, Duration)> = None;
    for (i, tab) in tabs.iter().enumerate() {
        if tab.current || tab.suspended || tab.loading {
            continue;
        }
        let due = tab.idle >= timeout
            || (pressure >= 2 && tab.idle >= PRESSURE_MIN)
            || (over_budget && tab.idle >= BUDGET_MIN);
        if !due {
            continue;
        }
        if playing(i) {
            result.defer.push(i);
            continue;
        }
        if best.is_none_or(|(_, idle)| tab.idle > idle) {
            best = Some((i, tab.idle));
        }
    }
    result.suspend = best.map(|(i, _)| i);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(idle_secs: u64) -> TabStatus {
        TabStatus {
            current: false,
            suspended: false,
            loading: false,
            idle: Duration::from_secs(idle_secs),
        }
    }

    #[test]
    fn the_choices_cover_five_minutes_to_a_day_and_never() {
        // 时长从短到长排，最后一档是永不休眠（它的值 0 不代表最短，单独看）
        let minutes: Vec<i32> = CHOICES.iter().map(|(m, _)| *m).collect();
        let timed = &minutes[..minutes.len() - 1];
        let mut sorted = timed.to_vec();
        sorted.sort();
        assert_eq!(timed, sorted.as_slice(), "时长部分从短到长");
        assert_eq!(timed.first(), Some(&MIN_MINUTES), "最短 5 分钟");
        assert_eq!(timed.last(), Some(&MAX_MINUTES), "最长 24 小时");
        assert_eq!(minutes.last(), Some(&NEVER), "最后一档是永不休眠");
        assert_eq!(CHOICES.iter().map(|(_, t)| *t).last(), Some("永不休眠"));
        for (m, text) in CHOICES {
            assert_eq!(label(*m), *text);
            assert_eq!(minutes_at(choice_index(*m)), *m, "{text}");
            assert!(is_choice(*m));
        }
        // 每小时的档位和文字一致
        assert_eq!(label(1440), "24 小时");
        assert_eq!(label(60), "1 小时");
        assert_eq!(label(30), "30 分钟");
        assert_eq!(label(NEVER), "永不休眠");
    }

    #[test]
    fn unknown_values_fall_back_to_the_default() {
        assert!(!is_choice(7));
        assert!(!is_choice(-5));
        assert!(!is_choice(2000));
        assert_eq!(minutes_at(choice_index(7)), DEFAULT_MINUTES);
        assert_eq!(minutes_at(999), DEFAULT_MINUTES);
        assert_eq!(label(7), "30 分钟");
        assert_eq!(choice_index(-5), choice_index(DEFAULT_MINUTES));
    }

    #[test]
    fn a_background_tab_sleeps_after_the_configured_time() {
        let tabs = [tab(4 * 60), tab(5 * 60 + 1)];
        // 5 分钟档：4 分钟不够，5 分钟刚过就到点，选最久没看的那个
        let p = plan(5, 1, false, &tabs, |_| false);
        assert_eq!(p.suspend, Some(1));
        assert!(p.defer.is_empty());
        // 设成 24 小时：同样的两个标签还不到点
        assert_eq!(plan(1440, 1, false, &tabs, |_| false).suspend, None);
        let long = [tab(23 * 3600), tab(24 * 3600 + 1)];
        assert_eq!(plan(1440, 1, false, &long, |_| false).suspend, Some(1));
        // 默认 30 分钟：原来 30 分钟那条保持不变
        let old = [tab(29 * 60), tab(31 * 60)];
        assert_eq!(plan(DEFAULT_MINUTES, 1, false, &old, |_| false).suspend, Some(1));
    }

    #[test]
    fn never_sleeps_does_nothing_even_under_memory_pressure() {
        let tabs = [tab(400 * 3600)];
        assert_eq!(plan(NEVER, 4, true, &tabs, |_| false), SleepPlan::default());
        assert_eq!(plan(-1, 4, true, &tabs, |_| false), SleepPlan::default());
    }

    #[test]
    fn pressure_and_budget_pick_the_longest_idle() {
        let tabs = [tab(5), tab(11), tab(61)];
        // 压力 ≥ 2：满 10 秒就到点；两个到点的里挑最久没看的（61 秒）
        assert_eq!(plan(1440, 2, false, &tabs, |_| false).suspend, Some(2));
        // 不到 10 秒的不动
        assert_eq!(plan(1440, 2, false, &[tab(5)], |_| false).suspend, None);
        // 压力正常：只到 61 秒的也不够 24 小时，但超预算满 60 秒会提前休眠
        assert_eq!(plan(1440, 1, false, &tabs, |_| false).suspend, None);
        assert_eq!(plan(1440, 1, true, &tabs, |_| false).suspend, Some(2));
        // 当前标签、已休眠、正在加载的都不碰
        let skipped = [
            TabStatus { current: true, ..tab(400 * 3600) },
            TabStatus { suspended: true, ..tab(400 * 3600) },
            TabStatus { loading: true, ..tab(400 * 3600) },
        ];
        assert_eq!(plan(5, 4, true, &skipped, |_| false).suspend, None);
    }

    #[test]
    fn a_tab_playing_audio_is_deferred_instead_of_slept() {
        let tabs = [tab(31 * 60), tab(40 * 60)];
        // 两个都到点了，但 0 号在出声：跳过它并顺延，挑 1 号
        let p = plan(DEFAULT_MINUTES, 1, false, &tabs, |i| i == 0);
        assert_eq!(p.suspend, Some(1));
        assert_eq!(p.defer, vec![0]);
        // 唯一到点的那个在出声：这次谁都不休眠，只顺延它
        let p = plan(DEFAULT_MINUTES, 1, false, &tabs[..1], |_| true);
        assert_eq!(p.suspend, None);
        assert_eq!(p.defer, vec![0]);
        // 没到点的标签不去问播放状态
        let mut asked = Vec::new();
        let recent = [tab(60), tab(120)];
        let _ = plan(DEFAULT_MINUTES, 1, false, &recent, |i| {
            asked.push(i);
            false
        });
        assert_eq!(asked, Vec::<usize>::new(), "没到点不问");
    }

    #[test]
    fn one_tab_per_round_longest_idle_first() {
        let tabs = [tab(10 * 60), tab(20 * 60), tab(40 * 60)];
        assert_eq!(plan(5, 1, false, &tabs, |_| false).suspend, Some(2));
        // 最久没看的去掉后，下一轮挑下一个
        assert_eq!(plan(5, 1, false, &tabs[..2], |_| false).suspend, Some(1));
    }
}
