# X1Browser 广告过滤设计（WKContentRuleList + uBO 规则）

日期：2026-12-05
状态：已实现（2026-12-05，待用户验收）

## 背景与目标

给 macOS 壳加轻量广告过滤：复用 uBlock Origin 一类插件使用的 Adblock Plus 语法规则（EasyList、EasyPrivacy、EasyList China、uBO filters），在 WebKit 的原生内容拦截器（`WKContentRuleList`）上执行。规则订阅地址和自定义规则都可配置，不写死。

探针结论（2026-12-05，不上屏）：
- `WKContentRuleList` 编译后能拦住广告脚本请求（服务器收不到请求）、`css-display-none` 能隐藏广告元素；
- 用同一 `WKWebViewConfiguration` 创建的新 webview 自动继承规则（`target=_blank` 新标签不会漏）。

## 非目标

- **脚本注入类规则**（uBO 的 `##+js(...)`、`#@#` 里的脚本、`replace`、`redirect`）——WKContentRuleList 没有对应能力，遇到则跳过。
- 动态过滤、按站点白名单、自动定时更新。
- **已打开标签的热更新**：规则更新后对新标签生效；已开标签保持旧规则（重建 webview 会丢页面状态，不做）。
- DASH/DRM 等媒体相关（与广告过滤无关）。

## 关键决策

1. **执行层用 `WKContentRuleList`**（系统内容拦截器），不注入 JS 钩子：由 WebKit 在请求层拦截，性能最好，也不破坏页面脚本环境。网页元素隐藏用 `css-display-none`。
2. **规则直接复用 ABP 语法**（uBO/EasyList 原生格式），自己实现 **ABP → 内容拦截器 JSON 的转换器**（`lite-core::adblock`，纯逻辑、带单测）。运行时转换，不依赖外部工具。
3. **规则与订阅地址可配置**：
   - 设置里「规则订阅地址」一行（多个 URL 用空格分隔），默认四个官方源（uBO filters / EasyList / EasyPrivacy / EasyList China）。
   - 设置里「自定义规则…」按钮打开独立编辑窗口，内容以 ABP 语法写，保存到配置目录的 `custom.txt`，追加到规则集。
4. **完整规则随包分发**：四个订阅原文（uBO filters / EasyList / EasyPrivacy / EasyList China，约 4.5MB）放在应用包 `Contents/Resources/adblock/`，随应用一起分发。首次启动（用户没有缓存）直接用包内规则转换并分块编译（约 3–5 秒），缓存到 `~/Library/Application Support/X1Browser/adblock/`（`rules-<i>.json` + `meta.txt`），之后启动直接读缓存；用户点「更新规则」会用最新订阅覆盖缓存。离线也能开箱即用。
5. **转换在后台线程，编译在主线程**：`WKContentRuleList`/`WKContentRuleListStore` 都是 MainThreadOnly。启动时后台读取/转换规则，主线程只做编译（异步）与挂载，避免启动卡顿。
6. **规则更新后新标签生效**：`WKWebViewConfiguration` 在 webview 创建时被复制，改原配置对已开标签无效。设置里更新成功后提示「新标签生效」。
7. **规则分块编译**：Safari 单个规则列表有大小上限（全量约 14.8 万条 / 16 MB 无法一次编译），
   规则按每 2 万条一块拆成多个列表（实测全量 8 块全部编译约 3 秒），全部成功后才一起启用。
   缓存也是分块的（`rules-<i>.json` + `meta.txt`）。
8. **Safari 内容拦截器的语法限制**（实测）：
   - `url-filter` 正则**不支持 `|`**（域名锚定尾部不能写 `([/:?]|$)`）；
   - **同一条规则不能同时带 `if-domain` 和 `unless-domain`**；
   - `if-domain`/`unless-domain` 的域名**不能含 `*` 通配**。
   转换器遇到这些情况会丢弃整条规则（避免退化成全局规则误伤）。

## 详细设计

### 规则转换器（`lite-core::adblock`）

输入：多个 ABP 文本（订阅内容 + 自定义规则）按顺序拼接。
输出：内容拦截器 JSON 数组（`Vec<Rule>` 序列化）。

解析规则：

- 跳过：空行、`!` 注释、`[Adblock Plus ...]` 头。
- **网络规则**（不含 `##`）：
  - `@@` 开头 → 例外规则。
  - `$` 之后是选项：`third-party`/`first-party`、资源类型（`script`/`image`/`stylesheet`/`font`/`media`/`xmlhttprequest`/`subdocument`/`document`/`websocket`/`ping`/`other`）、`domain=a.com|~b.com`。无法映射的选项（`redirect`/`replace`/`csp`/`important`/`popup` 等）→ 整条丢弃并计数。
  - `||domain^` → `url-filter: "^https?://([^/]+\\.)?domain[/:?]"`（域名锚定，允许子域）。
  - `|http://example.com/x` → 以 `^http://example\.com/x` 开头锚定。
  - `*` → `.*`；`^` → `[/:?=&]`（分隔符近似）；其他字符转义正则元字符。
  - 空 `url-filter`（如纯 `*`）→ 丢弃（会拦截一切）。
  - 例外规则输出为 `ignore-previous-rules`，**统一排在所有 block 规则之后**（内容拦截器按顺序求值，例外要能豁免前面匹配的规则）。
- **元素隐藏**：
  - `##selector`（无域名）→ `{"trigger":{"url-filter":".*"},"action":{"type":"css-display-none","selector":"..."}}`
  - `example.com,~sub.example.com##selector` → `if-domain`/`unless-domain`。
  - `##+js(...)`、`#?#`、`#@#` → 跳过（记录计数）。
- **去重**：相同 trigger/action 只保留一条。
- **计数**：返回 `(rules, stats)`，stats 含 block/exception/hide/丢弃数量，用于设置里显示「已加载 N 条」。

### 订阅与缓存（`shell-macos::adblock`）

- 配置目录 `adblock/`：
  - `sub-<序号>.txt`：每个订阅的原始文本（下载成功才覆盖；失败保留旧文件）。
  - `custom.txt`：自定义规则（设置里编辑）。
  - `rules.json`：合并转换后的最终规则（启动直接读，避免每次转换）。
  - `meta.ini`：上次更新时间、各订阅状态（成功/失败/条数）。
- 启动流程（`Shell::build` 之后）：
  1. 有 `rules.json` → 主线程读取 → `compileContentRuleListForIdentifier`（identifier 含规则内容哈希，规则变了自动重编译）→ 挂到新标签配置。
  2. 没有 → 读内置 `fallback.txt` → 后台转换 → 写 `rules.json` → 主线程编译挂载。
- 更新（设置里点「更新规则」）：
  1. 后台用 `NSURLSession` 下载全部订阅（走系统代理；超时 30 秒/个）。
  2. 失败的订阅保留旧文件并在状态里标出。
  3. 合并订阅文本 + `custom.txt` → 后台转换 → 写 `rules.json` → 主线程编译 → 新标签生效。
- 内置 fallback：`platform/macos/resources/adblock/fallback.txt`（uBO filters + EasyList China 的精简子集，约 200–400 KB），附 `LICENSES.md` 说明来源与许可证（uBO/EasyList 为 GPLv3，本项目目前不分发）。

### 挂载到 webview

- 普通标签：`new_tab` 里创建 `WKWebViewConfiguration` 后、创建 webview 前 `userContentController.addContentRuleList`。
- 新窗口标签：WebKit 传入的配置继承原标签的规则（探针已验证）。
- 规则未就绪时（启动最初 1–2 秒）跳过的页面不拦截，可接受。
- 关闭广告过滤：不添加 rule list（新标签立即生效）。

### 设置 UI（设置窗口加高）

在现有设置窗口底部加「广告过滤」区块（窗口高 460 → 600）：

- 复选框「启用广告过滤」（默认勾选）。
- 标签「规则订阅」+ 单行输入框（多个地址用空格分隔，默认四个源）。
- 「自定义规则…」按钮 → 独立小窗口（`NSTextView` 多行编辑 ABP 规则），保存写 `custom.txt` 并触发重建。
- 「更新规则」按钮 + 状态文字：「已加载 N 条 · 上次更新 2026-12-05 15:20」。

Prefs 新增字段（settings.ini 追加键，旧文件缺省用默认值）：
- `adblock_enabled`（true/false）
- `adblock_subscriptions`（空格分隔的 URL；默认四个源）

### 文件变更清单

| 文件 | 动作 | 说明 |
|---|---|---|
| `crates/lite-core/src/adblock.rs` | 新增 | ABP 解析 + 转换 + 默认订阅 + 统计 + 单测 |
| `crates/lite-core/src/prefs.rs` | 修改 | 新增启用开关与订阅地址字段 |
| `crates/shell-macos/src/adblock.rs` | 新增 | 缓存/下载/转换调度/编译/挂载 |
| `crates/shell-macos/src/settings.rs` | 修改 | 广告过滤区块 + 自定义规则编辑窗口 |
| `crates/shell-macos/src/shell.rs` | 修改 | 新标签配置挂载规则；启动初始化 |
| `crates/shell-macos/src/main.rs` | 修改 | 注册模块 |
| `crates/shell-macos/Cargo.toml` | 修改 | 启用 WKContentRuleList/WKContentRuleListStore/NSURLSession |
| `platform/macos/resources/adblock/fallback.txt` | 新增 | 离线兜底规则（裁剪子集） |
| `platform/macos/resources/adblock/LICENSES.md` | 新增 | 规则来源与许可证 |
| `platform/macos/make-app.sh` | 修改 | 拷贝 adblock 资源到 Contents/Resources |
| `crates/shell-macos/examples/adblock_selftest.rs` | 新增 | 不上屏：转换内置规则 → 编译 → 加载含广告脚本/广告位的页面 → 断言被拦/被隐藏 |

## 测试与验收

- **转换器单测**：域名锚定、`$third-party`/资源类型/`domain=`/否定域、`@@` 例外顺序、`##` 元素隐藏与域名限定、`##+js` 丢弃、去重、统计计数。
- **不上屏自检** `adblock_selftest`：内置规则 → 编译 → 加载本地页面（`/ad.js` + `.ad-banner`）→ 服务器收不到广告脚本请求、广告位 `display:none`。
- **Prefs 往返**：新字段默认值与保存/读取。
- **设置窗口**：开关、订阅地址、自定义规则窗口的保存（需人工看界面）。
- **零警告构建**、`event_selftest`（设置窗口布局改动）。
- 需要用户验收：真实站点（如视频站/新闻站）广告是否减少、误伤情况、设置里更新规则是否成功。
