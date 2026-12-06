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
    baseline_sample: Option<TrendSample>,
}

impl TrendHistory {
    pub fn push(&mut self, sample: TrendSample) {
        if self.samples.back().is_some_and(|last| sample.wall_time < last.wall_time) {
            self.samples.clear();
            self.baseline_sample = None;
        }
        if self.baseline_sample.is_none() {
            self.baseline_sample = Some(sample);
        }
        self.samples.push_back(sample);
        if let Some(cutoff) = sample.wall_time.checked_sub(WINDOW) {
            while self.samples.front().is_some_and(|s| s.wall_time <= cutoff) {
                self.baseline_sample = self.samples.pop_front();
            }
        }
    }

    pub fn samples(&self) -> impl Iterator<Item = &TrendSample> { self.samples.iter() }
    pub fn len(&self) -> usize { self.samples.len() }
    pub fn is_empty(&self) -> bool { self.samples.is_empty() }

    pub fn summary(&self) -> Option<TrendSummary> {
        let first = self.baseline_sample.as_ref().or_else(|| self.samples.front())?;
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
        assert_eq!(h.len(), 2, "599 秒样本仍在十分钟边界内");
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
