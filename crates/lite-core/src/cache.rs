//! 缓存大小的设置项，和 Linux 壳内存模式的 LRU 驱逐。
//!
//! 设置里的「缓存大小」指磁盘缓存的上限：磁盘模式下缓存在页面引擎的数据目录里，由壳把上限交给
//! 页面引擎（WebView2 收 `--disk-cache-size`）。内存模式的缓存在内存里，由页面引擎自适应，
//! 不设上限，界面上不该出现可拖的滑块。WKWebView 不提供设置缓存大小的接口。
//!
//! LRU 驱逐（迁自原 main.rs；CEF 无页面级 API，atime 近似）只给 Linux 壳的内存模式用：
//! 那里的「内存模式」是把 CEF 的缓存目录放进 /dev/shm，不是 CEF 的隐私模式，所以要有上限，
//! 免得把内存盘写满。unix（Linux/macOS）实现体；其他平台空操作。

/// 「磁盘缓存大小」滑块上的档位（MB）：64 MB 到 16 GB，相邻两档相差不到两倍
pub const QUOTA_STEPS: [u32; 15] = [64, 128, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192, 12288, 16384];

/// 离 `mb` 最近的档位是第几档；正好在两档当中时取上面那档，超出两头就停在端点
pub fn quota_step(mb: u32) -> usize {
    let last = QUOTA_STEPS.len() - 1;
    if mb <= QUOTA_STEPS[0] {
        return 0;
    }
    if mb >= QUOTA_STEPS[last] {
        return last;
    }
    let up = QUOTA_STEPS.iter().position(|&s| s >= mb).unwrap_or(last);
    let down = up - 1;
    if QUOTA_STEPS[up] - mb <= mb - QUOTA_STEPS[down] {
        up
    } else {
        down
    }
}

/// 滑块右边的文字：「64 MB」「1.5 GB」「16 GB」
pub fn quota_label(mb: u32) -> String {
    if mb < 1024 {
        return format!("{mb} MB");
    }
    let gb = mb as f64 / 1024.0;
    if (gb - gb.round()).abs() < 0.05 {
        format!("{:.0} GB", gb.round())
    } else {
        format!("{gb:.1} GB")
    }
}

/// 交给页面引擎的启动参数：HTTP 磁盘缓存的上限（字节）
pub fn disk_cache_arg(mb: u32) -> String {
    format!("--disk-cache-size={}", u64::from(mb) * 1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_snaps_to_the_nearest_step() {
        assert_eq!(quota_step(1), 0);
        assert_eq!(quota_step(64), 0);
        // 100 离 64 远、离 128 近
        assert_eq!(quota_step(100), 1);
        // 正好在 128 和 256 当中：取上面那档
        assert_eq!(quota_step(192), 2);
        assert_eq!(quota_step(1024), 6);
        // 差一点到下一档：算下一档；刚过一档：还是这一档
        assert_eq!(quota_step(2047), 8);
        assert_eq!(quota_step(1025), 6);
        assert_eq!(quota_step(2048), 8);
        assert_eq!(quota_step(u32::MAX), QUOTA_STEPS.len() - 1);
        // 每一档都映射回自己，而且一档不落
        for (i, &mb) in QUOTA_STEPS.iter().enumerate() {
            assert_eq!(quota_step(mb), i, "{mb} MB");
        }
    }

    #[test]
    fn sizes_are_written_in_mb_or_gb() {
        assert_eq!(quota_label(64), "64 MB");
        assert_eq!(quota_label(768), "768 MB");
        assert_eq!(quota_label(1024), "1 GB");
        assert_eq!(quota_label(1536), "1.5 GB");
        assert_eq!(quota_label(3072), "3 GB");
        assert_eq!(quota_label(16384), "16 GB");
    }

    #[test]
    fn the_engine_argument_is_in_bytes() {
        assert_eq!(disk_cache_arg(64), "--disk-cache-size=67108864");
        assert_eq!(disk_cache_arg(1024), "--disk-cache-size=1073741824");
    }
}

#[cfg(unix)]
mod imp {
// ---- 内存缓存按站点 LRU 驱逐（CEF 无页面级 API，atime 近似）----

pub fn dir_size(p: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    let mut s = 0;
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            s += dir_size(&e.path());
        } else {
            s += md.len();
        }
    }
    s
}

/// 缓存性目录集合（可再生；Cookies/IndexedDB 等站点数据永不驱逐）
fn cache_subdirs(root: &str) -> Vec<std::path::PathBuf> {
    [
        "Default/Cache/Cache_Data",
        "Default/Code Cache",
        "Default/Service Worker/CacheStorage",
        "Default/Service Worker/ScriptCache",
        "GPUCache",
    ]
    .iter()
    .map(|s| std::path::Path::new(root).join(s))
    .filter(|p| p.exists())
    .collect()
}

fn file_atime_secs(p: &std::path::Path) -> i64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).map(|m| m.atime()).unwrap_or(0)
}

pub fn cache_evict(root: &str, quota: u64) {
    let dirs = cache_subdirs(root);
    let used: u64 = dirs.iter().map(|d| dir_size(d)).sum();
    if used <= quota {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let active_guard = 300i64; // 5 分钟内活跃的文件不动
    let mut freed: u64 = 0;
    // 阶段 1：http 缓存 entry 按 atime 升序删最旧 25%（跳过活跃文件）
    let http_cache = std::path::Path::new(root).join("Default/Cache/Cache_Data");
    if http_cache.exists() && used - freed > quota {
        let mut files: Vec<_> = std::fs::read_dir(&http_cache)
            .map(|rd| rd.flatten().collect())
            .unwrap_or_default();
        files.retain(|e| e.path().is_file());
        files.sort_by_key(|e| file_atime_secs(&e.path()));
        let n = files.len() / 4;
        for e in files.into_iter().take(n) {
            let p = e.path();
            if now - file_atime_secs(&p) < active_guard {
                continue;
            }
            if let Ok(md) = e.metadata() {
                if std::fs::remove_file(&p).is_ok() {
                    freed += md.len();
                }
            }
        }
    }
    // 阶段 2：Service Worker CacheStorage 按 origin 目录 atime 驱逐最旧站点
    let sw = std::path::Path::new(root).join("Default/Service Worker/CacheStorage");
    if sw.exists() && used - freed > quota {
        let mut origins: Vec<_> = std::fs::read_dir(&sw)
            .map(|rd| rd.flatten().collect())
            .unwrap_or_default();
        origins.retain(|e| e.path().is_dir());
        origins.sort_by_key(|e| file_atime_secs(&e.path()));
        for e in origins {
            if used - freed <= quota {
                break;
            }
            let p = e.path();
            if now - file_atime_secs(&p) < active_guard {
                continue;
            }
            freed += dir_size(&p);
            let _ = std::fs::remove_dir_all(&p);
        }
    }
    if freed > 0 {
        eprintln!("[cache] LRU 驱逐释放 {} MB（配额 {} MB）", freed / 1048576, quota / 1048576);
    }
}
}

#[cfg(unix)]
pub use imp::{cache_evict, dir_size};

#[cfg(not(unix))]
pub fn cache_evict(_root: &str, _quota: u64) {}
