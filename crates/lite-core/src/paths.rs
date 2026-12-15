//! 各平台数据目录抽象。Linux 用 ~/.config/X1Browser，macOS 用 ~/Library/Application Support/X1Browser，
//! Windows 的设置/收藏/历史放 %APPDATA%\X1Browser，缓存放 %LOCALAPPDATA%\X1Browser，
//! 下载目录取系统「下载」文件夹。
//! 更早版本的数据目录名不同，首次访问时自动改名过来，见 migrate_dir。

use std::path::PathBuf;

#[cfg(target_os = "windows")]
fn home() -> String {
    // Git Bash 会设 HOME；原生 Windows 环境只有 USERPROFILE
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("USERPROFILE").ok())
        .unwrap_or_else(|| ".".into())
}

#[cfg(not(target_os = "windows"))]
fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| ".".into())
}

/// Windows 的 %APPDATA% / %LOCALAPPDATA%；没有就退回主目录
/// 全平台编译；仅 cfg!(windows) 分支调用
fn app_data(var: &str) -> String {
    std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| home())
}

/// 目录改名后的自动迁移：新目录还不存在、旧目录还在时，把旧目录整个改名过去
/// （同一个卷上改名，里面的设置/收藏/历史原样带过来）。olds 从新到旧，只迁第一个找到的；
/// 改名失败（旧目录被占用等）就不管，之后按新目录新建一份
fn migrate_dir(new: &str, olds: &[&str]) {
    if std::path::Path::new(new).exists() {
        return;
    }
    for old in olds {
        if std::path::Path::new(old).exists() {
            let _ = std::fs::rename(old, new);
            return;
        }
    }
}

/// 配置目录（settings.ini / bookmarks.dat 所在），保证存在
pub fn config_dir() -> PathBuf {
    let dir = if cfg!(target_os = "windows") {
        let base = app_data("APPDATA");
        let d = format!("{base}\\X1Browser");
        // 旧版目录
        migrate_dir(&d, &[&format!("{base}\\LiteBrowser")]);
        d
    } else if cfg!(target_os = "macos") {
        let base = format!("{}/Library/Application Support", home());
        let d = format!("{base}/X1Browser");
        migrate_dir(&d, &[&format!("{base}/LiteBrowser")]);
        d
    } else {
        let base = format!("{}/.config", home());
        let d = format!("{base}/X1Browser");
        // 旧版目录，从新到旧
        migrate_dir(&d, &[&format!("{base}/LiteBrowser"), &format!("{base}/lite-browser")]);
        d
    };
    let p = PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&p);
    p
}

/// 磁盘缓存目录（disk 模式）。Windows 上是 WebView2 的用户数据目录
pub fn cache_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        let base = app_data("LOCALAPPDATA");
        let d = format!("{base}\\X1Browser");
        // WebView2 的用户数据（磁盘模式下的登录态）跟着目录名走，旧版目录一并迁过来
        migrate_dir(&d, &[&format!("{base}\\LiteBrowser")]);
        PathBuf::from(format!("{}\\webview2", d))
    } else if cfg!(target_os = "macos") {
        PathBuf::from(format!("{}/Library/Caches/X1Browser-cef", home()))
    } else {
        PathBuf::from(format!("{}/.cache/X1Browser-cef", home()))
    }
}

/// 默认下载目录
pub fn downloads_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        // 系统「下载」文件夹（用户可以把它挪到别的盘）
        if let Some(d) = windows::downloads_dir() {
            return d;
        }
    }
    let d = PathBuf::from(format!("{}/Downloads", home()));
    if d.is_dir() { d } else { PathBuf::from(home()) }
}

/// Windows 的「下载」已知文件夹（SHGetKnownFolderPath）；取不到返回 None
#[cfg(target_os = "windows")]
mod windows {
    #![allow(non_snake_case)]

    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr::null_mut;
    use std::slice;

    #[repr(C)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    /// FOLDERID_Downloads = {374DE290-123F-4565-9164-39C4925E467B}
    const FOLDERID_DOWNLOADS: GUID = GUID {
        data1: 0x374d_e290,
        data2: 0x123f,
        data3: 0x4565,
        data4: [0x91, 0x64, 0x39, 0xc4, 0x92, 0x5e, 0x46, 0x7b],
    };

    #[link(name = "shell32")]
    extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const GUID,
            dwFlags: u32,
            hToken: *mut c_void,
            ppszPath: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(pv: *const c_void);
    }

    pub(super) fn downloads_dir() -> Option<PathBuf> {
        let mut raw: *mut u16 = null_mut();
        // HRESULT 负值即失败
        let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_DOWNLOADS, 0, null_mut(), &mut raw) };
        if hr < 0 || raw.is_null() {
            return None;
        }
        let path = unsafe {
            let mut len = 0usize;
            while *raw.add(len) != 0 {
                len += 1;
            }
            let s = OsString::from_wide(slice::from_raw_parts(raw, len));
            CoTaskMemFree(raw.cast());
            s
        };
        (!path.is_empty()).then(|| PathBuf::from(path))
    }
}

/// 测试辅助：决定数据目录的环境变量是进程级全局状态，读/改它的测试必须串行，且改完要恢复
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Mutex, MutexGuard};

    static HOME_LOCK: Mutex<()> = Mutex::new(());

    /// 决定数据目录的环境变量（Windows 没有可靠的 HOME，直接改 APPDATA / LOCALAPPDATA）
    #[cfg(target_os = "windows")]
    const DIR_ENVS: [&str; 2] = ["APPDATA", "LOCALAPPDATA"];
    #[cfg(not(target_os = "windows"))]
    const DIR_ENVS: [&str; 1] = ["HOME"];

    /// 只读数据目录的测试：持锁防止期间被别的测试改掉
    pub(crate) fn lock_home() -> MutexGuard<'static, ()> {
        HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 改数据目录的测试：持锁 + 把目录指到临时目录；Drop 时恢复原值并删除临时目录
    pub(crate) struct TempHome {
        _lock: MutexGuard<'static, ()>,
        orig: Vec<(&'static str, Option<String>)>,
        path: std::path::PathBuf,
    }

    impl TempHome {
        pub(crate) fn new(tag: &str) -> Self {
            let lock = lock_home();
            let orig = DIR_ENVS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
            let path = std::env::temp_dir().join(format!("lite-core-{tag}-{}", std::process::id()));
            // 上次运行可能留下没删干净的目录，不能让旧数据混进这次
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            for k in DIR_ENVS {
                std::env::set_var(k, &path);
            }
            Self { _lock: lock, orig, path }
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            for (k, v) in &self.orig {
                match v {
                    Some(h) => std::env::set_var(k, h),
                    None => std::env::remove_var(k),
                };
            }
            // SQLite 的 WAL/SHM 在 Windows 上句柄关闭前删不掉，失败就留给系统清理临时目录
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

    /// 旧版数据目录要整体搬到新目录：里面的文件原样在、旧目录不在了
    #[test]
    fn old_data_dir_is_migrated() {
        let _home = crate::paths::test_support::TempHome::new("paths-migrate");
        // 设置目录所在：Windows 在 %APPDATA% 下，macOS 在 Application Support 下，Linux 在 .config 下
        // （Linux 用更早的目录名 lite-browser，验证两级旧名都能一步迁过来）
        let (old, new) = if cfg!(target_os = "windows") {
            let base = std::env::var("APPDATA").unwrap();
            (format!("{base}\\LiteBrowser"), format!("{base}\\X1Browser"))
        } else if cfg!(target_os = "macos") {
            let base = format!("{}/Library/Application Support", std::env::var("HOME").unwrap());
            (format!("{base}/LiteBrowser"), format!("{base}/X1Browser"))
        } else {
            let base = format!("{}/.config", std::env::var("HOME").unwrap());
            (format!("{base}/lite-browser"), format!("{base}/X1Browser"))
        };
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(std::path::Path::new(&old).join("bookmarks.dat"), b"x").unwrap();

        let dir = config_dir();
        assert_eq!(dir, PathBuf::from(&new));
        assert!(!std::path::Path::new(&old).exists(), "旧目录应整体改名过去");
        assert!(dir.join("bookmarks.dat").exists(), "旧目录里的文件要跟着过来");

        // 新目录已经在就用新的；这时的旧目录（比如上次迁移失败留下的）原样留着，不合并也不删
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(std::path::Path::new(&old).join("settings.ini"), b"old").unwrap();
        assert_eq!(config_dir(), PathBuf::from(&new));
        assert!(std::path::Path::new(&old).join("settings.ini").exists());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_dirs_follow_appdata() {
        let _home = crate::paths::test_support::TempHome::new("paths-win");
        // 设置跟着 APPDATA 走，缓存跟着 LOCALAPPDATA 走（测试里两者都指到同一个临时目录）
        let base = std::env::var("APPDATA").unwrap();
        assert_eq!(config_dir(), PathBuf::from(format!("{base}\\X1Browser")));
        assert_eq!(cache_dir(), PathBuf::from(format!("{base}\\X1Browser\\webview2")));
        assert!(config_dir().is_dir());
    }
}
