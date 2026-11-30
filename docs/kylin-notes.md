# 银河麒麟 V10 SP1（aarch64 / 麒麟 990）踩坑记录

> 原 README 的本机适配记录，跨平台重构后归档于此。Linux 壳（crates/shell-linux）保留全部规避手段。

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
