# X1Browser

极简浏览器 —— 跨平台（macOS / Linux / Windows）。macOS / Windows 的页面由系统自带的引擎渲染，程序自己不带内核；Linux 版带 CEF。

- **页面引擎**：macOS 用系统 WebKit（WKWebView），Windows 用系统 WebView2 运行时（Chromium 内核），都不随程序分发；
  Linux 用 CEF 156（Chromium 156，2026 年版）Rust 绑定（[cef-rs](https://github.com/tauri-app/cef-rs)，Tauri 官方维护，vendored 于 `vendor/cef-rs`）
- **架构**：Cargo workspace —— 平台无关核心 `lite-core`（收藏/设置/URL/路径/缓存/网站图标）+ 各平台原生壳
  - **macOS**（`crates/shell-macos`）：AppKit（objc2）+ 系统 WebKit（WKWebView），输入法/视频走系统原生路径
  - **Linux**（`crates/shell-linux`）：GTK3 + CEF **OSR 离屏渲染**（银河麒麟 V10 SP1 aarch64 验证；XWayland 子窗口嵌入死锁的规避方案）
  - **Windows**（`crates/shell-windows`，仅 64 位）：Windows 原生界面（Win32 API + GDI/GDI+，不用界面框架；“Win32”是系统接口的名字，和 32 位无关）+ 系统 **WebView2** 子窗口，架构与 macOS 对称；页面由系统自带的 WebView2 运行时（Chromium 内核）渲染，程序自己不带引擎

## 平台支持

| 平台 | 架构 | 状态 | 渲染 |
|---|---|---|---|
| macOS | Apple Silicon (arm64) | ✅ | 系统 WebKit（WKWebView） |
| 银河麒麟 V10 SP1 / Ubuntu | aarch64 / x86_64 | ✅（麒麟实测） | GTK3 + OSR |
| Windows 10 / 11 | x64 | ✅（Win11 实测） | Win32 + 系统 WebView2 |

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

`./start.sh release`（即 `platform/macos/release.sh`）依次做：构建打包 → 用钥匙串里的 Developer ID Application 证书签名（开启 hardened runtime）→ 提交 Apple 公证 → 装订 → 本地校验 → 冒烟启动 → 打成 `target/release-macos/X1Browser-<版本>-macos-arm64.zip`。版本号取自工作区根 `Cargo.toml` 的 `[workspace.package]`（macOS / Windows 两个壳都继承，起始页也用它）。日常运行的 `target/bundle/X1Browser.app` 不会被改动。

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

### Windows（10 / 11，x64）

依赖：Rust（MSVC 工具链）、Visual Studio 生成工具（「使用 C++ 的桌面开发」：MSVC、Windows SDK，只要链接器和库）、
系统的 **WebView2 运行时**（Win11 自带；Win10 随 Edge 一起装）。
不需要 CEF / Chromium / 界面框架：页面由系统的 WebView2 渲染，界面是 Win32 自绘，
分发包只有一个 exe 和广告过滤规则，约 6 MB。

脚本每个都有两份、功能相同：`.ps1`（PowerShell，系统自带的 Windows PowerShell 5.1 就能跑）和 `.sh`（Git Bash）。
下面以 `.ps1` 为主，`.sh` 版的文件名和参数完全一样。

最省事的方式是根目录的 `start-windows`：一个菜单，运行 / 运行调试版 / 构建 / 测试 / 清理都在里面，
选数字即可。和 macOS 的 `./start.sh` 是同一套设计，只是没有「签名打包发布」（Windows 版没有签名流程）。
PowerShell 默认的执行策略禁止运行脚本，第一次用任选一种跑法：

```powershell
#   右键 start-windows.ps1 →「使用 PowerShell 运行」
#   powershell -ExecutionPolicy Bypass -File .\start-windows.ps1
#   Set-ExecutionPolicy -Scope CurrentUser RemoteSigned   （只设一次，之后直接 .\start-windows.ps1）

.\start-windows.ps1                    # 进入菜单
.\start-windows.ps1 build              # 不进菜单，直接执行一项后退出；-h 看全部动作
```

下面的脚本是菜单背后调用的，需要传网址、`--console` 这类选项时可以直接用（Git Bash 里把 `.ps1` 换成 `.sh`、`.\` 换成 `./`）：

```powershell
platform/windows/run-windows.ps1                        # 启动；源码有改动或还没打包时先自动打包
                                                         # （浏览器还开着时 exe 被占着、打包会失败：这时不打包，用现有产物启动并提示；
                                                         #   关掉浏览器再运行一次就重新打包）
platform/windows/run-windows.ps1 https://www.baidu.com  # 启动并打开指定网址
platform/windows/run-windows.ps1 --help                 # --debug / --console / --build-only / --dry-run

# 只打包不启动
platform/windows/make-dist.ps1                          # release（分发用，不带控制台窗口）
platform/windows/make-dist.ps1 debug                    # debug（带控制台窗口）

# 不经脚本：cargo run -p shell-windows --release [网址]
```

打包产物：`target/dist/windows/X1Browser/`（`x1-browser-windows.exe` + `resources/adblock/`），整个目录拷到别的机器上就能运行。
设置与收藏：`%APPDATA%\X1Browser\`（`settings.ini`、`bookmarks.dat`、加密的 `history.db` / `icons.db` / `cookies.enc` / `localstorage.enc`）；
页面引擎的数据：`%LOCALAPPDATA%\X1Browser\webview2\`（Windows 版在设置里换了「数据目录」就在换到的那个目录）。

## 功能

**通用**（lite-core 共享逻辑）：
- 收藏夹：☆/★ 收藏当前页，收藏栏左键打开/中键新标签/右键重命名删除；加密存储（XOR+base64 防扫描，非密码学强度）
- 设置：自动切换新标签、搜索引擎（必应/百度）、主页、缓存模式（内存 / 磁盘）、磁盘缓存大小、下载目录、下载前是否询问保存位置
- 地址栏智能判定：URL 直达 / 搜索词走搜索引擎；内置起始页（零网络请求）
- 隐私模式（默认）：缓存重启即清（Linux: /dev/shm；macOS: WKWebView 的 nonPersistentDataStore，纯内存零落盘；Windows: WebView2 的 InPrivate，只在内存里）

**macOS**：
- 多标签：切换即时显示不重载、中键关闭、页面链接/弹窗自动开新标签
- 原生快捷键：Cmd+T/W/L/R/D/Q、Cmd+±/0 缩放、Ctrl+Tab 切换、F5/F11
- 状态：工具栏仪表盘按钮打开内存面板——浏览器本体、每个标签页的 WebContent 进程、网络/GPU 进程的常驻内存，开着时 2 秒、关着时 10 秒采样
- 广告过滤：基于 WebKit 内容拦截器（WKContentRuleList），复用 uBO/EasyList 的 ABP 规则；四个完整订阅随包分发（首次启动自动转换并缓存，离线开箱即用），订阅地址与自定义规则可配置，可手动更新。设置里可以选「过滤类型」（图片 / 脚本 / 音视频 / 其它请求 / 隐藏页面元素，不勾选的不拦），也可以填「广告过滤白名单」站点列表（这些站点拦截和隐藏都不生效；写域名即含子域名，如 `bilibili.com`）
- 下载：工具栏常驻下载按钮（设置齿轮左边）+ 右侧抽屉（Chrome 下载页样式：日期分组、卡片、进度与速度、点文件名打开、复制链接/在 Finder 中显示/移除、下载中取消、中断后继续；询问保存位置时下载立即开始、选好位置后落盘；可固定（页面让位重新排版）或浮动（点页面收起））
- 网页内中文输入：macOS 原生输入法由系统 WebKit 处理（无需桥接）
- 图形加速与视频编解码（含 H.264）：由系统 WebKit 负责

**Linux**（GTK 壳，功能最全）：
- Chrome 式布局：标签栏（含尾随"+"）→ 收藏栏 → 每标签专属工具栏（← → ⟳ 地址栏 ☆ ⚙）→ 页面
- tab 头宽度弹性区间（设置实时生效）、拖拽重排、Ctrl+Tab、双击标签栏空白最大化/还原
- 网页内中文输入（IME）：fcitx/搜狗经 GTK IMContext 桥接 CEF，候选窗跟随网页光标
- 文本拖拽选中/双击选词/三击选段/右键菜单/光标跟随
- 内存缓存配额滑块（超限按站点 LRU 驱逐，Cookies/IndexedDB 永不驱逐）、/dev/shm 扩容（pkexec）
- 快捷键：Ctrl+T/W/L/Q/R/D、Ctrl+±/0、Alt+←/→、F5、F11、Ctrl+Tab

**Windows**（64 位 Windows 原生壳，规则与 macOS 版一致，观感按 Windows 的习惯）：
- 应用图标：透明背景的 X1 图标，16–256 像素多尺寸 ICO；嵌入 exe，并用于窗口、任务栏和 Alt+Tab，不再使用系统默认图标
- 多标签 / 多窗口：切换即时显示不重载、拖拽重排、中键关闭、页面链接/弹窗自动开新标签；标签栏兼作标题栏（右端最小化 / 最大化 / 关闭，空白处拖动窗口、双击缩放）。标签太多时左锚定，收进 Chrome 式 chevron；多标签窗口撕离时有跟随指针的页面预览卡，单标签窗口不可撕离；标签可跨窗口合并，标签右键可移到新窗口 / 合并到窗口 / 关闭。
  设置是所有窗口共用的一份（`lite-core` 里的 `SharedPrefs`）：哪个窗口改了、存了，别的窗口读到的就是新值，后保存的不会把先前的改动盖回去；
  一个窗口保存设置之后，别的窗口的收藏栏、页面排版、已开标签的浏览器标识、历史库也跟着换过来
- 快捷键：Ctrl+T/W/L/R/D/H/J、Ctrl+Q 退出、Ctrl+, 设置、Ctrl+±/0 缩放、Ctrl+Tab / Ctrl+1..9 切换、Alt+←/→、F5（刷新）/ F6（地址栏）/ F11（全屏）
- 地址栏和设置里的输入框：Ctrl+A 全选、Ctrl+退格 / Ctrl+Delete 删掉光标旁边的一个词（系统的单行输入框自己不认这几个键，壳补上的）；
  第一次点进地址栏整段选中、接着输入就是替换，已经在地址栏里时再点是定位光标，像 Chrome（对话框里的输入框点哪儿光标落哪儿）
- 收藏栏：常显，或鼠标移到地址栏上滑出（自动隐藏）；放不下的收进右端「»」菜单；按钮的悬停提示贴在按钮正下方，不跟着鼠标、不挡按钮
- 右侧抽屉（图钉固定后页面让位，否则浮在页面上）：历史（搜索、时间范围滑块、合并相同网站、100/200/500 分页、全部档热力条、批量删除）、收藏（系统右键菜单、按钮 tooltip、溢出菜单完整标题与图标）、下载、设置、状态统计；
  拖左缘调宽度：拖动中抽屉、列表和页面保持不动，拉宽（向左）在多出来的那条上盖半透明蓝蒙版，变窄（向右）在将去掉的那条上盖半透明红蒙版，实线指明目标边缘；松手才重排一次并写进设置（macOS 版相同，规则共用 `lite-core::drawer_resize`）。
  调宽带的指示线就是抽屉最左边那一列（调宽带在抽屉里侧，不占页面的地方）；浮层区域缩小时当场补干净让出的地方，不留旧抽屉的像素
- 设置：五张卡片（常规 / 缓存与下载 / 浏览器标识 / 广告过滤 / 隐私与性能），下拉和输入框是系统控件；浏览器标识可声明成 Chrome / Edge / Firefox（版本号自动跟上最新稳定版），「兼容站点」名单里的站点仍用系统标识（解决 Cloudflare 验证）；隐私卡支持历史黑名单（不记历史、保存时清已有记录，Cookie 可保留）
- 状态：工具栏的仪表盘按钮——浏览器本体和 WebView2 各进程（主进程 / GPU / 辅助 / 沙箱助手 / 页面进程）的专用提交内存，总量趋势图、构成占比、进程排行；
  页面进程按它渲染的标签命名（抽屉开着时壳自己探出来；一时对不上的按编号列），开着时 2 秒、关着时 10 秒采样，只重绘变了的那一块。
  字号比 macOS 版大两档（100% 缩放的 1080p 屏上看得清）；界面文字和图标都按 ClearType 画
- 广告过滤：复用 uBO/EasyList 的 ABP 规则——每个网络请求发出前先由壳判定，命中的回一个空响应，元素隐藏靠注入样式；四个完整订阅随包分发（离线开箱即用），订阅地址与自定义规则可配置，可手动更新。设置里可以选「过滤类型」（图片 / 脚本 / 音视频 / 其它请求 / 隐藏页面元素，不勾选的不拦），也可以填「广告过滤白名单」站点列表（这些站点拦截和隐藏都不生效；写域名即含子域名，如 `bilibili.com`）
- 下载：交给系统 WebView2 下（自带 Cookie、代理、浏览器标识，blob: 也能下），壳只管列表——日期分组、进度与速度、取消后可继续（可恢复暂停）、中断后续传、点文件名打开、在资源管理器中显示
- 网站图标：标签页图标 + 站点图标库（收藏夹 / 收藏栏 / 历史共用，加密存储）。什么时候取、取哪张、什么时候落盘给谁，
  规则在 `lite-core` 里，和 macOS 版是同一份代码；壳只管下载和图片编解码。页面 DOM 就绪就取标签的图标，不等整页加载完；
  壳自己发的请求（取图标、更新订阅规则）跟随系统代理设置，自动配置脚本（PAC）也认
- 隐私模式（默认）：每个标签的页面数据只在内存里（InPrivate），重启清空；可选「内存模式加密保存 Cookie / localStorage」——登录态写进 AES-256-CBC+HMAC 加密的 `cookies.enc`，网站存在 localStorage 里的数据写进加密的 `localstorage.enc`，重启后自动恢复。三档策略与 macOS 版一致：清理白名单域名一律保留、历史黑名单域名一律不落盘、其余站点跟开关
- 磁盘缓存大小：缓存模式选「磁盘（保留登录态）」时可以设（64 MB – 16 GB，默认 1 GB），壳把它作为 `--disk-cache-size` 交给 WebView2，重启后生效。它是软上限：实测缓存停在设定值的 1.3 到 2 倍之间，超了淘汰最久没用的，Cookie、localStorage 等站点数据不受影响。内存模式的缓存在内存里，由 WebView2 自适应，设置里不出这个滑块
- 数据目录：缓存模式选「磁盘」时，设置「缓存与下载」多出「数据目录」一行（填路径或「浏览…」选；留空就是默认的 `%LOCALAPPDATA%\X1Browser\webview2\`），
  不想让磁盘缓存放在系统盘上就换到别的盘。WebView2 不能单独指定缓存的位置——磁盘缓存和站点数据（Cookie、localStorage，也就是登录态）在同一个目录里，
  所以换的是页面引擎的整个数据目录。重启后生效；原目录原样留着、里面的登录态不搬过来，把这一栏清空就回到它。
  设置的目录启动时用不了（那块盘没插着、路径是个文件、写不进去）就退回默认目录：右下角说一声，设置里这一行下面写明这次用的是默认目录。
  保存时建不出来、写不进去的目录不存（原来的不变，右下角说原因）；没改动的目录不再验，盘暂时没插着也不会把它弄丢。
  内存模式下不出这一行，但设置过的目录照样用（站点数据仍只在内存里）
- 后台标签休眠：后台标签超过设定时长没看就关掉页面、释放内存，切回时重新加载。设置「隐私与性能」里选时长：5 / 10 / 15 / 30 分钟，1 / 2 / 4 / 8 / 12 / 24 小时，或「永不休眠」（默认 30 分钟）。
  判定规则两个壳共用 `lite-core::tab_sleep`：正在播放音视频的标签顺延不休眠；内存紧张时不等设定时长，先休眠最久没看的那个；每个窗口各自计时检查，多窗口互不遮挡
- 网页全屏：页面的 HTML5 全屏收起整个界面（标签栏、工具栏、收藏栏、抽屉、提示），Esc 退出

## 已知限制

- **H.264/AAC（Linux 不可用）**：CEF 官方二进制因 MPEG-LA 专利许可不含专有编解码器，Linux 版 H.264 不可用（WebM/MP3 正常）。
  macOS 版改用系统 WebKit 后由系统原生支持。`platform/macos/build-cef.sh` 是 CEF 时期自编译含专有编解码器的 CEF 158 的脚本
  （`proprietary_codecs=true ffmpeg_branding="Chrome"`），已不在构建路径上，留作存档。
- **Linux CPU 占用偏高**：主进程约 1 核忙等（麒麟 XWayland 与 CEF X 交互的已知问题，详见 kylin-notes）。
- **Linux GPU**：海思显卡无用户态驱动，走 SwiftShader 软渲染（`--disable-gpu`）；macOS 无此限制。
- **缓存大小能设的只有两种情况**：Windows 的磁盘模式（见上面「磁盘缓存大小」）和 Linux 的内存模式——那边的「内存模式」是把 CEF 的缓存目录放进 `/dev/shm`，每 30 秒检查一次，超了按最久没用的先删；Linux 的磁盘模式不生效。
  **macOS 版的设置里还有这个滑块，但两种模式下都不生效**：WKWebView 不提供设置缓存大小的接口，缓存大小由系统 WebKit 自定（这个滑块待去掉）。
- **页面引擎的数据目录只有 Windows 版能换**：见上面 Windows 的「数据目录」。macOS 版的页面数据放在哪儿由系统 WebKit 决定，WKWebView 不提供改位置的接口，
  设置里没有这一项；Linux 版的缓存在 `~/.cache/X1Browser-cef`，也还没有设置项。换了目录之后原来目录里的数据不会搬过去。
- **后台标签休眠只有 macOS / Windows 有**：Linux 壳（暂未注册进工作区、用 CEF）还没有标签休眠；判定规则已收在平台无关的 `lite-core::tab_sleep` 里，接上时直接用。
- macOS / Windows 未含：恢复已关闭的标签（Cmd/Ctrl+Shift+T）。
- **Windows 没有安装包和代码签名**：`target/dist/windows/X1Browser/` 是免安装目录，拷走即用；
  没签名的 exe 从网上下载后首次运行会有 SmartScreen 提示。
- **Windows 撕离/合并按地址重载**：多窗口共用同一 UI 线程和 WebView2 环境；标签撕离或合并时不搬 COM 对象，按原地址在新窗口重新加载，标题和已取到的站点图标保留。
- **Windows 清理白名单只对 Cookie 生效**：WebView2 的磁盘缓存清理接口不支持按域名排除，因此「清缓存」不能像 macOS 那样保留白名单站点的磁盘缓存。
- **Windows 磁盘模式不执行持久化策略**：三档策略（清理白名单一律保留、历史黑名单一律不落盘、其余站点跟开关）只在默认的内存模式下生效。缓存模式选「磁盘（保留登录态）」后，各站点的 Cookie 和 localStorage 全部由 WebView2 落盘，历史黑名单域名和关掉的开关都不起作用。macOS 版会在启动、退出、保存设置时按策略清除这些站点的数据；现有的 WebView2 绑定只提供整库或按时间范围清除的接口，没有按域名清除的，这一项没有移植。
- **Windows 弹出标签的首个文档里 localStorage 晚一步恢复**：WebView2 注册「文档开始时注入的脚本」是异步的，普通标签会在导航前备好脚本；
  网页弹出的标签（window.open）的首次导航赶不上注册，提交后才补上。只在这种页面开头就读 localStorage 的站点上可能读到空，刷新即正常。
- **Windows 单实例激活**：再次启动会还原并置前已有窗口；多窗口仍可通过撕离、合并创建。

## 目录结构

```
crates/
  lite-core/        平台无关核心（收藏/设置/URL/路径/缓存/网站图标，含单元测试）
  shell-linux/      Linux 壳（GTK3 + OSR）；暂未注册进 workspace（见根 Cargo.toml）
  shell-macos/      macOS 壳（AppKit + 系统 WebKit，单二进制；examples/ 里是各面板的自检）
  shell-windows/    Windows 壳（Win32 + 系统 WebView2；examples/ 里是各面板的自检）
vendor/cef-rs/      CEF Rust 绑定（独立 workspace，gitignore，来源见其 README；只有 Linux 壳用）
platform/
  macos/            run-macos.sh / 打包资源
  linux/            run.sh / make-dist.sh / sysroot / .desktop
  windows/          run-windows / make-dist（.ps1 与 .sh 各一份）/ 应用图标生成脚本
cef/                CEF 二进制缓存（gitignore；只有 Linux 壳用）
assets/             图标（Windows 的透明 PNG 母版与多尺寸 ICO）
docs/               设计文档 / 实施计划 / 麒麟踩坑记录 / 截图
```

## 测试

```sh
cargo test -p lite-core -- --test-threads=1   # 核心单元测试（加密往返/URL 判定/路径）
./start.sh test                               # 同上，经由菜单入口
bash tests/start-sh.test.sh                   # start.sh / release.sh 的 dry-run 测试（不联网、不编译）
```

### Windows

```powershell
cargo test -p lite-core -p shell-windows --lib   # 两个库的单元测试
.\start-windows.ps1 test                         # 同上，经由菜单入口
.\tests\start-windows.test.ps1                   # start-windows.ps1 的 dry-run 测试（不联网、不编译、不启动浏览器）
bash tests/start-windows.test.sh                 # start-windows.sh 的同一套测试，在 Git Bash 里跑
cargo build -p shell-windows --examples          # 自检程序要单独编
cargo run -p shell-windows --example <名字>      # 跑一趟自检，名字见 crates/shell-windows/examples/
```

Windows 壳的每个面板都有一趟自检（`crates/shell-windows/examples/*_selftest.rs`），开着隐藏窗口、连本机回环上
自检自己起的服务器：不上屏、不联网，设置 / 历史 / 页面引擎的数据都指到临时目录，不碰真实的那一份，
跑完自己收拾干净。退出码 0 = 全部通过。有两个例外：一个进程里建不出第二份页面引擎，所以「重新启动」要分几趟跑、
共用一个数据目录、每趟都是真正的全新进程——`cookie_persist_selftest` 分三趟（`--write`、`--relaunch`、`--no-backup`），
`localstorage_persist_selftest` 分两趟（`--write`、`--relaunch`），命令写在各自源文件的开头。
`disk_cache_selftest` 不是面板自检：设 64 MB 的磁盘缓存上限、把数据目录换成设置里指定的一个，下载 400 MiB，量那个目录里的缓存有没有停在上限附近。
`data_dir_selftest` 分两趟、各跑各的：不带参数看设置里的数据目录是不是真被用上（引擎的数据落在那儿、默认目录下没留东西）；
`--unusable` 看目录用不了时有没有退回默认目录、右下角和设置里有没有说明。
release 版（`cargo build --release -p shell-windows --examples`）跑出来是同一套结果。
改了 Windows 设置面板的排版（加控件、加说明）之后跑 `cargo test -p shell-windows --lib settings_panel`：里面有一组把宽度、缓存模式、
站点列表行数、状态行长短都排一遍的检查（每样东西都收在卡片里、谁也不压谁、文字放得下）。macOS 上编不了这个壳，要到 Windows 上跑。
自检给窗口的鼠标、键盘消息是投递 / 发送的，不是真实输入：系统怎么处理真实输入（消息的先后、悬停和「离开」
通知）只有真窗口上才看得全。碰到「自检全过、真鼠标却不灵」，用调试版带环境变量启动
（PowerShell 里先 `$env:LITE_LOG_MOUSE = 1` 再 `.\start-windows.ps1`，Git Bash 里 `LITE_LOG_MOUSE=1 ./start-windows.sh`；都选「运行（调试版）」），窗口过程收到的鼠标消息会原样打在终端上
（`=2` 连命中测试、移动也记）。
想看面板画出来是什么样又不想上屏：`cargo test -p shell-windows --lib -- --ignored render_stats_preview --nocapture`
（设置是 `render_settings_preview`，图标和文字在各档缩放下是 `render_text_preview`），图存在临时目录；
跑 `settings_drawer_selftest` 前设 `LITE_SELFTEST_SNAP=<目录>`，会把广告过滤更新出错时抽屉的样子存成图。
自检不依赖显示器的分辨率和缩放（100%、125% 下结果相同），不要往里写「窗口拉到多少像素高」这类只在一档缩放下成立的数。
上面通用的后两条（`./start.sh test`、`tests/start-sh.test.sh`）是 macOS 的入口：在 Windows 上 `start.sh` 会被自己的平台检查挡下。

## 资源占用（Linux release 版实测，麒麟 990）

- 单标签（百度）：约 900 MB RSS / 6 进程
- 两标签（百度+必应）：约 1540 MB / 8 进程
- 壳进程（Rust+GTK）：约 240 MB；二进制 0.5 MB（strip）
- 启动到首页可交互：约 3 秒（含 SwiftShader 预热）

**Windows release 版实测**（Win11，一个起始页标签，广告过滤规则已加载）：约 250 MB 专用提交 / 6 进程——壳 77 MB
（大部分是广告过滤规则的索引），WebView2 的 GPU / 主进程 / 辅助进程共 142 MB，页面进程 31 MB；
exe 1.5 MB，分发包 5.9 MB（含四份广告过滤规则）。