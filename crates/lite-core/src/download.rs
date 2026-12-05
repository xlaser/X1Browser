//! 下载的纯逻辑：状态与按钮、文件名清洗、重名编号、大小/速度/进度文字。
//! 不依赖系统 API，将来 Windows 壳可以复用。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 一条下载记录的状态
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// 等待选保存位置（保存面板排队中）
    Pending,
    /// 已定好位置，传输中
    Active,
    /// 完成
    Done,
    /// 没下完：`cancelled` = 用户主动取消；`resumable` = 有续传数据
    Halted { cancelled: bool, resumable: bool },
}

/// 列表项 hover 时出现的按钮
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Open,
    ShowInFolder,
    Cancel,
    Resume,
    Remove,
}

const PENDING_ACTIONS: &[Action] = &[Action::Cancel];
const ACTIVE_ACTIONS: &[Action] = &[Action::Cancel];
const DONE_ACTIONS: &[Action] = &[Action::Open, Action::ShowInFolder, Action::Remove];
/// 可续传的没下完项（用户取消或网络中断都算）
const RESUMABLE_ACTIONS: &[Action] = &[Action::Resume, Action::Cancel];
/// 不可续传的没下完项：只能放弃（移除）
const DEAD_ACTIONS: &[Action] = &[Action::Cancel];

/// 某个状态下鼠标移上去应出现的按钮（顺序即显示顺序）
pub fn actions(state: &State) -> &'static [Action] {
    match state {
        State::Pending => PENDING_ACTIONS,
        State::Active => ACTIVE_ACTIONS,
        State::Done => DONE_ACTIONS,
        State::Halted { resumable: true, .. } => RESUMABLE_ACTIONS,
        State::Halted { resumable: false, .. } => DEAD_ACTIONS,
    }
}

/// 状态行的标签（下载中的进度文字由 `progress_text` 另给）
pub fn status_text(state: &State) -> &'static str {
    match state {
        State::Pending => "等待选择保存位置",
        State::Active => "下载中",
        State::Done => "已完成",
        State::Halted { cancelled: true, .. } => "已取消",
        State::Halted { cancelled: false, .. } => "已中断",
    }
}

/// 文件名清洗：只取最后一段路径，去掉控制字符和冒号，空则用 `download`。
/// 冒号在 Finder 里显示成斜杠，必须去掉。
pub fn sanitize_filename(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .filter(|c| !c.is_control() && *c != ':' && *c != '\0')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "download".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 同名不覆盖：`名.ext` 已存在则用 `名(1).ext`、`名(2).ext`…（与 Linux 版一致）。
/// `exists` 注入便于测试。
pub fn unique_path(dir: &Path, filename: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let candidate = dir.join(filename);
    if !exists(&candidate) {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = candidate
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..1000 {
        let cand = dir.join(format!("{stem}({i}){ext}"));
        if !exists(&cand) {
            return cand;
        }
    }
    candidate // 兜底：一千个重名，接受覆盖
}

/// 人类可读大小（1024 进制，保留 1 位小数）
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// 速度文字
pub fn format_speed(bps: u64) -> String {
    format!("{}/s", format_size(bps))
}

/// 进度文字。`total` 为 None 表示总大小未知。
pub fn progress_text(done: u64, total: Option<u64>) -> String {
    match total {
        Some(t) if t > 0 => {
            let pct = (done.saturating_mul(100) / t).min(100);
            format!("{pct}% · {} / {}", format_size(done), format_size(t))
        }
        _ => format!("已下载 {}", format_size(done)),
    }
}

/// 最近约 2 秒的平均速度。下载中每 0.3 秒推一次采样。
pub struct SpeedWindow {
    samples: Vec<(Instant, u64)>,
}

const SPEED_WINDOW: Duration = Duration::from_secs(2);

impl SpeedWindow {
    pub fn new() -> Self {
        SpeedWindow { samples: Vec::new() }
    }

    pub fn push(&mut self, at: Instant, bytes: u64) {
        let cutoff = at.checked_sub(SPEED_WINDOW).unwrap_or(at);
        // 只保留窗口边界之前最近的一个采样作为起点
        while self.samples.len() >= 2 && self.samples[1].0 < cutoff {
            self.samples.remove(0);
        }
        self.samples.push((at, bytes));
        if self.samples.len() > 64 {
            let drop = self.samples.len() - 64;
            self.samples.drain(..drop);
        }
    }

    pub fn bps(&self) -> u64 {
        let (Some(&(t0, b0)), Some(&(t1, b1))) = (self.samples.first(), self.samples.last()) else {
            return 0;
        };
        let secs = t1.duration_since(t0).as_secs_f64();
        if secs <= 0.0 {
            return 0;
        }
        ((b1.saturating_sub(b0) as f64) / secs) as u64
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }
}

impl Default for SpeedWindow {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_follow_state() {
        use Action::*;
        use State::*;
        assert_eq!(actions(&Pending), &[Cancel]);
        assert_eq!(actions(&Active), &[Cancel]);
        assert_eq!(actions(&Done), &[Open, ShowInFolder, Remove]);
        assert_eq!(
            actions(&Halted { cancelled: true, resumable: true }),
            &[Resume, Cancel]
        );
        assert_eq!(
            actions(&Halted { cancelled: false, resumable: true }),
            &[Resume, Cancel]
        );
        assert_eq!(
            actions(&Halted { cancelled: false, resumable: false }),
            &[Cancel]
        );
    }

    #[test]
    fn sanitize_and_unique() {
        assert_eq!(sanitize_filename("a/b/c.bin"), "c.bin");
        assert_eq!(sanitize_filename("bad:name\n"), "badname");
        assert_eq!(sanitize_filename("   "), "download");
        assert_eq!(sanitize_filename(""), "download");
        assert_eq!(sanitize_filename(".."), "..");

        let dir = Path::new("/d");
        let taken = ["/d/x.zip", "/d/x(1).zip"];
        let got = unique_path(dir, "x.zip", |p| taken.contains(&p.to_str().unwrap()));
        assert_eq!(got, Path::new("/d/x(2).zip"));
        assert_eq!(unique_path(dir, "y.zip", |_| false), Path::new("/d/y.zip"));
        // 无扩展名/隐藏文件也按规则编号
        let got = unique_path(dir, ".env", |p| p == Path::new("/d/.env"));
        assert_eq!(got, Path::new("/d/.env(1)"));
    }

    #[test]
    fn sizes_and_progress() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(12_900_000), "12.3 MB");
        assert_eq!(format_speed(2_300_000), "2.2 MB/s");
        assert_eq!(progress_text(45, Some(100)), "45% · 45 B / 100 B");
        assert_eq!(progress_text(45, None), "已下载 45 B");
        assert_eq!(progress_text(45, Some(0)), "已下载 45 B");
        assert_eq!(progress_text(150, Some(100)), "100% · 150 B / 100 B");
    }

    #[test]
    fn status_labels() {
        assert_eq!(status_text(&State::Pending), "等待选择保存位置");
        assert_eq!(status_text(&State::Active), "下载中");
        assert_eq!(status_text(&State::Done), "已完成");
        assert_eq!(
            status_text(&State::Halted { cancelled: true, resumable: true }),
            "已取消"
        );
        assert_eq!(
            status_text(&State::Halted { cancelled: false, resumable: true }),
            "已中断"
        );
    }

    #[test]
    fn speed_window_averages_recent_two_seconds() {
        let t0 = Instant::now();
        let mut w = SpeedWindow::new();
        w.push(t0, 0);
        w.push(t0 + Duration::from_secs(1), 1_000_000);
        w.push(t0 + Duration::from_secs(2), 3_000_000);
        assert_eq!(w.bps(), 1_500_000);
        // 十分钟后才有新采样：旧采样被淘汰，只按剩余的算，不会除以超长时间
        w.push(t0 + Duration::from_secs(10), 4_000_000);
        assert!(w.bps() > 0);
        w.reset();
        assert_eq!(w.bps(), 0);
    }
}
