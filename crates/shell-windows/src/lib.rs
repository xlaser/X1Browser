//! X1Browser 的 Windows 壳，编成库：可执行程序（src/main.rs）和自检程序（examples/）共用。
//! 界面是 Win32 原生窗口 + 系统自带的 WebView2，不打包任何浏览器内核；
//! 页面数据默认只在内存里（隐私模式，重启清空），磁盘模式保留登录态。
//! 其余平台只保留一个空壳，整个工作区在任何平台上都能编译。

#[cfg(target_os = "windows")]
pub mod address;
#[cfg(target_os = "windows")]
pub mod adblock;
#[cfg(target_os = "windows")]
pub mod bookmark_bar;
#[cfg(target_os = "windows")]
pub mod bookmarks_panel;
#[cfg(target_os = "windows")]
pub mod cookies;
#[cfg(target_os = "windows")]
pub mod dialog;
#[cfg(target_os = "windows")]
pub mod download_panel;
#[cfg(target_os = "windows")]
pub mod downloads;
#[cfg(target_os = "windows")]
pub mod drawer;
#[cfg(target_os = "windows")]
pub mod favicon;
#[cfg(target_os = "windows")]
pub mod fields;
#[cfg(target_os = "windows")]
pub mod gfx;
#[cfg(target_os = "windows")]
pub mod history_panel;
#[cfg(target_os = "windows")]
pub mod http;
#[cfg(target_os = "windows")]
pub mod localstore;
#[cfg(target_os = "windows")]
pub mod overlay;
#[cfg(target_os = "windows")]
pub mod resize_mask;
#[cfg(target_os = "windows")]
pub mod scroll;
#[cfg(target_os = "windows")]
pub mod settings_panel;
#[cfg(target_os = "windows")]
pub mod shell;
#[cfg(target_os = "windows")]
pub mod site_list;
#[cfg(target_os = "windows")]
pub mod stats;
#[cfg(target_os = "windows")]
pub mod tabbar;
#[cfg(target_os = "windows")]
pub mod tear_preview;
#[cfg(target_os = "windows")]
pub mod toolbar;
#[cfg(target_os = "windows")]
pub mod tooltip;
#[cfg(target_os = "windows")]
pub mod webview;
#[cfg(target_os = "windows")]
pub mod win;
#[cfg(target_os = "windows")]
pub mod window;

/// 进程级的一次性准备：绘制层、DPI 感知、COM。建任何窗口之前调用一次
#[cfg(target_os = "windows")]
pub fn init() -> Result<(), String> {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    gfx::startup();
    win::enable_dpi_awareness();
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .map_err(|e| format!("COM 初始化失败：{e}"))
}

/// 消息循环，直到窗口关掉。
/// 不调 CoUninitialize：线程局部量里残留的 COM 对象会在它之后才释放
#[cfg(target_os = "windows")]
pub fn run_message_loop() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, TranslateMessage, MSG,
    };

    unsafe {
        let mut msg = MSG::default();
        // -1 是出错，0 是 WM_QUIT
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
