//! macOS .app 打包入口：构建主+helper 二进制，组装 framework/Helpers，启动。
//! 用法：cargo run -p shell-macos --bin bundle-macos
//! release 打包（Task 7）：先 cargo build --release 两二进制，再调 bundle()。

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use cef::build_util::mac::{build_bundle, BundleInfo};
        let out = std::path::PathBuf::from("target/bundle");
        let info = BundleInfo::new(
            "X1Browser",
            "com.x1browser.app",
            "X1Browser",
            "zh_CN",
            semver::Version::parse("0.1.0")?,
        );
        let path = build_bundle(&out, "x1-browser-macos", info)?;
        println!("已打包: {}", path.display());
        // 直接启动（前台运行，日志可见）
        let exe = path.join("Contents/MacOS/x1-browser-macos");
        let status = std::process::Command::new(exe).status()?;
        std::process::exit(status.code().unwrap_or(0));
    }
    #[cfg(not(target_os = "macos"))]
    anyhow::bail!("bundle-macos 仅支持 macOS");
}