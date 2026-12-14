# X1Browser 页面自动化分层设计（审定稿 v2）

状态：**v2 已按评审意见修订，进入 S1 实施**。本文档随实施修订（版本号递增）。
日期：2026-12-15。关联代码现状：`crates/lite-core/src/scripts.rs`（用户脚本）、
`crates/shell-macos/src/scripts_panel.rs`（脚本抽屉）、`crates/shell-macos/src/localstore.rs`
（三档持久化）、`examples/shawcoder_script_selftest.rs`（复刻页 harness 原型）。

**修订记录**
- v2.2（2026-12-15）：补 §11 创作与易用性层（S2 设计）：脚本类型=原语参数化；
  录制器/模板向导/原始 JS 三条创建路径；统一管理抽屉、试运行、导入导出。
- v2.1（2026-12-15）：审定通过。对齐口径——§5.5 急停顺序与 §5.1 一致；§5.3 补
  target 字符串/内联对象解析与 `{var}` 插值、`valueFrom` 取值；§7/§10 统一为全量
  错误分类（8 类）；§5.2 trace 草图字段名同步 tMs/durMs。
- v2（2026-12-15）：按评审补四处规范——①时钟域与页面状态域分离及复刻页推进协议
  （§5.2）；②注入/导航/SPA/急停生命周期与竞态顺序（§5.1/§5.5）；③清单包装方式、
  校验与异常兜底、重试优先级（§5.3/§5.2）；④出处标注与 trace 字段改名（§1/§5.4）。
  另采纳落地建议：S1 早期即做故障注入断言；六节点固定语义不做表达式引擎（§8）。
- v1（2026-12-15）：初稿。

---

## 1. 背景与问题

现状是 Tampermonkey 式裸 JS 用户脚本：一份脚本把**选择器、时机、流程、守卫**揉在一起
（实例：shawcoder 挂机脚本 `scripts/1.js`）。实测暴露的问题：

1. **不可复用**：换站点重写整坨；选择器散落在流程代码里，站点改版即全脚本失效。
2. **不可移植**：注入/求值机制平台相关（mac WKWebView / win WebView2），脚本机制本身
   没有平台边界抽象，win 对齐时要重抄一遍壳代码。
3. **时机逻辑手写**：等待/重试/幂等守卫（`lbClosing`）每份脚本各写一遍，易错。
4. **不可观测**：脚本「没动」时无法区分定位器失效 / 时机不对 / 页面改版 / 被策略拦截。
5. **测试靠真站**：已有复刻页 + 时钟 shim 原型，但未泛化成设施。
   「离屏 WebKit 挂起 DOM timer」实测出处：`examples/shawcoder_script_selftest.rs`
   开发期探针（注入 200ms setInterval 后泵 2s，计数为 0；同页手动执行回调逻辑成功），
   该文件头部注释已记录此结论与 shim 对策。

## 2. 目标与非目标

**目标**
- G1 跨平台复用：平台差异收敛到单一桥接层；引擎与站点逻辑零平台代码。
- G2 站点逻辑数据化 + 代码钩子一等公民：定位器/参数/步骤表可编辑可 diff；复杂分支写 JS。
- G3 时机正确性：条件等待、原子 check-and-act、幂等守卫、重试预算成为引擎原语。
- G4 可观测：每步结构化 trace（命中定位器/耗时/错误类型），早期就有。
- G5 可测试：复刻页 harness + 可注入时钟，站点适配回归不依赖真站与登录态。

**非目标（红线，引擎层强制）**
- N1 不伪造学习进度/时长/心跳数据；只提供真实 DOM 操作与真实等待。服务端计时规则不碰。
- N2 不做反风控/检测规避；不跨 origin 窃取数据（跨域 iframe 不可自动化，见 §5.2）。
- N3 不发明图灵完备 DSL；不追求「一切皆数据」。
- N4 第一切片不做可视化编辑 UI、不做 Shadow DOM 穿刺、不做 win bridge（§8）。

## 3. 关键决策：执行基底选「页内 JS 引擎」，而非 Rust 编排器

**决策**：流程引擎以**可移植 JS bundle** 形式注入页内执行（分层为 bundle 内命名空间模块）；
Rust 侧只保留：桥接 trait、清单存储/匹配、策略参数、trace 收集。

**理由**
1. **JS 本就是跨平台执行基底**：WKWebView 与 WebView2 跑同一份 JS；不跨平台的只有
   注入/求值/回传机制——正好是桥接层的职责。引擎放页内即天然满足 G1。
2. **性能**：原子 check-and-act 要求「定位+校验+动作+断言」同一次 JS 执行内闭环。
   页内引擎每步零 native roundtrip；Rust 编排器每步一次 evaluateJavaScript
   （runloop 派发 + IPC，毫秒级×步数），挂机场景长时间累积不可接受。
3. **避免序列化胶水与 JSON 依赖**：Rust 编排需要把定位器/步骤/参数序列化过桥
   （lite-core 现无 serde），并催生声明式控制流 DSL——正是评审指出的退化风险。
   页内引擎里清单就是 JS 对象字面量：声明式字段 + 函数钩子共存，无 DSL 发明。
4. **可测试性不降**：引擎经复刻页 harness + 时钟 shim 做确定性测试（已有原型）；
   Rust 侧单测覆盖清单匹配/策略/trace 环缓。

**被否替代案**：Rust 状态机编排器（lite-core/automation/flow.rs）。否因：上述 2/3；
且「错误分类→重试决策」在页内同样可实现，trace 经消息回传 Rust 不影响 G4。

**代价与对策**：引擎 JS 缺陷会影响所有匹配站点 → 作用域守卫 + 急停开关 + 复刻页回归
+ 清单 `@version` 版本化（§5.5、§7）。

## 4. 总体架构

```
┌────────────────────────── 站点适配层（数据+钩子） ─────────────────────────┐
│ automation/<id>.js 清单：@match/@enabled/@version + {locators,params,steps,hooks} │
└──────────────────────────────────────────────────────────────────────────┘
                 ▼ 注入（桥接层按匹配规则装配 bundle+清单）
┌────────────────────────── 页内引擎 engine.js（可移植 JS） ─────────────────┐
│ flow   步骤执行器：顺序/wait/retry/once/cooldown；错误分类→重试/降级/中止   │
│ ops    原子 check-and-act；wait 谓词；localStorage 原语；frame 切换         │
│ locator 定位器解析：fallback≤3、frame 作用域；snapshot 结构化快照           │
│ clock  可注入时钟/调度器（真实 Date/setInterval ↔ 测试 shim）               │
│ trace  每步 entry 经消息回传 native                                        │
└──────────────────────────────────────────────────────────────────────────┘
                 ▼ inject / eval / on_message（唯一平台边界）
┌────────────────────────── 桥接层 AutomationBridge ────────────────────────┐
│ mac: WKUserScript + evaluateJavaScript + WKScriptMessageHandler            │
│ win(切片2): WebView2 AddScriptToExecuteOnDocumentCreatedAsync /            │
│             ExecuteScriptAsync / WebMessageReceived                        │
│ test: 复刻页 + 时钟 shim（真 WKWebView 离屏）                               │
└──────────────────────────────────────────────────────────────────────────┘
                 ▼
┌────────────────────────── Rust 支撑（lite-core，平台无关） ────────────────┐
│ automation.rs 清单存储/匹配/启停（复用 scripts.rs 模式与白名单匹配器）       │
│ policy：作用域/频率/冷却参数校验；急停；红线约束（引擎无伪造能力）            │
│ trace.rs 环缓（每 origin 上限 200 条）+ 查询接口（切片2 接抽屉 UI）           │
│ 状态复用：localstore 三档持久化（localStorage 原语的数据底座）               │
└──────────────────────────────────────────────────────────────────────────┘
```

依赖单向向下；平台代码只存在于桥接层实现。仓库落点：

| 模块 | 路径 | 切片 |
|---|---|---|
| 引擎 bundle | `crates/lite-core/src/automation/engine.js`（`include_str!`） | S1 |
| 清单存储/匹配/策略/trace | `crates/lite-core/src/automation.rs` | S1 |
| 桥接 trait | `crates/lite-core/src/automation.rs` 内 `trait AutomationBridge` | S1 |
| mac 桥接实现 | `crates/shell-macos/src/automation_bridge.rs` | S1 |
| 首份清单 | 用户配置目录 `automation/1.js`（shawcoder 迁移） | S1 |
| 自检 | `crates/shell-macos/examples/automation_selftest.rs` | S1 |
| trace UI / 清单编辑 UI | 脚本抽屉扩展或新抽屉 | S2 |
| win 桥接 | `platform/windows/...`（现有 win 壳结构对齐） | S2 |
| Shadow DOM 穿刺 / 网络静默谓词 | engine.js 扩展 | S3 |

## 5. 接口设计

### 5.1 AutomationBridge（Rust trait，平台无关签名）

```rust
pub enum InjectTime { DocumentStart, DocumentEnd }
pub trait AutomationBridge {
    /// 注入源码（bundle+清单装配后的整段 JS）。重复注入同 id 先移除旧份。
    fn inject(&self, id: &str, source: &str, time: InjectTime, main_frame_only: bool);
    fn remove(&self, id: &str);
    fn remove_all(&self);
    /// 求值；结果经回调回传（字符串或 None）。不阻塞调用线程。
    /// 主线程限定：回调不要求 Send（mac 侧 RcBlock 捕获 Rc，非 Send）。
    fn eval(&self, js: &str, done: Box<dyn FnOnce(Option<String>)>);
    /// 引擎 trace/事件消息入口（native 侧注册消息 handler 后转发到此）。
    fn set_message_sink(&self, sink: Box<dyn Fn(&str, &str)>); // (channel, json)
}
```

mac 实现要点：`inject` 走现有 `apply_user_scripts` 同路径（导航前重建，documentStart
赶在页面脚本前）；消息 handler 名 `lbAutoMsg`；`eval` 用 evaluateJavaScript_completionHandler。
**注入时机**：引擎 bundle 用 DocumentEnd（DOM 就绪即可操作）；需要抢在页面脚本前的
钩子（如 visibilityState 覆写）由清单 `hooks.early` 提供，单独以 DocumentStart 注入。

**生命周期与竞态（v2 补）**
- **每文档一份引擎**：WKUserScript 随导航提交作用于新文档；DocumentStart→End 之间
  发生重定向时，旧文档的 End 注入不会执行，新文档经 decidePolicy 重建获得全新注入。
  引擎状态**不跨文档继承**（每文档冷启动），跨文档需要保留的只有 once 守卫（见 §5.5）。
- **装配包装**：桥接层注入源码 = `engine.js bundle` + `LB.boot((function(){ "use strict";
  <清单 body> })())`。清单 body 的顶层 `return` 由此包装合法化；**不**用 new Function
  （CSP 可能禁 eval 族；IIFE 包装是普通源码注入）。
- **校验与报错路径**：native 存储层加载时校验头部（缺 `@match`/规则解析空 → 拒绝入库，
  eprintln 明示）；引擎 boot 时校验 body（抛语法错/返回非对象/缺 locators/steps →
  trace 一条 `ManifestInvalid` 后**引擎静默不跑**，不抛死页面、不影响其它清单）。
- **SPA 同域路由**（pushState/replaceState/popstate/hashchange）：引擎监听（包装 history
  方法+事件），路由变化时**取消在飞 wait、重置 loop 相位、定位器不缓存按需重解析**；
  once 守卫保留（sessionStorage 域）；trace 记 `note:"route-change"`。origin 变化则自停。
- **急停顺序**：native `stop()` = ① 对所有匹配标签 eval 置 `__lbAutoStop=true`（先到）；
  ② `remove_all`（后到，保证后续新文档无引擎）。引擎在**每拍开头与每次 act 前置校验**
  都检查标志 → `PolicyDenied`。正在加载的 frame：停后新文档无注入；停前已注入的文档
  靠标志自停。二者顺序不可颠倒（先 remove 后 flag 会漏掉在飞文档）。

### 5.2 引擎内部层（engine.js 命名空间 API sketch）

**时钟域与页面状态域分离（v2 补，评审要点 1）**
- `LB.clock` **只负责引擎节奏**：拍调度、wait 超时、cooldown/minActInterval 计时、
  trace 的 `tMs`/`durMs`。统一取 `LB.clock.now()`，**不混用** Date.now/performance.now。
- **页面状态永远实时读 DOM**（video.ended/currentTime、元素可见性），绝不由时钟推算。
  原子 act 的前置校验与 wait 谓词都在执行瞬间读真实 DOM。
- **复刻页推进协议**：shim 时钟只推进引擎节奏；页面状态由测试**显式驱动**（如置
  `__ended=true`、移除弹窗节点）。断言顺序固定为「先置页面状态 → 再走引擎拍」，
  禁止「跳时钟 3000ms 并假定视频已播完」这类假阴性写法；`wait ms` 在测试里由 shim
  到期回调满足，`videoEnded` 谓词读桩的实时状态。

```js
LB.clock   = { now(), setTimeout(fn,ms), setInterval(fn,ms), clear(id) }  // 可被 shim 替换
LB.locator = {
  // spec: {css?, text?, role?, frame?, fallback?: [spec…≤3], pierce?: false(S3)}
  resolve(spec) -> {el, frameDoc, via} | throws LocatorMiss/FrameGone
  snapshot(specs) -> {key: {found, visible, text, rect, videoState?}}   // 仅决策/trace 用
}
LB.ops = {
  // 原子：同一次执行内 定位→前置校验(可见/可交互)→动作→后置断言；失败抛 ActFailed
  act(spec, action /*click|type|select|check*/, payload?) -> {ok, via, ms}
  wait(predicate /*fn(snapshot)->bool | spec 出现/消失 | videoEnded*/, timeoutMs) -> ok | WaitTimeout
  ls: { get(k), set(k,v), all() }        // 走真实 localStorage（持久化由 native 三档策略负责）
  frame(spec) -> 切换当前 frame 作用域（同源链；跨域抛 FrameGone）
}
LB.flow = {
  run(manifest)   // 步骤表执行器：step = {do: wait|act|ls|hook|loop|branch, …, retry?, once?, cooldownMs?}
  stop()          // 急停：置标志，当前拍结束后不再调度
}
LB.trace(entry)   // {tMs, step, action, locatorVia, durMs, error?, note?} → postMessage 回 native
LB._debug()       // 当前 runner 状态快照（stack/retry/wait/now/video），自检与 S2 trace UI 用
```

**错误分类（定死，trace 与重试决策共用）**
`LocatorMiss`（含 fallback 全失败，附各 fallback 结果）/ `WaitTimeout` /
`FrameGone`（frame 消失或跨域）/ `PolicyDenied`（作用域/频率/急停）/ `ActFailed`（后置断言失败）/
`ManifestInvalid`（清单 body 校验失败，引擎不跑）/ `HookFailed`（hooks 抛异常）/
`EngineFault`（引擎自身缺陷兜底：trace 后自停，不拖死页面拍）。

**重试优先级（v2 补）**：`step.retry` 显式值**覆盖**分类默认（`step.retry ?? 分类默认`）；
`retry: 0` = 不重试（shawcoder `playIfPaused` 即此）。分类默认：LocatorMiss→fallback 链内
换候选（≤3，不算 retry 预算）后按预算重试；WaitTimeout→默认 2；ActFailed→默认 1；
HookFailed→默认 1；FrameGone/PolicyDenied/ManifestInvalid→不重试。
**hooks 异常兜底**：hook 调用包 try/catch → `HookFailed` 进 trace 并按上表重试；
单步失败不杀死引擎拍；每拍外层另有 try/catch → `EngineFault` 自停（v2 补，评审要点 3）。

**frame 作用域**：`frame: "top"`（默认）或 iframe css 选择器链（如 `["#course_frame"]`），
沿 `contentDocument` 同源下行；shawcoder 的「父页 ✖」用 `frame:"top"`、视频用
`frame:["#course_frame"]`。**跨域 iframe 不可自动化**（N2），resolve 抛 FrameGone。

**快照边界**：snapshot 只供 flow 决策与 trace；**一切执行走 ops.act 的原子闭环**，
消除「快照→执行」时间差（评审要点）。

### 5.3 清单格式（automation/<id>.js）

头部沿用脚本元数据风格；body 为 `return { … }` 的对象字面量（函数钩子一等公民）：

```js
// ==Automation==
// @name shawcoder 挂机完成
// @match *.shawcoder.xyz
// @enabled true
// @version 1
// ==/Automation==
return {
  params: { tickMs: 1000, waitTimeoutMs: 8000, retry: 2, minActIntervalMs: 500 },
  locators: {
    video:    { css: "#my-video", frame: ["#course_frame"] },
    close:    { css: "#btnexit", frame: "top" },
    question: { css: ".question", frame: ["#course_frame"] },
    qtitle:   { css: ".question p", frame: ["#course_frame"] },
    submit:   { css: ".question button.btn", frame: ["#course_frame"] },
    layerOk:  { css: ".layui-layer-btn0", frame: ["#course_frame"],
                fallback: [{ css: ".layui-layer-btn0", frame: "top" }] },
  },
  hooks: {
    // 复杂逻辑写 JS：答案提取（数据来自页面自身 localStorage，N1 不伪造）
    answerFor(title) {
      const list = JSON.parse(localStorage.getItem("courseQuestion") || "[]");
      const it = list.find(x => x.ifan != 1 && x.qtitle && title.includes(x.qtitle.trim()));
      return it ? it.qan : null;
    },
  },
  steps: [
    { do: "loop", every: "tickMs", body: [
      { do: "branch", if: { present: "question" }, then: [
        { do: "hook", call: "answerFor", args: [{ snapshotText: "qtitle" }], into: "ans" },
        { do: "act", target: { css: "input[name=subject][value=\"{ans}\"]", frame: ["#course_frame"] }, action: "check" },
        { do: "act", target: "submit", action: "click" },
      ]},
      { do: "branch", if: { present: "layerOk" }, then: [
        { do: "act", target: "layerOk", action: "click" },
      ]},
      { do: "act", target: "video", action: "playIfPaused", retry: 0 },
      { do: "branch", if: { videoEnded: "video" }, then: [
        { do: "wait", ms: 3000 },                 // 等播放器自身 finished 上报
        { do: "act", target: "close", action: "click", once: "course-close" },
      ]},
    ]},
  ],
};
```

**target 解析与插值（v2.1 补，评审对齐）**：flow 执行 act 时，`target` 为字符串则按
`manifest.locators[key]` 解析；为对象则按内联定位器处理。内联对象的 `css`/`text`
支持 `{var}` 占位插值（取自 hooks 写入的 `ctx`，如 `input[name=subject][value="{ans}"]`）；
`valueFrom` 取 `ctx[key]` 作为 type/check 的 payload。

配置/代码边界：**配置**=匹配/定位器/fallback/参数/步骤表；**代码**=hooks 与
`if` 谓词函数（可选）。步骤表只保留顺序/loop/branch/wait/act/hook 六种节点，
**固定语义、不做表达式引擎**（N3；v2 采纳评审落地建议）；更复杂的控制流写
`hooks.custom(flowApi)` 整体接管。

**运行环境与校验（v2 补，评审要点 3）**：body 由桥接层 IIFE 包装后交 `LB.boot`
（§5.1）；boot 校验返回值为对象且含 `locators`(对象)/`steps`(数组)，否则 trace
`ManifestInvalid` 并静默不跑；hooks 运行期异常归 `HookFailed`（§5.2），不拍死引擎。
清单文件外部误改（语法错/缺字段）走同一路径，trace 可查、不影响其它清单与用户脚本。

### 5.4 trace entry schema（v2 改名消歧）

| 字段 | 含义 |
|---|---|
| `tMs` |  entry 产生时刻（引擎时钟域，`LB.clock.now()`） |
| `durMs` | 本步耗时（引擎时钟域差值） |
| `origin` / `manifest` / `version` | 作用域与清单版（引擎版常量另入 `engine` 字段） |
| `step` | 步骤路径串（如 `loop[0].branch[1].act`） |
| `action` | 动作名 |
| `locatorVia` | 命中 fallback 序号（0=主候选） |
| `error` | 错误分类（§5.2），无错省略 |
| `note` | 备注（如 `route-change`） |

native 环缓每 origin 200 条；S1 提供 `debug_trace()` 查询；S2 接抽屉 UI（按错误分类过滤）。

### 5.5 策略与守卫（引擎原语，第一切片就有）

- **作用域**：只注入 `@match` 命中 origin（复用白名单匹配器）；引擎每拍复核
  `location.origin` 仍匹配，否则自停（防导航后残留）。
- **频率**：`minActIntervalMs` 全局限速；`cooldownMs` 单步冷却。
- **幂等**：`once: key` 存 **sessionStorage**（键 `__lbOnce_<manifestId>_<key>`）——
  同标签内跨 SPA 路由/刷新保留、关标签即清；跨文档冷启动不丢守卫（v2 补）。
  shawcoder 关页守卫即此。
- **急停**：native `stop()` 顺序 = ① 对所有匹配标签 eval 置 `__lbAutoStop=true`；
  ② remove_all（与 §5.1 一致，先标志后移除，不漏在飞文档）。引擎每拍开头与每次
  act 前置校验都检查标志 → `PolicyDenied`。设置/抽屉提供总开关（S2 UI，S1 经 debug/接口）。
- **红线**：引擎 API 面只有真实 DOM 操作/等待/localStorage；**不存在**修改计时、
  伪造心跳/进度的能力（N1 由能力面缺失保证，不靠自觉）。

### 5.6 状态与持久化复用

`LB.ops.ls` 走真实 localStorage；其落盘/恢复/清理完全复用已落地的三档持久化
（白名单一律存/黑名单一律不存/常规域跟开关），**不新建存储**。清单文件明文存
`automation/`（同 scripts/ 待遇，可外部编辑）；清单启停状态写头部 `@enabled`。

## 6. 平台映射

| 能力 | mac (S1) | win (S2) | test (S1) |
|---|---|---|---|
| inject | WKUserScript（导航前重建） | AddScriptToExecuteOnDocumentCreatedAsync | 真 WKWebView 离屏 + 同 mac 路径 |
| eval | evaluateJavaScript_completionHandler | ExecuteScriptAsync | 同 mac |
| 消息回传 | WKScriptMessageHandler `lbAutoMsg` | WebMessageReceived | 同 mac |
| 时钟 | 真实 Date/timer | 同 | shim 替换 LB.clock（手动逐拍） |

离屏 WebKit 挂起 DOM timer 为实测结论：test 桥接**必须**用时钟 shim 驱动引擎拍，
不依赖真实定时器（沿用 shawcoder_selftest 的 shim 模式并泛化）。

## 7. 测试设计

- **复刻页 harness 泛化**：`examples/automation_selftest.rs` 内置可配置复刻页
  （外层按钮 + 同源 iframe + 弹窗题 + layer + video 桩），由清单驱动而非硬编码断言路径。
- **S1 验收断言**：
  1 清单匹配注入/不匹配不注入/`@enabled false` 不注入；
  2 原子 act：元素被遮挡/消失时抛 ActFailed/LocatorMiss 且 trace 记录分类；
  3 fallback 链命中第二候选且 trace.locatorVia=1；超 3 条候选被存储层拒绝；
  4 wait 谓词超时→WaitTimeout→按 retry 重试→预算尽中止；
  5 once 守卫：播完关页只点一次（跨拍）；cooldown 限速生效；
  6 frame 作用域：父页 ✖ 与 iframe 视频各命中；跨域 iframe→FrameGone；
  7 急停：stop 后引擎不再产生 act；导航离开匹配域引擎自停；
  8 trace 环缓上限与全量错误分类（8 类）齐全；时钟 shim 下全链路确定性（无真实 sleep 依赖）；
  9 shawcoder 清单在复刻页跑通「答题→关提示→续播→播完关页」且与旧 1.js 行为等价。
- **回归**：scripts_selftest / shawcoder_script_selftest / persist_selftest /
  memory_disk_selftest 保持绿；三目标（bin debug/release/examples）零警告。
- 负载纪律：cargo -j4 + nice、串行、只跑受影响自检（既有约定）。

## 8. 切片计划与提交粒度

**S1（最小闭环，v2 修订后实施）**
bridge trait + mac 实现；engine.js（clock/locator/ops/flow/trace）；automation.rs
（存储/匹配/策略/环缓）；shawcoder 清单迁移；automation_selftest；CHANGELOG。
提交粒度：① lite-core 存储+trait+单测；② engine.js+mac bridge+注入接线；
③ 清单迁移+自检+回归。每提交可独立验证。
**S1 纪律（v2 采纳评审落地建议）**：六节点固定语义够跑复刻页核心场景与 shawcoder
等价行为即可，复杂逻辑一律 hooks；**自检早期即含故障注入**——元素缺失/遮挡/超时/
frame 丢失/急停五种故障模式断言 trace 归因正确（§7 断言 2/4/6/7 对应），先于功能扩面。
**S2**：创作层（§11）——S2a：统一管理抽屉 + trace UI + 模板向导 + 总开关/试运行；
S2b：录制器；win bridge 与 S2 并行择期。
**S3**：Shadow DOM 穿刺、网络静默谓词、fallback 诊断 UI、跨域 frame 消息桥（若需要）。

## 9. 迁移与兼容

- 现有用户脚本（scripts/ + 脚本抽屉）**原样保留**为逃生舱与钩子兜底；不强制迁移。
- shawcoder：S1 产出 `automation/1.js` 清单；验证等价后旧 `scripts/1.js` 置
  `@enabled false`（保留一版供对照），用户确认后删除。
- 清单 `@version` 递增；引擎 bundle 版本常量入 trace，便于「引擎版×清单版」定位问题。

## 10. 风险与边界

- 引擎 JS 缺陷面覆盖所有匹配站点 → 作用域复核+急停+复刻页回归+版本化（§5.5/§7/§9）。
- 快照时间差 → 原子 check-and-act 根除（§5.2）；快照仅决策/trace。
- DSL 退化 → 步骤表六节点封顶 + hooks 一等公民（§5.3）。
- 排查心智 → 全量错误分类（8 类）+ trace.locatorVia + fallback≤3（§5.2/§5.4）。
- **服务端计时/风控不变**：架构只解决复用/移植/可维护/可测试（N1/N2）。
- 跨域 iframe、Shadow DOM 为已知能力边界，显式报错而非静默失败（S3 再扩）。
## 11. 创作与易用性层（S2 设计，v2.2）

定位：shawcoder 的「播放+关页」只是自动化的一种应用。**系统 = 引擎（S1 已落地）
+ 类型参数化 + 创作 UX**。本层解决「支持多种类型脚本」与「用户易于创建」。

### 11.1 脚本类型 = 引擎原语的参数化（不新增引擎能力）

| 类型 | 用户语义 | 生成的原语组合 |
|---|---|---|
| clicker 点击器 | 自动点按钮/链接（文字或选择器） | loop + act click |
| waiter 等待执行 | 元素出现/消失后执行动作 | wait 谓词 + act |
| player 播放保活 | 媒体自动播、暂停即续 | loop + playIfPaused |
| form 表单填写 | 填框/勾选/下拉 | act type/check + ctx |
| chain 流程串联 | 多步等→点→等→点 | steps + branch |
| reader 数据读取 | 读页面/localStorage（可导出） | ls 原语 + hook |
| custom 站点定制 | 复杂分支/动态计算 | hooks（JS 一等公民） |

类型只决定**向导表单字段与清单模板**；落地文件都是普通清单，可互相转换、可手改。

### 11.2 三条创建路径（按用户水平，表达能力递增）

**R1 录制器（主力，零代码）**
- 流程：统一抽屉「录制」→ 当前标签注入 recorder → 悬停高亮、点击捕获 →
  动作小菜单（点击/等待/播放/填写/勾一次性）→ 步骤可视化累积 → 保存清单。
- **定位器捕获算法**（确定性，可单测）：候选优先级 id > data-* > 稳定 class >
  文本（≤40 字）> 结构路径 nth-of-type；主候选 + fallback≤3；frame 记录 iframe
  选择器链（同源可解析才允许捕获，跨域提示不可自动化）。
- **捕获即校验**：capture 时用 `LB.locator.resolve` 现场解析候选，命中才入列；
  命中多候选时选最特异者；一个候选都不稳（仅结构路径）时明示「此定位器较脆弱」。
- **回传协议**：复用 `lbAutoMsg` 通道，`ch:"record"`，payload = {locator, frame,
  text, rect, origin}；native 累积为步骤草稿；结束录制→写 automation/<id>.js。
- 默认安全：作用域默认当前 origin；关页类动作默认带 once；录制器不参与自动执行。

**R2 模板向导（次力，填表单）**
- 选类型 → 类型对应字段表单（域名/按钮文字/等待毫秒/once 开关/冷却）→
  生成清单并写盘。向导与录制器共用同一份模板定义（单一来源，不落两套）。

**R3 原始 JS / 清单文件（高手）**
- 现有用户脚本与明文清单原样保留；录制器/向导产物可一键转 JS 钩子继续改，
  不发生「向导能做而文件不能改」的表达力断层。

### 11.3 统一管理抽屉（S2a）

- 清单与裸脚本**同列表**：名称、类型徽标、匹配域、启用开关、最后运行状态；
  当前站点「为此站新建」入口（预填 origin）。
- **试运行**：当前页跑一遍所选脚本，抽屉内显示每步 trace（动作/命中定位器/耗时/
  错误分类），确认行为再保存/启用；试运行不写 once 持久标记（沙盒语义）。
- **trace 面板**：按 origin/清单/错误分类过滤；错误五类运行故障与三类校验故障
  分色（全量 8 类）。
- **急停/总开关**常驻抽屉顶栏（调 §5.5 stop/resume）。
- **导入导出**：清单即明文文件，支持选择文件导入/导出分享；版本号冲突提示。

### 11.4 S2 验收断言（新增自检）

- 向导：各类型表单→生成清单字段正确（模板单一来源）；once/冷却参数落盘。
- 录制器：合成点击捕获 id/文本/结构路径优先级正确；fallback≤3；跨域 frame 拒绝捕获；
  捕获校验不命中时拒绝入列并提示；frame 链跨 iframe 正确。
- 试运行：复刻页上「录制→试运行→trace 显示→保存→正式启用」全链路；
  试运行不写 once 标记；正式启用后行为与 S1 清单一致。
- 管理：启停即时重建注入；急停/恢复与 S1 语义一致；导入导出往返一致。
- 回归：automation_selftest / scripts_selftest / persist_selftest 保持绿；三目标零警告。

### 11.5 切片顺序建议

S2a（抽屉+向导+trace UI+试运行）先行：不需要新注入机制，复用现有 bridge，
即可让「非程序员填表单创作」跑通；S2b 录制器随后（注入 recorder + 捕获协议，
交互细节最多）。win bridge 与 S2 并行择期，不影响创作层设计。
