# x1-browser

极简 Chromium 内核浏览器 —— 银河麒麟 V10 SP1 (aarch64) 专用。

- **内核**：CEF 156（Chromium 156，2026 年版）Rust 绑定（[cef-rs](https://github.com/tauri-apps/cef-rs)，Tauri 官方维护）
- **壳**：Rust + GTK3 原生界面，OSR（离屏渲染）——CEF 逐帧给 BGRA 位图，cairo 绘制到 GTK 画布
- **界面**：Chrome 式布局：标签栏（含尾随"+"）→ 收藏栏 → 每标签专属工具栏（← → ⟳ 地址栏 ☆ ⚙）→ 页面

## 启动

```sh
./run.sh                    # 打开起始页
./run.sh https://www.baidu.com

# 调试开关
LITE_LOG=1 ./run.sh         # CEF stderr 日志
LITE_IME_LOG=1 ./run.sh     # IME/鼠标/菜单事件流（排查输入问题）
LITE_DEBUG=1 ./run.sh       # CDP 调试端口 9223
LITE_HEARTBEAT=1 ./run.sh   # 心跳与 browser 创建日志
```

## 功能

- **Chrome 式布局**：标签头 → 收藏栏 → 该标签专属工具栏（← → ⟳ 地址栏 ☆ ⚙）→
  页面内容；每标签地址栏独立显示各自 URL
- 多标签：拖拽重排、Ctrl+Tab 切换、切换即时显示（帧缓存不重载）、
  页面链接/弹窗自动开新标签并按设置自动跳转；中键关闭；
  双击标签栏空白最大化/还原
- **tab 头宽度弹性区间**（设置实时生效）：空间充足时全部统一为"最宽宽度"
  （不随标题伸缩）；tab 增多装不下才均匀收缩；触底"最窄宽度"后开滚动
  箭头 + ▾ 下拉列表
- **"+"新建按钮**：tab 流末尾的伪标签页（Button 头，左键点击 = 新建，
  始终紧跟最右侧标签）
- 滚轮滚动（CEF 原生 wheel + JS scrollBy 双通道）
- **网页内中文输入（IME）**：fcitx/搜狗经 GTK IMContext 桥接 CEF，
  输入框/文本域/contenteditable 均可正常拼音上屏，候选窗跟随网页光标
- **文本拖拽选中 / 双击选词 / 三击选段 / 右键菜单 / 光标跟随**：页面内
  左键拖拽出选区，双击三击按连击计数正确选中，右键弹自定义菜单
  （后退/前进/刷新/收藏/复制/粘贴/全选），文字/链接/缩放处光标形状
  自动切换（on_cursor_change → gdk cursor）
- **收藏夹**：工具栏 ☆/★ 收藏当前页（Ctrl+D、右键菜单亦可）；收藏栏
  （标签条下方）左键打开/中键或 Ctrl 新标签/右键重命名删除；数据加密存
  `~/.config/X1Browser/bookmarks.dat`
- **内存缓存与隐私模式**（默认开启）：CEF 缓存整体放 /dev/shm（网址
  零落盘，重启即清）；设置里可配 disk 模式（保登录态）与配额滑块
  （超限按站点 LRU 驱逐，Cookies/IndexedDB 永不驱逐）；启用时自动
  删除磁盘旧缓存；settings.ini/bookmarks.dat 均为 XOR+base64 防扫描
  存储（非密码学强度，防明文 grep 不防取证）
- 设置对话框（⚙，两列 Grid 分组布局）：自动切换新标签、搜索引擎
  （必应/百度）、主页、tab 宽度区间（实时生效）、缓存模式与配额
  （`settings.ini` 加密存储）、/dev/shm root 扩容（pkexec 图形授权）
- 下载：保存对话框 + 工具栏右端进度提示
- 快捷键：Ctrl+T/W/L/Q/R/D（收藏）、Ctrl+±/0 缩放、Alt+←/→、F5、F11、Ctrl+Tab

## 已知限制

- **HTML5 视频**：WebM（VP8/VP9/AV1）+ MP3 可正常播放；**H.264/AAC 不可用**——
  CEF 所有官方二进制因 MPEG-LA 专利许可一律不含专有编解码器（canPlayType
  实测确认）。已评估的出路及结论（2026-11-04）：
  - arm64 原生重编 CEF 156：chromium clang/rust 工具链仅 x64 host 二进制，
    LLVM 24 与 google-rust 均需自举（3-4 天+低成功率），不可行
  - 降级 CEF 107 重编（clang-15 有 arm64 官方包、无 rust 依赖、可行性高）：
    但 cef-rs 从未发布 107 绑定，需手写 C 绑定层 + 全功能回归（2-4 天），暂缓
  - 源码 tarball 获取通路已打通可复用：GCS 双域名
    （storage.googleapis.com 替代 commondatastorage）+ 8 路分段并发下载
  - 视频需求可用本机预装的奇安信浏览器（完整 Chromium，自带 H.264）兜底
- 网站弹窗（window.open）会按规则开新标签——百度首页的推广弹窗也会开，
  如需可在设置里加"拦截弹窗"选项（TODO）
- 主进程约 1 核忙等（本机 XWayland 与 CEF X 交互的已知问题，见下）
- 网页空白处（无输入框焦点）的字母/空格键会被输入法吃掉（搜狗英文态也
  echo commit），页面级快捷键（如 YouTube 的 k/空格）失效；输入框内不受影响

## 构建

```sh
./make-dist.sh release     # 或 debug（默认）
```
依赖（项目内自备，不动系统）：`cef-downloads/`（CEF 二进制）、`sysroot/`（GTK3 开发头，
apt download + dpkg-deb 解压，因本机无 root）、`vendor/cef-rs`（Rust 绑定）。
cmake 经 pip 安装（`~/.local/bin`）。构建产物在 `/data/Project/devKits/lite-target`。

## 本机已知问题与适配（踩坑记录）

1. **gnome-keyring 卡死**：无人值守启动时 keyring 解锁弹窗会挂死整个浏览器
   （表现为页面永不加载、renderer 15 秒自杀）。已用 `--password-store=basic` 规避。
2. **Mali 定制 libgbm 缺 `gbm_bo_map`**：麒麟把 libgbm 指向 `/usr/lib/aarch64-linux-gnu/mali/`
   版本。dist/ 里放了 mesa 原版 `libgbm.so.1` 覆盖（`LD_LIBRARY_PATH` 优先）。
3. **CEF 子窗口嵌入不可用**：X11 child / GtkWidget 嵌入在本机 XWayland 上死锁
   （`XGetWindowAttributes failed`，CEF 的 X 连接永远等不到 reply）。已改 OSR 离屏渲染。
4. **CPU 占用偏高（当前唯一已知硬伤）**：主进程约 1 核忙等——CEF（headless ozone）
   复用 GDK 的 X 连接发出的请求在本机 XWayland 上无 reply，GTK 的 X source 在
   glib prepare 阶段自旋。纯 GTK 程序无此问题（对照实测 0%）。可能出路：降级
   CEF 版本（107 有奇安信浏览器在本机正常工作的先例）或等系统 XWayland 修复。
5. **GPU**：海思显卡无用户态驱动（MESA-LOADER failed hisi），走 SwiftShader 软渲染
   （`--disable-gpu`）。滚动流畅度受限于 CPU。
6. **网页内剪贴板**：因第 4 条的规避手段（作废 DISPLAY），CEF 的 X 剪贴板不可用。
7. **中文输入（IME）桥接**（已解决，记录关键坑）：
   - CEF 原生 `ime_commit_text` 在 OSR（headless ozone）下实测不落字，
     commit 走 JS `document.execCommand('insertText')`（保留 undo 栈）
   - IMContext 的 client window 必须挂 **toplevel 的 gdk window**（与
     GtkEntry 一致）；挂 DrawingArea 子窗口时 fcitx 不认该输入上下文，
     active 态按键全部丢失
   - 搜狗走候选窗模式（无 inline preedit），CEF 组合范围回调不触发，
     候选窗跟随靠注入 JS 光标跟踪器（focusin/click/keyup/selectionchange
     计算 caret 坐标 → console.log → on_console_message → set_cursor_location）；
     光标测量的三个精度坑（偏下/偏上都来自这里）：
     ① 单行 input 文字垂直居中——mirror 须定高 + flex 居中复现
     ② contenteditable 行尾光标——插入零宽探针会掉到下一行（y 偏大
        一个行高），改用"向前借一个字符"的 range 测量（不插 DOM）
     ③ computed style 的 border/padding 简写为空——必须逐属性分解复制
   - `set_cursor_location` 的 Rectangle 传**光标行顶部区域**（客户窗相对
     坐标 = 视图坐标 + host 分配偏移，fcitx 取 top+height 作锚点下缘）。
     两个反例都偏一行：传屏幕绝对坐标（fcitx 再加一次窗口原点，候选窗
     偏移一整个窗口位置）、传底部点当 y（fcitx 再加一次 height，偏一行）
   - 调试开关：`LITE_IME_LOG=1 ./run.sh`（IME/鼠标事件流）、
     `LITE_HEARTBEAT=1 ./run.sh`（心跳与 browser 创建日志）
8. **鼠标拖拽选区/右键菜单**（2026-11-04，三个隐藏 bug 叠加）：
   - GTK3 默认按 frame clock 压缩 motion 事件，本机 XWayland/软渲染下
     clock 停滞 → motion 永不派发（拖拽选区失效的直接原因）。
     修复：host 的 gdk window `set_event_compression(false)`
   - OSR 转发的 move/click 必须带 CEF EVENTFLAG 按钮位（LEFT=16
     MIDDLE=32 RIGHT=64，注意不是 1<<20），否则 Chromium 当悬停处理；
     按钮位从 GDK 事件的 BUTTON*_MASK 读（服务器权威状态，手动跟踪
     会因事件丢失残留）
   - 页面区域的事件会冒泡到 notebook：拖窗口逻辑必须先判
     `e.window() == nb.window()`（只有标签条区域才算空白区拖动），
     否则页面左键拖拽被劫持成窗口拖动。此 bug 在 motion 被压缩吞掉
     期间一直潜伏，修压缩后现形
   - 右键菜单（系统性方案，无定时器）：CEF 在**按下**时异步回调
     run_context_menu，与 GTK 右键**释放**事件的先后不定。双向时序
     矩阵：回调先到 → pending 存入等释放弹出；释放先到 → 立标志，
     回调到达即弹。两种顺序都安全。popup 走 legacy gtk_menu_popup +
     位置回调（popup_at_pointer 在 CEF 回调里静默失败）
   - 标签栏空白：**motion 超 3px 才启动 WM 拖窗**（press 时间戳 + 当前
     根坐标）。press 即启动会让 UKUI 的 move loop 在双击时再叠一次最大
     化切换（实测"放大后立即回弹"）；单击不动则不启动，双击路径干净。
     注：motion 中调 begin_move_drag 需要 pointer grab，真实输入有效、
     XTEST 合成无效（自动化盲区，与抓手同款假阴性，只能手测）
   - scrollable=true 后 tab 栏事件 window 不再是 notebook 自己的：
     页面判定用排除法（事件 window ≠ 任何 host window 即非页面），
     tab 命中测试统一屏幕坐标系
9. **"+"伪标签页**（定稿方案）：tab 流末尾的 notebook page，头是
   gtk::Button——Button 有自己的事件窗口，左键点+ = clicked 信号 →
   **idle 派发** new_tab（clicked 仍在事件分发链内，同步调用必崩）。
   经历 7 版失败的教训：GTK3 的 switch-page 拦截链上**不存在安全的
   notebook 变更窗口**（同步操作必崩、idle 也有异常路径、信号深处
   origin() X 往返触发 XWayland 异常）；中/右键点+在 notebook press
   层吞掉（防触发切换语义）；关闭标签后 current 回退到伪页由
   tab_closed 挪回
10. **tab 头宽度**：GTK3 CSS 无 max-width，弹性区间用像素钉宽实现——
   `notebook.tab_label(page).set_size_request(target)`（注意 t.head 存的
   是**页面内容 VBox** 不是 tab 头，取 tab 头必须经 tab_label()，设错
   对象曾致"tab 缩最窄"）。策略：n×max ≤ 可用 → 全用 max；装不下 →
   均分 clamp[min,max]；触底 → scrollable
11. **本机提权**：sudo 被麒麟安全策略裁剪（报"有效用户 ID 不是 0"）、
   su 强制 tty——唯一通道 pkexec（UKUI polkit 图形授权）。/data 分区
   fstab 的 user 选项会让普通用户重挂载时自动附加 noexec（"权限不够"
   假象），fstab 显式加 exec 根治

## 资源占用（release 版实测）

- 单标签（百度）：约 900 MB RSS / 6 进程
- 两标签（百度+必应）：约 1540 MB / 8 进程（每标签 +300~600 MB，取决于站点）
- 壳进程（Rust+GTK）：约 240 MB；二进制 0.5 MB（strip）
- 启动到首页可交互：约 3 秒（含 SwiftShader 预热）

## 路线说明

最初选型 CEF 156（最新 Chromium），在本机经历：child 嵌入死锁 → OSR → renderer
mojo 断链 → keyring 卡死（真凶之一）→ X 连接自旋。页面加载与多进程结构现已稳定。
若需彻底解决 CPU 与 IME，建议后续试 CEF 107/126（kernel 4.19 兼容性更好）。
