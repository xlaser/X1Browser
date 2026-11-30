//! 最小 GTK+CEF 复现（Linux 专属调试工具）：排除壳的所有功能，验证基础嵌入。
//! 运行：dist 目录下 ./mini --ozone-platform=x11 --disable-gpu --no-sandbox --no-zygote <url>

#[cfg(target_os = "linux")]
#[path = "../mini_impl.rs"]
mod mini_impl;

#[cfg(target_os = "linux")]
fn main() {
    mini_impl::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}