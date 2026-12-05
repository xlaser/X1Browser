# X1Browser

极简 Chromium 内核浏览器 —— 跨平台（macOS / Linux / Windows 预留）。

- **内核**：CEF 156（Chromium 156，2026 年版）Rust 绑定（[cef-rs](https://github.com/tauri-apps/cef-rs)，Tauri 官方维护，vendored 于 `vendor/cef-rs`）
- **架构**：Cargo workspace —— 平台无关核心 `lite-core`（收藏/设置/URL/路径/缓存）+ 各平台原生壳
  - **macOS**（`crates/shell-macos`）：AppKit（objc2）+ CEF **原生窗口模式**，GPU 加速（ANGLE/Metal），WebGL/WebGPU 可用，输入法/视频走 Chromium 原生路径
  - **Linux**（`crates/shell-linux`）：GTK3 + CEF **OSR 离屏渲染**（银河麒麟 V10 SP1 aarch64 验证；XWayland 子窗口嵌入死锁的规避方案）
  - **Windows**（`crates/shell-windows`）：预留，架构与 macOS 对称（原生 UI + CEF 子 HWND）

## 平台支持

| 平台 | 架构 | 状态 | 渲染 |
|---|---|---|---|
| macOS | Apple Silicon (arm64) | ✅ | CEF 窗口模式 + GPU |
| 银河麒麟 V10 SP1 / Ubuntu | aarch64 / x86_64 | ✅（麒麟实测） | GTK3 + OSR |
| Windows | x64 | 预留 | — |

## 构建与运行

### macOS（Apple Silicon，macOS 12+）

依赖：Rust、Xcode 命令行工具（`xcode-select --install`）。不需要 CEF / Chromium / cmake：
页面由系统自带的 WebKit 渲染，`.app` 只有约 700 KB。

最省事的方式是根目录的 `./start.sh`：一个菜单，运行 / 构建 / 测试 / 签名打包发布 / 清理都在里面，选数字即可。

```sh
./start.sh            # 进入菜单
./start.sh build      # 不进菜单，直接执行一项后退出；-h 看全部动作
```

下面的脚本是菜单背后调用的，需要传网址、`--console` 这类选项时可以直接用：

```sh
./platform/macos/run-macos.sh                        # 启动；源码有改动或还没打包时先自动打包
./platform/macos/run-macos.sh https://www.baidu.com  # 启动并打开指定网址
./platform/macos/run-macos.sh --help                 # --debug / --new / --console / --build-only …

# 只打包不启动
./platform/macos/make-app.sh                         # release（分发用）
./platform/macos/make-app.sh debug                   # debug
```

打包产物：`target/bundle/X1Browser.app`。
设置与收藏：`~/Library/Application Support/X1Browser/`（`settings.ini`、`bookmarks.dat`）。

### 发布（Developer ID 签名 + 公证）

`./start.sh release`（即 `platform/macos/release.sh`）依次做：构建打包 → 用钥匙串里的 Developer ID Application 证书签名（开启 hardened runtime）→ 提交 Apple 公证 → 装订 → 本地校验 → 冒烟启动 → 打成 `target/release-macos/X1Browser-<版本>-macos-arm64.zip`。版本号取自 `crates/shell-macos/Cargo.toml`。日常运行的 `target/bundle/X1Browser.app` 不会被改动。

首次使用要配一次公证凭据，脚本会引导并存进登录钥匙串（配置名 `x1browser-notary`），二选一：

- Apple ID + 应用专用密码（在 Apple 账户页的“登录与安全”里创建）
- App Store Connect API Key（`.p8` 文件、Key ID、Issuer ID）

`--skip-build` 复用已有产物重试公证；`--no-notarize` 只签名不上传；`--dry-run` 只看将执行什么。

### Linux（银河麒麟 V10 SP1 aarch64）

依赖项目内自备（不动系统）：`cef/`（CEF 二进制）、`platform/linux/sysroot/`（GTK3 开发头）、
`vendor/cef-rs`（Rust 绑定）。cmake 经 pip 安装（`~/.local/bin`）。

```sh
./platform/linux/make-dist.sh release   # 或 debug（默认）
./platform/linux/run.sh                 # 打开起始页
./platform/linux/run.sh https://www.baidu.com

# 调试开关
LITE_LOG=1 ./platform/linux/run.sh      # CEF stderr 日志
LITE_IME_LOG=1 ./platform/linux/run.sh  # IME/鼠标/菜单事件流
LITE_DEBUG=1 ./platform/linux/run.sh    # CDP 调试端口 9223
LITE_HEARTBEAT=1 ./platform/linux/run.sh # 心跳与 browser 创建日志
```

构建产物在 `/data/Project/devKits/lite-target`，运行时目录 `dist/`。
麒麟本机踩坑记录（keyring 卡死、Mali libgbm、XWayland 死锁、IME 桥接等）见 [docs/kylin-notes.md](docs/kylin-notes.md)。

## 功能

**通用**（lite-core 共享逻辑）：
- 收藏夹：☆/★ 收藏当前页，收藏栏左键打开/中键新标签/右键重命名删除；加密存储（XOR+base64 防扫描，非密码学强度）
- 设置：自动切换新标签、搜索引擎（必应/百度）、主页、缓存模式（隐私/disk）、下载目录、下载前是否询问保存位置
- 地址栏智能判定：URL 直达 / 搜索词走搜索引擎；内置起始页（零网络请求）
- 隐私模式（默认）：缓存重启即清（Linux: /dev/shm；macOS: WKWebView 的 nonPersistentDataStore，纯内存零落盘）

**macOS**：
- 多标签：切换即时显示不重载、中键关闭、页面链接/弹窗自动开新标签
- 原生快捷键：Cmd+T/W/L/R/D/Q、Cmd+±/0 缩放、Ctrl+Tab 切换、F5/F11
- 状态：工具栏仪表盘按钮打开内存面板——浏览器本体、每个标签页的 WebContent 进程、网络/GPU 进程的常驻内存，每秒刷新
- 广告过滤：基于 WebKit 内容拦截器（WKContentRuleList），复用 uBO/EasyList 的 ABP 规则；四个完整订阅随包分发（首次启动自动转换并缓存，离线开箱即用），订阅地址与自定义规则可配置，可手动更新
- 下载：工具栏常驻下载按钮（设置齿轮左边）+ 右侧抽屉（Chrome 下载页样式：日期分组、卡片、进度与速度、点文件名打开、复制链接/在 Finder 中显示/移除、下载中取消、中断后继续；询问保存位置时下载立即开始、选好位置后落盘；可固定（页面让位重新排版）或浮动（点页面收起））
- 网页内中文输入：macOS 原生输入法经 CEF/NSView 原生处理（无需桥接）
- GPU 加速：WebGL（ANGLE/Metal）、WebGPU（Chromium 156）

**Linux**（GTK 壳，功能最全）：
- Chrome 式布局：标签栏（含尾随"+"）→ 收藏栏 → 每标签专属工具栏（← → ⟳ 地址栏 ☆ ⚙）→ 页面
- tab 头宽度弹性区间（设置实时生效）、拖拽重排、Ctrl+Tab、双击标签栏空白最大化/还原
- 网页内中文输入（IME）：fcitx/搜狗经 GTK IMContext 桥接 CEF，候选窗跟随网页光标
- 文本拖拽选中/双击选词/三击选段/右键菜单/光标跟随
- 内存缓存配额滑块（超限按站点 LRU 驱逐，Cookies/IndexedDB 永不驱逐）、/dev/shm 扩容（pkexec）
- 快捷键：Ctrl+T/W/L/Q/R/D、Ctrl+±/0、Alt+←/→、F5、F11、Ctrl+Tab

## 已知限制

- **H.264/AAC（macOS 已解决）**：CEF 官方二进制因 MPEG-LA 专利许可不含专有编解码器。macOS 版已通过
  **自编译 CEF 158**（`proprietary_codecs=true ffmpeg_branding="Chrome"`）解决——bilibili 1080P 等
  H.264 站点实测可播。完整可复现流程见 `platform/macos/build-cef.sh`（约 1–2 小时编译，需 ~40GB 磁盘）。
  Linux 版仍用官方 CEF 二进制，H.264 不可用（WebM/MP3 正常）。
- **自编译 CEF 分发包**：`/Volumes/Develop/cef-binary-distrib/cef_binary_158..._macosarm64_minimal`，
  构建时设 `CEF_PATH` 指向它；`./platform/macos/build-cef.sh --from-step 6` 可单独重打 X1Browser。
- **Linux CPU 占用偏高**：主进程约 1 核忙等（麒麟 XWayland 与 CEF X 交互的已知问题，详见 kylin-notes）。
- **Linux GPU**：海思显卡无用户态驱动，走 SwiftShader 软渲染（`--disable-gpu`）；macOS 无此限制。
- macOS 首版未含：弹性 tab 宽度区间、拖拽重排、配额 LRU 驱逐（后续迭代）。

## 目录结构

```
crates/
  lite-core/        平台无关核心（收藏/设置/URL/路径/缓存，含单元测试）
  shell-linux/      Linux 壳（GTK3 + OSR）
  shell-macos/      macOS 壳（AppKit + CEF 窗口模式，主+helper 双二进制）
  shell-windows/    预留
vendor/cef-rs/      CEF Rust 绑定（独立 workspace，gitignore，来源见其 README）
platform/
  macos/            run-macos.sh / 打包资源
  linux/            run.sh / make-dist.sh / sysroot / .desktop
cef/                CEF 二进制缓存（gitignore）
assets/             图标
docs/               设计文档 / 实施计划 / 麒麟踩坑记录 / 截图
```

## 测试

```sh
cargo test -p lite-core -- --test-threads=1   # 核心单元测试（加密往返/URL 判定/路径）
./start.sh test                               # 同上，经由菜单入口
bash tests/start-sh.test.sh                   # start.sh / release.sh 的 dry-run 测试（不联网、不编译）
```

## 资源占用（Linux release 版实测，麒麟 990）

- 单标签（百度）：约 900 MB RSS / 6 进程
- 两标签（百度+必应）：约 1540 MB / 8 进程
- 壳进程（Rust+GTK）：约 240 MB；二进制 0.5 MB（strip）
- 启动到首页可交互：约 3 秒（含 SwiftShader 预热）