//! 各平台数据目录抽象。Linux 保持 ~/.config/X1Browser（含旧目录迁移）；
//! macOS 用 ~/Library/Application Support/X1Browser。

use std::path::PathBuf;

fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| ".".into())
}

/// 配置目录（settings.ini / bookmarks.dat 所在），保证存在
pub fn config_dir() -> PathBuf {
    let dir = if cfg!(target_os = "macos") {
        format!("{}/Library/Application Support/X1Browser", home())
    } else {
        let d = format!("{}/.config/X1Browser", home());
        // 旧版目录自动迁移（仅 Linux 历史路径）
        let old = format!("{}/.config/x1-browser", home());
        if !std::path::Path::new(&d).exists() && std::path::Path::new(&old).exists() {
            let _ = std::fs::rename(&old, &d);
        }
        d
    };
    let p = PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&p);
    p
}

/// CEF 磁盘缓存目录（disk 模式）
pub fn cache_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from(format!("{}/Library/Caches/X1Browser-cef", home()))
    } else {
        PathBuf::from(format!("{}/.cache/X1Browser-cef", home()))
    }
}

/// 默认下载目录
pub fn downloads_dir() -> PathBuf {
    let d = PathBuf::from(format!("{}/Downloads", home()));
    if d.is_dir() { d } else { PathBuf::from(home()) }
}

/// 测试辅助：HOME 是进程级全局状态，读/改它的测试必须串行，且改完要恢复
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Mutex, MutexGuard};

    static HOME_LOCK: Mutex<()> = Mutex::new(());

    /// 只读 HOME 的测试：持锁防止期间被别的测试改掉
    pub(crate) fn lock_home() -> MutexGuard<'static, ()> {
        HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 改 HOME 的测试：持锁 + 把 HOME 指到临时目录；Drop 时恢复原 HOME 并删除临时目录
    pub(crate) struct TempHome {
        _lock: MutexGuard<'static, ()>,
        orig: Option<String>,
        path: std::path::PathBuf,
    }

    impl TempHome {
        pub(crate) fn new(tag: &str) -> Self {
            let lock = lock_home();
            let orig = std::env::var("HOME").ok();
            let path = std::env::temp_dir().join(format!("lite-core-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            std::env::set_var("HOME", &path);
            Self { _lock: lock, orig, path }
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            match &self.orig {
                Some(h) => std::env::set_var("HOME", h),
                None => std::env::remove_var("HOME"),
            };
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::lock_home;
    use super::*;

    #[test]
    fn config_dir_ends_with_x1browser() {
        let _guard = lock_home();
        let p = config_dir();
        assert!(p.ends_with("X1Browser"));
    }

    #[test]
    fn downloads_dir_exists() {
        let _guard = lock_home();
        assert!(downloads_dir().exists());
    }
}