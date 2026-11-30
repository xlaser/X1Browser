# shell-windows（预留）

Windows 壳占位。架构与 shell-macos 对称：Win32/原生 UI + CEF 窗口模式子 HWND。
本期不实现；实现时注册为 workspace 成员，依赖按 cfg(target_os = "windows") 门控。