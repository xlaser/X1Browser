//! 给 Windows 可执行文件嵌入应用图标与版本资源。
//! 图标已经生成好、随仓库分发；正常构建不依赖 Python / Pillow。

fn main() {
    const ICON: &str = "../../assets/x1-browser.ico";
    println!("cargo:rerun-if-changed={ICON}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    // ID 1 同时是资源管理器显示的 exe 图标，窗口类也按这个 ID 加载（见 window.rs）
    resource.set_icon(ICON);
    resource.set("ProductName", "X1Browser");
    resource.set("FileDescription", "X1Browser");
    resource.set("OriginalFilename", "x1-browser-windows.exe");
    resource.compile().expect("编译 X1Browser 的 Windows 图标与版本资源失败");
}
