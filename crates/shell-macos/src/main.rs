//! x1-browser macOS 壳：AppKit + 系统 WebKit（WKWebView）。
//! 零打包引擎——WKWebView 是系统框架，.app 只有几 MB。
//! 页面数据默认走 nonPersistentDataStore（纯内存，零落盘）。

#[cfg(target_os = "macos")]
mod adblock;
#[cfg(target_os = "macos")]
mod automation_bridge;
#[cfg(target_os = "macos")]
mod bookmark_bar;
#[cfg(target_os = "macos")]
mod bookmarks_panel;
#[cfg(target_os = "macos")]
mod cookies;
#[cfg(target_os = "macos")]
mod delegates;
#[cfg(target_os = "macos")]
mod download_panel;
#[cfg(target_os = "macos")]
mod drawer;
#[cfg(target_os = "macos")]
mod downloads;
#[cfg(target_os = "macos")]
mod favicon;
#[cfg(target_os = "macos")]
mod history_panel;
#[cfg(target_os = "macos")]
mod hover;
#[cfg(target_os = "macos")]
mod localstore;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod scripts_panel;
#[cfg(target_os = "macos")]
mod settings;
#[cfg(target_os = "macos")]
mod site_list_editor;
#[cfg(target_os = "macos")]
mod shell;
#[cfg(target_os = "macos")]
mod stats;
#[cfg(target_os = "macos")]
mod tabbar;

#[cfg(target_os = "macos")]
fn main() {
    mac::setup_application();
    let _delegate = mac::setup_app_delegate();
    objc2_app_kit::NSApp(objc2::MainThreadMarker::new().unwrap()).run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}