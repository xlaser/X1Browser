//! 趋势图的规则：记录窗口、断线、刻度、满窗口时左端的接点。和 macOS 版是同一份规则。

use std::collections::VecDeque;
use std::time::{Duration, SystemTime};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrendSample {
    pub wall_time: SystemTime,
    pub total_bytes: u64,
}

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
pub struct ChartSegment {
    pub points: Vec<ChartPoint>,
}

#[derive(Debug)]
pub struct ChartGeometry {
    pub scale: Scale,
    pub start: SystemTime,
    pub end: SystemTime,
    pub segments: Vec<ChartSegment>,
    /// 满窗口时折线在横轴左端（窗口起点）处的接点；只用于绘制，
    /// 不参与刻度、摘要和悬停。
    pub lead_in: Option<ChartPoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Baseline {
    RecordStart,
    FullWindow,
}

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
    /// 已被 5 分钟上限淘汰的最后一个样本：用来判断窗口起点之前是否已有记录。
    last_evicted: Option<TrendSample>,
}

impl TrendHistory {
    pub fn push(&mut self, sample: TrendSample) {
        if self
            .samples
            .back()
            .is_some_and(|last| sample.wall_time < last.wall_time)
        {
            self.samples.clear();
            self.last_evicted = None;
        }
        self.samples.push_back(sample);
        if let Some(cutoff) = sample.wall_time.checked_sub(MAX_HISTORY) {
            while self
                .samples
                .front()
                .is_some_and(|front| front.wall_time < cutoff)
            {
                self.last_evicted = self.samples.front().copied();
                self.samples.pop_front();
            }
        }
    }

    pub fn samples(&self) -> impl Iterator<Item = &TrendSample> {
        self.samples.iter()
    }
    pub fn len(&self) -> usize {
        self.samples.len()
    }
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    fn samples_for(&self, range: TrendRange) -> impl Iterator<Item = &TrendSample> {
        let cutoff = self
            .samples
            .back()
            .and_then(|last| last.wall_time.checked_sub(range.duration()));
        self.samples().filter(move |sample| match cutoff {
            Some(cutoff) => sample.wall_time >= cutoff,
            None => true,
        })
    }

    /// 窗口起点处或之前的最后一个样本；历史里找不到时退到淘汰记录。
    fn anchored_at(&self, cutoff: SystemTime) -> Option<TrendSample> {
        self.samples
            .iter()
            .rev()
            .find(|sample| sample.wall_time <= cutoff)
            .copied()
            .or(self.last_evicted)
    }

    /// 当前档位的窗口是否被连续记录覆盖：起点处或之前已有样本，且它与窗口内
    /// 最早样本的间隔不超过断线阈值。
    ///
    /// 不能看「窗口内首末跨度是否达到档位时长」：实际节拍是 2.1 秒而不是 2 秒，
    /// 窗口内最早样本总落在起点之后，跨度永远差一点。
    fn covers_window(&self, range: TrendRange) -> bool {
        let Some(last) = self.samples.back() else {
            return false;
        };
        let Some(cutoff) = last.wall_time.checked_sub(range.duration()) else {
            return false;
        };
        let Some(anchor) = self.anchored_at(cutoff) else {
            return false;
        };
        let Some(first) = self.samples_for(range).next() else {
            return false;
        };
        first
            .wall_time
            .duration_since(anchor.wall_time)
            .is_ok_and(|gap| gap <= GAP)
    }

    pub fn summary(&self, range: TrendRange) -> Option<TrendSummary> {
        if self.is_empty() {
            return None;
        }
        let last = self.samples.back()?;
        let first = *self.samples_for(range).next()?;
        let peak = self
            .samples_for(range)
            .map(|sample| sample.total_bytes)
            .max()?;
        Some(TrendSummary {
            current_bytes: last.total_bytes,
            peak_bytes: peak,
            delta_bytes: last.total_bytes as i128 - first.total_bytes as i128,
            baseline: if self.covers_window(range) {
                Baseline::FullWindow
            } else {
                Baseline::RecordStart
            },
        })
    }
}

fn nice_step_at_least(value: u64) -> u64 {
    if value <= 1 {
        return 1;
    }
    let exponent = (value as f64).log10().floor().max(0.0) as u32;
    let base = 10u64.saturating_pow(exponent);
    for multiplier in [1, 2, 5, 10] {
        if let Some(step) = base.checked_mul(multiplier) {
            if step >= value {
                return step.max(1);
            }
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
    let span = u128::from(raw_high) - u128::from(raw_low) + 1;
    let mut step = nice_step_at_least((span / 2) as u64);
    loop {
        let low = (raw_low / step).saturating_mul(step);
        let high = (u128::from(low) + u128::from(step) * 2).min(u128::from(u64::MAX)) as u64;
        if high >= raw_high || step >= u64::MAX / 4 {
            let mid = u128::from(low) + u128::from(step);
            if low <= min_bytes && high >= max_bytes && mid < u128::from(high) {
                return Scale {
                    min_bytes: low,
                    max_bytes: high,
                    ticks: [low, mid as u64, high],
                };
            }
            let low = low.min(u64::MAX - 2);
            let high = u64::MAX;
            let mid = low + (high - low) / 2;
            return Scale {
                min_bytes: low,
                max_bytes: high,
                ticks: [low, mid, high],
            };
        }
        step = nice_step_at_least(step.saturating_add(1));
    }
}

pub fn geometry(
    history: &TrendHistory,
    range: TrendRange,
    width: f64,
    height: f64,
) -> Option<ChartGeometry> {
    let first = *history.samples_for(range).next()?;
    let last = *history.samples.back()?;
    let covered = history.covers_window(range);
    let start = if covered {
        last.wall_time
            .checked_sub(range.duration())
            .unwrap_or(first.wall_time)
    } else {
        first.wall_time
    };
    let seconds = last
        .wall_time
        .duration_since(start)
        .unwrap_or(Duration::ZERO)
        .as_secs_f64();
    let (min, max) = history
        .samples_for(range)
        .fold((u64::MAX, 0), |(lo, hi), s| {
            (lo.min(s.total_bytes), hi.max(s.total_bytes))
        });
    let scale = scale_from_range(min, max);
    let y_range = (scale.max_bytes - scale.min_bytes) as f64;
    let mut segments: Vec<ChartSegment> = Vec::new();
    let mut previous: Option<TrendSample> = None;

    for &sample in history.samples_for(range) {
        if previous.is_some_and(|p| {
            sample
                .wall_time
                .duration_since(p.wall_time)
                .map(|d| d > GAP)
                .unwrap_or(true)
        }) {
            if segments.last().is_some_and(|s| !s.points.is_empty()) {
                segments.push(ChartSegment { points: Vec::new() });
            }
        }
        if segments.is_empty() {
            segments.push(ChartSegment { points: Vec::new() });
        }
        let elapsed = sample
            .wall_time
            .duration_since(start)
            .unwrap_or(Duration::ZERO)
            .as_secs_f64();
        let x = if seconds == 0.0 {
            width
        } else {
            elapsed / seconds * width
        };
        let y =
            height - (sample.total_bytes.saturating_sub(scale.min_bytes)) as f64 / y_range * height;
        segments
            .last_mut()
            .unwrap()
            .points
            .push(ChartPoint { x, y, sample });
        previous = Some(sample);
    }
    // 满窗口时折线从横轴左端接出：窗口起点之前的样本与窗口内最早样本线性插值。
    // 起点之前的值超出刻度范围时不接，免得窗口外的数值漏进图里。
    let lead_in = match (covered, segments.first().and_then(|s| s.points.first())) {
        (true, Some(first)) if first.x > 0.0 => history
            .anchored_at(start)
            .filter(|anchor| anchor.wall_time < start)
            .and_then(|anchor| {
                let to_first = first
                    .sample
                    .wall_time
                    .duration_since(anchor.wall_time)
                    .ok()?;
                let to_start = start.duration_since(anchor.wall_time).ok()?;
                let bytes = anchor.total_bytes as f64
                    + (first.sample.total_bytes as f64 - anchor.total_bytes as f64)
                        * (to_start.as_secs_f64() / to_first.as_secs_f64());
                (bytes >= scale.min_bytes as f64 && bytes <= scale.max_bytes as f64).then(|| {
                    ChartPoint {
                        x: 0.0,
                        y: height - (bytes - scale.min_bytes as f64) / y_range * height,
                        sample: anchor,
                    }
                })
            }),
        _ => None,
    };
    Some(ChartGeometry {
        scale,
        start,
        end: last.wall_time,
        segments,
        lead_in,
    })
}

pub fn nearest(geometry: &ChartGeometry, x: f64) -> Option<ChartPoint> {
    geometry
        .segments
        .iter()
        .flat_map(|s| &s.points)
        .min_by(|a, b| (a.x - x).abs().total_cmp(&(b.x - x).abs()))
        .copied()
}

pub fn composition_parts(kernel: u64, pages: u64) -> [f64; 2] {
    let total = kernel as f64 + pages as f64;
    if total == 0.0 {
        [0.0, 0.0]
    } else {
        [kernel as f64 / total, pages as f64 / total]
    }
}

pub fn bar_fraction(bytes: u64, max_bytes: u64) -> f64 {
    if max_bytes == 0 {
        0.0
    } else {
        (bytes as f64 / max_bytes as f64).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }
    fn sample(seconds: u64, mb: u64) -> TrendSample {
        TrendSample {
            wall_time: at(seconds),
            total_bytes: mb * 1024 * 1024,
        }
    }

    #[test]
    fn five_minute_history_is_bounded_and_keeps_boundary() {
        let mut h = TrendHistory::default();
        for (t, mb) in [(0, 100), (299, 110), (300, 120)] {
            h.push(sample(t, mb));
        }
        assert_eq!(h.len(), 3, "恰好 300 秒前的样本仍保留");
        h.push(sample(301, 130));
        assert_eq!(
            h.samples().map(|s| s.total_bytes).collect::<Vec<_>>(),
            vec![110 * 1024 * 1024, 120 * 1024 * 1024, 130 * 1024 * 1024]
        );
    }

    #[test]
    fn backward_clock_restarts_history() {
        let mut h = TrendHistory::default();
        h.push(sample(1000, 100));
        h.push(sample(1001, 101));
        h.push(sample(20, 90));
        assert_eq!(h.len(), 1);
        assert_eq!(
            h.summary(TrendRange::OneMinute).unwrap().current_bytes,
            90 * 1024 * 1024
        );
    }

    #[test]
    fn summary_uses_raw_samples_and_signed_delta() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(10, 160));
        h.push(sample(20, 120));
        let s = h.summary(TrendRange::OneMinute).unwrap();
        assert_eq!(s.current_bytes, 120 * 1024 * 1024);
        assert_eq!(s.peak_bytes, 160 * 1024 * 1024);
        assert_eq!(s.delta_bytes, 20 * 1024 * 1024);
        assert_eq!(s.baseline, Baseline::RecordStart);
    }

    #[test]
    fn full_window_changes_baseline_label() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(60, 90));
        let s = h.summary(TrendRange::OneMinute).unwrap();
        assert_eq!(s.baseline, Baseline::FullWindow);
        assert_eq!(s.delta_bytes, -(10 * 1024 * 1024));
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
        assert_eq!(three.peak_bytes, 130 * 1024 * 1024);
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
        assert!(g
            .segments
            .iter()
            .flat_map(|s| &s.points)
            .all(|p| p.sample.total_bytes != 500 * 1024 * 1024));
        // 窗口外的 500 MB 样本不得泄漏进纵轴刻度。
        assert!(g.scale.max_bytes >= 130 * 1024 * 1024);
        assert!(g.scale.max_bytes < 500 * 1024 * 1024);
    }

    #[test]
    fn empty_and_single_sample_are_explicit() {
        let mut h = TrendHistory::default();
        assert!(h.summary(TrendRange::OneMinute).is_none());
        h.push(sample(1, 42));
        let s = h.summary(TrendRange::OneMinute).unwrap();
        assert_eq!(s.current_bytes, s.peak_bytes);
        assert_eq!(s.delta_bytes, 0);
        assert_eq!(s.baseline, Baseline::RecordStart);
    }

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
    fn full_u64_range_scale_is_ordered_and_overflow_free() {
        let s = scale_from_range(0, u64::MAX);
        assert_eq!(s.min_bytes, 0);
        assert_eq!(s.max_bytes, u64::MAX);
        assert_eq!(s.ticks[0], s.min_bytes);
        assert_eq!(s.ticks[2], s.max_bytes);
        assert!(s.ticks[0] < s.ticks[1] && s.ticks[1] < s.ticks[2]);
    }

    #[test]
    fn flat_u64_max_scale_is_ordered_and_overflow_free() {
        let s = scale_from_range(u64::MAX, u64::MAX);
        assert_eq!(s.max_bytes, u64::MAX);
        assert_eq!(s.ticks[0], s.min_bytes);
        assert_eq!(s.ticks[2], s.max_bytes);
        assert!(s.ticks[0] < s.ticks[1] && s.ticks[1] < s.ticks[2]);
    }

    #[test]
    fn geometry_preserves_real_time_and_sleep_gaps() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(10, 110)); // 正常后台间隔，不断线
        h.push(sample(100, 120)); // 超过 30 秒，必须断线
        let g = geometry(&h, TrendRange::ThreeMinutes, 100.0, 50.0).unwrap();
        assert_eq!(g.segments.len(), 2);
        assert_eq!(g.segments[0].points.len(), 2);
        assert_eq!(g.segments[1].points.len(), 1);
        assert!(g.segments[0].points[1].x > g.segments[0].points[0].x);
        assert!(g
            .segments
            .iter()
            .flat_map(|s| &s.points)
            .all(|p| p.x.is_finite() && p.y.is_finite()));
    }

    #[test]
    fn nearest_uses_closest_rendered_sample() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(10, 110));
        h.push(sample(20, 120));
        let g = geometry(&h, TrendRange::OneMinute, 100.0, 50.0).unwrap();
        let first_x = g.segments[0].points[0].x;
        let hit = nearest(&g, first_x + 0.1).unwrap();
        assert_eq!(hit.sample.total_bytes, 100 * 1024 * 1024);
        assert!(
            nearest(&g, -10_000.0).is_some(),
            "只要图中有样本就返回最近点，由视图限制鼠标范围"
        );
    }

    #[test]
    fn composition_and_bar_ratios_handle_zero() {
        assert_eq!(composition_parts(75, 25), [0.75, 0.25]);
        assert_eq!(composition_parts(0, 0), [0.0, 0.0]);
        assert_eq!(bar_fraction(50, 100), 0.5);
        assert_eq!(bar_fraction(10, 0), 0.0);
        assert_eq!(bar_fraction(200, 100), 1.0);
    }

    #[test]
    fn geometry_handles_empty_and_single_sample_histories() {
        let mut h = TrendHistory::default();
        assert!(geometry(&h, TrendRange::OneMinute, 100.0, 50.0).is_none());
        h.push(sample(7, 42));
        let g = geometry(&h, TrendRange::OneMinute, 100.0, 50.0).unwrap();
        assert_eq!(g.start, at(7));
        assert_eq!(g.end, at(7));
        assert!(g.scale.max_bytes > g.scale.min_bytes);
        assert_eq!(g.segments.len(), 1);
        assert_eq!(g.segments[0].points.len(), 1);
        assert_eq!(g.segments[0].points[0].x, 100.0);
        assert!(g.segments[0].points[0].y.is_finite());
    }

    #[test]
    fn geometry_x_positions_use_wall_time_not_sample_index() {
        let mut h = TrendHistory::default();
        h.push(sample(0, 100));
        h.push(sample(10, 110));
        h.push(sample(100, 120));
        let g = geometry(&h, TrendRange::ThreeMinutes, 100.0, 50.0).unwrap();
        assert_eq!(g.segments[0].points[0].x, 0.0);
        assert_eq!(g.segments[0].points[1].x, 10.0);
        assert_eq!(g.segments[1].points[0].x, 100.0);
    }

    /// 按真实节拍生成采样时刻：轮询每 0.3 秒一次，距上次采样满 `interval` 秒才采。
    /// 实际间隔因此是 interval 向上取到 0.3 秒的倍数（2 秒 → 2.1 秒）。
    fn sampled_times(interval: f64, seconds: f64) -> Vec<f64> {
        let mut times = Vec::new();
        let mut last: Option<f64> = None;
        for tick in 0..=(seconds / 0.3) as usize {
            let t = tick as f64 * 0.3;
            if last.is_none_or(|last| t - last >= interval) {
                times.push(t);
                last = Some(t);
            }
        }
        times
    }

    fn sample_at(t: f64, mb: u64) -> TrendSample {
        TrendSample {
            wall_time: UNIX_EPOCH + Duration::from_secs_f64(t),
            total_bytes: mb * 1024 * 1024,
        }
    }

    #[test]
    fn full_window_holds_at_the_real_polling_cadence() {
        // 可见节拍是 2.1 秒而不是理想的 2.0 秒：窗口内最早样本落在起点之后 1.2 秒，
        // 窗口内跨度永远差一点不到 60 秒。满窗口取决于起点之前是否已有记录。
        let times = sampled_times(2.0, 310.0);
        assert!((times[1] - times[0] - 2.1).abs() < 1e-9);
        let mut h = TrendHistory::default();
        for (index, &t) in times.iter().enumerate() {
            h.push(sample_at(t, 100 + index as u64));
        }
        for range in TrendRange::ALL {
            let summary = h.summary(range).unwrap();
            assert_eq!(summary.baseline, Baseline::FullWindow, "{range:?}");
            let g = geometry(&h, range, 100.0, 50.0).unwrap();
            assert_eq!(
                g.end.duration_since(g.start).unwrap(),
                range.duration(),
                "{range:?} 的横轴应从满窗口起点开始"
            );
            // 窗口内最早样本落在起点之后，折线要从横轴左端的接点画起。
            assert!(g.segments[0].points[0].x > 0.0, "{range:?}");
            let lead = g
                .lead_in
                .unwrap_or_else(|| panic!("{range:?} 缺少左端接点"));
            assert_eq!(lead.x, 0.0);
            assert!((0.0..=50.0).contains(&lead.y), "{range:?}");
            // 接点只是插值，不是样本：悬停与摘要都看不到它。
            assert!(g
                .segments
                .iter()
                .flat_map(|s| &s.points)
                .all(|p| p.sample != lead.sample));
        }
        // 5 分钟档的窗口起点之前已没有样本可对照，依据的是淘汰记录。
        assert!(h.samples().next().unwrap().wall_time > at(0));
    }

    #[test]
    fn lead_in_is_skipped_when_the_earlier_sample_leaves_the_scale() {
        // 窗口起点之前 0.1 秒处有一个远高于窗口内任何值的样本：不能接进图里。
        let mut h = TrendHistory::default();
        for (t, mb) in [(199.9, 500), (201.0, 100), (230.0, 110), (260.0, 120)] {
            h.push(sample_at(t, mb));
        }
        let summary = h.summary(TrendRange::OneMinute).unwrap();
        assert_eq!(summary.baseline, Baseline::FullWindow);
        assert_eq!(summary.peak_bytes, 120 * 1024 * 1024);
        let g = geometry(&h, TrendRange::OneMinute, 100.0, 50.0).unwrap();
        assert!(g.segments[0].points[0].x > 0.0);
        assert!(g.lead_in.is_none());
        // 记录不足时没有接点。
        let mut short = TrendHistory::default();
        short.push(sample(0, 100));
        short.push(sample(10, 110));
        assert!(geometry(&short, TrendRange::OneMinute, 100.0, 50.0)
            .unwrap()
            .lead_in
            .is_none());
    }

    #[test]
    fn gap_longer_than_the_line_break_leaves_record_start() {
        // 采样中断 4 分钟后恢复：窗口里只有恢复后的样本，不能当作满窗口。
        let mut h = TrendHistory::default();
        for (t, mb) in [(0.0, 100), (10.0, 110), (250.0, 120), (260.0, 130)] {
            h.push(sample_at(t, mb));
        }
        let summary = h.summary(TrendRange::OneMinute).unwrap();
        assert_eq!(summary.baseline, Baseline::RecordStart);
        assert_eq!(summary.delta_bytes, 10 * 1024 * 1024);
        let g = geometry(&h, TrendRange::OneMinute, 100.0, 50.0).unwrap();
        assert_eq!(g.start, UNIX_EPOCH + Duration::from_secs(250));
    }

    #[test]
    fn backward_clock_forgets_evicted_history() {
        let mut h = TrendHistory::default();
        for t in 0..=310u64 {
            h.push(sample(t, 100));
        }
        assert_eq!(
            h.summary(TrendRange::FiveMinutes).unwrap().baseline,
            Baseline::FullWindow
        );
        // 时钟回拨：历史清空，淘汰记录一并作废，不能据此认定窗口已满。
        h.push(sample(5, 90));
        h.push(sample(6, 95));
        assert_eq!(
            h.summary(TrendRange::OneMinute).unwrap().baseline,
            Baseline::RecordStart
        );
    }

    #[test]
    fn mixed_hidden_and_visible_cadence_still_covers_the_window() {
        // 关闭期间每 10.2 秒一个样本，打开后每 2.1 秒一个。
        let mut h = TrendHistory::default();
        for t in sampled_times(10.0, 310.0) {
            h.push(sample_at(t, 100));
        }
        for t in sampled_times(2.0, 40.0) {
            h.push(sample_at(310.0 + t, 110));
        }
        for range in TrendRange::ALL {
            assert_eq!(h.summary(range).unwrap().baseline, Baseline::FullWindow);
        }
    }
}
