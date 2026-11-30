# X1Browser 跨平台重构设计（macOS Apple Silicon 先行）

日期：2026-11-30
状态：已确认（用户批准推进实施）

## 背景与目标

原项目为银河麒麟 V10 SP1（aarch64，麒麟 990）专用浏览器：Rust + GTK3 壳 + CEF 156 OSR 离屏渲染，约 4500 行，深度绑定 Linux（GTK 主循环、/dev/shm 隐私缓存、fcitx IME 桥接、statfs/pkexec/curl 等）。

目标：重构为支持 Windows / macOS / Ubuntu 的跨平台目录结构，并**在本机（macOS 26.7 arm64）先实现 macOS Apple Silicon 版本**。

硬需求（用户明确提出）：高性能、低内存占用、Web3D（WebGL/WebGPU）、未来 HTML5 视频（H.264）支持。

## 关键决策

1. **各平台原生壳 + 共享核心**（Cargo workspace）。不用 Tauri：其系统 WebView 做壳会额外引入 WKWebView 进程树（约 100–200MB）与 Node 构建链，对四项硬需求无增益；共享核心 UI 无关，未来若某平台想换 Tauri 壳可不动核心。
2. **macOS 内容渲染 = CEF 原生窗口模式**（`windowless_rendering_enabled = 0`），每标签一个 CEF browser 嵌入为 NSView 子视图；GPU 加速开启（ANGLE/Metal），WebGL/WebGPU 可用，输入法/视频/滚动走 Chromium 原生路径。OSR+cairo+IME 桥接层在 macOS 完全不需要。
   - OSR→WebView canvas 方案被否决：1080p@60fps ≈ 500MB/s 帧传输经 IPC，CPU/带宽重，Web3D 与视频体验差。
   - H.264 仍受 CEF 官方二进制编解码器许可限制（与壳架构无关）；macOS 上自编译含专有编解码器的 CEF 可行（arm64 原生工具链），路径预留、本期不做。
3. **Linux 保留现有 GTK+OSR 壳**，机械迁移、行为零改动。原因：子窗口嵌入在麒麟 XWayland 上死锁正是当年改 OSR 的根因；成熟行为（弹性 tab 宽度、IME 桥接、右键菜单时序等）不在本次重构中冒险重写。Linux 构建无法在本机验证，迁移保持最小 diff，验证留待麒麟机器。
4. **Windows 壳本期仅预留目录与 crate 占位**，不实现。
5. **macOS 首版范围 = 核心浏览体验**：多标签 + 地址栏 + 前进/后退/刷新 + 收藏夹 + 下载 + 设置 + 原生 Cmd 快捷键 + 隐私缓存（临时目录、退出清理）+ GPU/WebGL 验证。弹性 tab 宽度区间、拖拽重排、配额 LRU 驱逐、右键菜单打磨等为后续迭代。

## 目录结构

```
X1Browser/
├── Cargo.toml                     # 虚拟 workspace：members 显式列举 lite-core / shell-linux / shell-macos
├── crates/
│   ├── lite-core/                 # 平台无关核心（全平台可编译，含单元测试）
│   │   └── src/
│   │       ├── bookmarks.rs       # 收藏模型 + XOR/base64 存储（迁自 src/bookmarks.rs，格式不变）
│   │       ├── prefs.rs           # 设置模型 + 存储（提取自 shell.rs 的 Prefs）
│   │       ├── url.rs             # URL 规范化 / 搜索引擎 / 起始页 HTML
│   │       ├── paths.rs           # 各平台 config/cache/download 目录抽象
│   │       └── cache.rs           # 缓存驱逐逻辑（迁自 main.rs，statfs 按平台分支）
│   ├── shell-linux/               # 现有 GTK+OSR 壳（src/* 机械迁移）
│   ├── shell-macos/               # AppKit（objc2）+ CEF 窗口模式
│   └── shell-windows/             # 占位（仅 README，暂不注册为 member）
├── vendor/cef-rs/                 # 不动（自身独立 workspace，path 依赖引用）
├── platform/
│   ├── macos/                     # Info.plist / icon / make-app.sh（调 bundle-cef-app）
│   ├── linux/                     # run.sh / make-dist.sh / .desktop / install-desktop.sh（仅改路径引用）
│   └── windows/                   # 预留
├── cef/                           # CEF 二进制缓存（gitignore；CEF_PATH 指向此，按版本/平台子目录）
├── assets/                        # 图标（x1-browser.svg 等）
├── docs/                          # 设计文档 + 截图（根目录散落 PNG 移入 docs/screenshots/）
└── README.md                      # 重写为跨平台文档
```

要点：
- 各壳 crate 依赖按 target 声明（GTK 仅 `cfg(target_os = "linux")`，objc2 仅 macOS），代码同样 cfg 门控，非宿主平台编译为空壳 + stub main——任意平台裸 `cargo build` 互不干扰。
- `cef-downloads/cef-dist`（Linux aarch64）移入 `cef/<version>/linuxarm64/`；`make-dist.sh` 的 `CEF_PATH` 相应更新。macOS 构建由 cef-rs 自动下载 `macosarm64`（版本 156.0.15，与 vendored cef-rs 156.3.0+156.0.15 对应），或 `CEF_PATH` 复用预下载包。
- `sysroot/`（麒麟 GTK 开发头）移入 `platform/linux/sysroot`，`make-dist.sh` 的 `SYSROOT` 引用同步更新；仅 Linux 构建使用。
- 根目录约 30 张调试截图移入 `docs/screenshots/`；`dist/`（Linux 运行时产物）gitignore 保留。

## macOS 壳架构（crates/shell-macos）

**进程与主循环**（沿用 cef-rs 官方 cefsimple 示例的成熟模式）：
- `library_loader::LibraryLoader` 相对可执行文件加载 CEF framework；
- 自定义 NSApplication 子类（实现 `CrAppProtocol`/`CefAppProtocol`/`CrAppControlProtocol`，参考 `examples/cefsimple/src/mac/mod.rs`）+ AppDelegate；
- `execute_process` 多进程分流（renderer/gpu/utility 子进程直接退出）；
- `run_message_loop()` 驱动 NSApp 主循环（比 Linux 的外部泵简单）；定时任务用 NSTimer/dispatch main queue。

**UI（纯代码构建，无 nib）**：
- NSWindow（titled/closable/miniaturizable/resizable），contentView 纵向布局：
  1. 标签栏：自绘 NSView——标签（标题 + 关闭 ×）+ 尾随 "+" 伪标签；左键切换、中键关闭、点 "+" 新建；首版宽度策略 = 固定最大宽度、装不下均分收缩（弹性区间/拖拽重排后续）；
  2. 收藏栏：横向按钮列表，左键打开、右键菜单重命名/删除；
  3. 每标签工具栏：← → ⟳ NSButton + NSTextField 地址栏（回车导航，非 URL 走搜索引擎）+ ☆ 收藏 + ⚙ 设置 + 下载进度提示；
  4. 内容区：各标签的 CEF 子视图。
- 标签切换 = 各 CEF 视图 `setHidden` 切换，不重载（与 Linux 版帧缓存语义一致）。
- 设置对话框 = 独立 NSWindow 表单；右键菜单 = CEF `run_context_menu` 回调 → 原生 NSMenu 弹出。

**CEF 回调桥（bridge.rs）**：`on_title_change`/`on_address_change`/`on_loading_state_change` → 标签与工具栏；`on_before_popup` → 新标签；`on_before_download` → NSSavePanel + 进度；`on_cursor_change` → NSCursor。页面内键盘/鼠标/IME 全由 CEF 原生处理，桥只管壳层事件。

**快捷键**：NSMenu key equivalents——Cmd+T/W/L/R/D/Q、Cmd+±/0 缩放、Ctrl+Tab 切换、F5/F11。

**数据与隐私**：
- 设置/收藏：`~/Library/Application Support/X1Browser/{settings.ini,bookmarks.dat}`，XOR+base64 格式与 Linux 完全一致（逻辑复用 lite-core）；
- 隐私模式（默认）：macOS 无 /dev/shm → 每次启动唯一临时目录 `$TMPDIR/X1Browser-cef-<pid>`，退出时删除；disk 模式 → `~/Library/Caches/X1Browser-cef`；配额 LRU 驱逐后续（核心逻辑已迁 lite-core/cache.rs 预留）；
- 起始页：内置本地 HTML（移植 Linux `about:start` 语义，零网络请求）。

**打包**：`platform/macos/make-app.sh` 调 cef-rs 官方 `bundle-cef-app`（cef crate 的 build-util feature）生成标准 .app（framework + Helper 子进程 app + Info.plist + 图标）；开发期 `cargo run -p shell-macos` 直跑（cef-rs build 脚本自动拷贝运行时文件到二进制旁）。

## 核心提取边界（第 3 节）

**进 lite-core**：
- `bookmarks.rs`：模型 + 加密 + 文件格式原样迁移，唯一平台耦合 `dat_path()` 改由 `paths.rs` 注入；
- `Prefs`（shell.rs 前 ~120 行）：模型 + 加载/保存迁 `prefs.rs`，路径经 `paths.rs`；字段与默认值不变；
- URL 工具：地址栏输入判定（URL vs 搜索词）、搜索引擎拼接、起始页 HTML → `url.rs`；
- `paths.rs`：`config_dir()`（Linux `~/.config/X1Browser` / macOS `~/Library/Application Support/X1Browser`）、`cache_dir()`、`downloads_dir()`；
- `cache.rs`：`cache_evict`/`dir_size` 等迁自 main.rs，`statfs` 按平台分支（macOS 结构体布局不同），`file_atime` 用各平台 MetadataExt。

**不进核心（留在各壳）**：
- 标签管理：Linux 版与 GTK notebook 深度交织，强提共享模型会迫使重写成熟代码——macOS 壳自持简单 `Vec<Tab>`，Linux 保持 notebook；
- CEF 回调桥：OSR（Linux）与窗口模式（macOS）回调面差异大，各壳各写；
- IME 桥接、/dev/shm 决策、pkexec 提权：Linux 专属，原样留 shell-linux。

## 迁移顺序与验证

**阶段 0**：提交当前未提交的 Linux popup 下载探测改动（约 800 行）到 master，避免混入重构 diff。

**阶段 1**：workspace 骨架 + Linux 壳机械迁移（文件移动 + use/路径调整，依赖声明不变）+ 目录整理（platform/、cef/、assets/、docs/screenshots/）。验证：`cargo check -p shell-linux` 在本机预期因 GTK 缺失失败——以 `cargo check -p lite-core` 与 workspace 解析成功为准，Linux 编译验证留待麒麟机器；迁移 diff 人工复核保持机械性。

**阶段 2**：lite-core 提取 + shell-linux 改用核心导入。验证：`cargo test -p lite-core`（bookmarks/prefs 加密往返、URL 判定、paths 平台分支）。

**阶段 3**：macOS 壳 MVP——单窗口 + 单 CEF 子视图 + 地址栏 + 导航 + GPU 开启。验证：`cargo run -p shell-macos` 加载 baidu/bing；get.webgl.org 确认 WebGL；WebGPU 示例确认 WebGPU；Activity Monitor 记录进程数/内存基线。

**阶段 4**：多标签（切换不重载）+ 收藏栏 + 下载（NSSavePanel）+ 设置对话框 + Cmd 快捷键 + 隐私缓存（临时目录退出清理）+ 中文输入法验证。验证：逐项手动冒烟 + 核心单元测试。

**阶段 5**：.app 打包（bundle-cef-app）+ 图标 + README 重写 + 最终冒烟（打包产物独立运行）。

## 风险与对策

- **CEF macOS 开发模式运行**：cefsimple 示例已验证该路径（LibraryLoader + 运行时文件自动拷贝）；若子进程 helper 在裸二进制模式有问题，回退到先打包 .app 再运行调试。
- **Linux 迁移无法本机验证**：保持机械迁移最小 diff；依赖与代码逐文件对照；麒麟机器验证作为交付说明的一部分。
- **GPU/WebGPU 在 CEF 156 macOS 的实际表现**：阶段 3 首要验证项；若 WebGPU 需开关（如 --enable-unsafe-webgpu），以实测为准调整启动参数。
- **objc2 API 熟练度**：以 cefsimple mac/mod.rs 为模板，UI 用最朴素的 NSView/NSButton/NSTextField，避免花哨 API。