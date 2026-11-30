//! 内存缓存按站点 LRU 驱逐（迁自原 main.rs；CEF 无页面级 API，atime 近似）。
//! Linux 实现体；其他平台空操作（macOS 隐私模式 = 临时目录退出清理，见壳）。

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
pub use imp::{cache_evict, dir_size};

#[cfg(not(target_os = "linux"))]
pub fn cache_evict(_root: &str, _quota: u64) {}
