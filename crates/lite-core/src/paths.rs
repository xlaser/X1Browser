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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_dir_ends_with_x1browser() {
        let p = config_dir();
        assert!(p.ends_with("X1Browser"));
    }

    #[test]
    fn downloads_dir_exists() {
        assert!(downloads_dir().exists());
    }
}