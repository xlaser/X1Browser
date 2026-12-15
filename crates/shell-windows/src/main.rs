//! X1Browser 的 Windows 壳：可执行程序的入口。
//! 界面代码在库里（src/lib.rs），自检程序（examples/）和它共用同一份。
//!
//! release 版不带控制台窗口（双击启动不会多弹一个黑窗口），启动失败用消息框报错；
//! debug 版带控制台，日志直接打在上面。自检程序各自带控制台，不受这里影响。

// 只作用于这个可执行程序
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
fn main() {
    if let Err(e) = launch() {
        report(&format!("X1Browser 启动失败：{e}"));
    }
}

/// release 版没有控制台可以写，弹个消息框让用户看得到
#[cfg(all(target_os = "windows", debug_assertions))]
fn report(message: &str) {
    eprintln!("{message}");
}

#[cfg(all(target_os = "windows", not(debug_assertions)))]
fn report(message: &str) {
    shell_windows::dialog::alert(windows::Win32::Foundation::HWND::default(), "X1Browser", message);
}

#[cfg(target_os = "windows")]
fn launch() -> Result<(), String> {
    if shell_windows::window::activate_existing() {
        return Ok(());
    }
    shell_windows::init()?;
    // 命令行第一个参数是要打开的地址（没有就开内置起始页）
    let initial = std::env::args().nth(1);
    if !shell_windows::window::create(initial, true) {
        return Err("主窗口没能建起来".into());
    }
    shell_windows::run_message_loop();
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn main() {}
