//! macOS .app 打包入口：构建主+helper 二进制 → 组装 framework/Helpers/图标 → 启动。
//! 用法：
//!   cargo run -p shell-macos --bin bundle-macos             # debug 打包并启动
//!   cargo run -p shell-macos --bin bundle-macos -- --release  # release 打包并启动
//!   cargo run -p shell-macos --bin bundle-macos -- --no-run   # 仅打包不启动

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use cef::build_util::mac::{bundle, BundleInfo};
        let release = std::env::args().any(|a| a == "--release");
        let no_run = std::env::args().any(|a| a == "--no-run");
        let profile = if release { "release" } else { "debug" };

        // 构建主+helper 二进制
        let mut cmd = std::process::Command::new("cargo");
        cmd.args([
            "build", "-p", "shell-macos",
            "--bin", "x1-browser-macos",
            "--bin", "x1-browser-macos-helper",
        ]);
        if release {
            cmd.arg("--release");
        }
        let status = cmd.status()?;
        if !status.success() {
            anyhow::bail!("cargo build 失败");
        }

        let info = BundleInfo::new(
            "X1Browser",
            "com.x1browser.app",
            "X1Browser",
            "zh_CN",
            semver::Version::parse("0.1.0")?,
        );
        let out = std::path::PathBuf::from("target/bundle");
        let target_path = std::path::PathBuf::from(format!("target/{profile}"));
        let resources = std::path::PathBuf::from("platform/macos/resources");
        let path = bundle(
            &out,
            &target_path,
            "x1-browser-macos",
            "x1-browser-macos-helper",
            Some(resources),
            info,
        )
        .map_err(|e| anyhow::anyhow!("bundle 失败: {e}"))?;
        println!("已打包: {}", path.display());

        // cef-rs bundle() 复制二进制后签名失配（code has no resources but
        // signature indicates they must be present），Apple Silicon 强制签名，
        // 对整个 .app 做 ad-hoc 重签（本地开发标准做法；分发时再正式签名）
        let sign = std::process::Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&path)
            .status()?;
        if !sign.success() {
            anyhow::bail!("codesign 重签失败");
        }

        if no_run {
            return Ok(());
        }
        // 启动（前台运行，日志可见）
        let exe = path.join("Contents/MacOS/x1-browser-macos");
        let status = std::process::Command::new(exe).status()?;
        std::process::exit(status.code().unwrap_or(0));
    }
    #[cfg(not(target_os = "macos"))]
    anyhow::bail!("bundle-macos 仅支持 macOS");
}