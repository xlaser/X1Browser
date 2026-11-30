//! x1-browser —— Linux 壳（GTK3 + CEF OSR）
//!
//! 架构：GTK3 原生壳（标签栏/地址栏/工具栏） + CEF 156 (Chromium 156) 渲染。
//! 单线程模型：GTK 主循环驱动，每 10ms 泵一次 CEF 消息循环，
//! 所有 CEF 回调与 GTK 同线程，回调内可直接操作 UI。
//!
//! 跨平台重构后本 crate 仅在 Linux 编译实质代码；其他平台为空壳 stub。

#[cfg(target_os = "linux")]
mod bookmarks_bar;
#[cfg(target_os = "linux")]
mod bridge;
#[cfg(target_os = "linux")]
mod shell;
#[cfg(target_os = "linux")]
mod linux_main;

#[cfg(target_os = "linux")]
use std::cell::RefCell;

#[cfg(target_os = "linux")]
thread_local! {
    /// 主壳的强引用：CEF 回调（无捕获上下文）经由它触达 UI。
    /// 必须是强引用——若用 Weak，on_context_initialized 结束后 Rc 落到 0，
    /// 所有 shell 功能（标签标题/快捷键/导航）会静默失效。
    pub static SHELL: RefCell<Option<std::rc::Rc<shell::Shell>>> = const { RefCell::new(None) };
}

#[cfg(target_os = "linux")]
fn main() {
    linux_main::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}