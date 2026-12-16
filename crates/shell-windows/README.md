# shell-windows

X1Browser 的 Windows 壳（64 位 Windows 10 / 11）：Win32 原生窗口 + 系统自带的 WebView2，不打包任何页面引擎、不用界面框架。
界面自绘（GDI/GDI+，ClearType），只有输入框是系统的 EDIT 控件；标签栏兼作标题栏。

- `src/lib.rs` 把整个壳编成库：可执行程序（`src/main.rs`，`x1-browser-windows.exe`）和自检程序（`examples/`）共用同一份代码。
  其余平台只留空壳，整个工作区在任何平台上都能编译。
- `examples/*_selftest.rs` 是各面板的自检：隐藏窗口 + 本机回环上的小网站 + 临时数据目录，不上屏、不联网、不碰真实配置；
  退出码 0 = 全部通过。名字和跑法见根目录 README 的「测试 → Windows」。

- `build.rs` 把 `assets/x1-browser.ico` 作为资源 ID 1 嵌入 exe，并写入产品名和版本信息；主窗口类从同一资源加载大 / 小图标。
  图标母版是透明背景的 `assets/x1-browser.png`。改过母版后运行 `python platform/windows/generate-icon.py` 重新生成 ICO
  （仅这一步需要 Pillow）；正常 Cargo 构建不运行 Python。启动 / 打包脚本同时监视 `assets`，只改图标也会重新构建。

构建、运行、打包、功能与已知限制都写在根目录的 [README.md](../../README.md)。
