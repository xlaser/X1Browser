# X1Browser 统一入口 start.sh 设计（菜单 + Developer ID 签名公证发布）

日期：2026-12-02
状态：已确认（用户批准推进实施）

## 背景与目标

现状：macOS 上的操作分散在 `platform/macos/run-macos.sh`（启动）和 `platform/macos/make-app.sh`（打包）两个脚本里，测试要手敲 `cargo test`，发布则完全没有流程——`make-app.sh` 只做 ad-hoc 签名，发给别人会被 Gatekeeper 拦。用户需要记住多条命令。

目标：项目根目录提供一个入口 `./start.sh`，用菜单覆盖日常操作——运行、构建、测试、签名公证发布、清理。用户只需记住这一个命令。

非目标（本版不做）：

- Linux / Windows 菜单（非 macOS 上提示后退出）
- DMG、x86_64 通用包
- 上传 GitHub Release、自动打 git tag
- 清理用户数据（设置、收藏）
- CI 集成

## 关键决策

1. **`start.sh` 只是菜单外壳**：负责展示菜单、解析参数、转发给现有脚本，自身不含构建或发布逻辑。菜单轻，发布流程可以单独重跑。
2. **发布流程独立成 `platform/macos/release.sh`**：与 `run-macos.sh`、`make-app.sh` 并列，沿用“平台脚本放在 `platform/<os>/`”的现有布局。
3. **发布做到 Developer ID 签名 + Apple 公证 + 装订 + zip 为止**，产物是本地 zip，不上传。用户的钥匙串里已有 Developer ID Application 证书，正式分发必须公证才能让别人双击即开。
4. **仅 macOS，兼容系统自带 bash 3.2，不引入新工具**：与现有脚本同风格（`set -euo pipefail`、`${var}` 写法、`▸` `✅` `⚠` 提示符）。
5. **版本号单一来源是 `crates/shell-macos/Cargo.toml`**：`make-app.sh` 里写死的 `0.2.0` 改为读同一处，zip 文件名也用它。
6. **发布在暂存目录进行**：把 `.app` 复制到 `target/release-macos/` 再签名、公证，不动用户日常运行的 `target/bundle/X1Browser.app`。
7. **发布包含冒烟启动**：hardened runtime 是新引入的，而提交 `566b810` 曾因签名问题导致 release 版启动崩溃，所以签名后必须实际启动一次确认。
8. **可测试性靠 `--dry-run`**：每个动作都能只打印将执行的命令而不真做；真实公证会上传到 Apple，留作人工验收。

## 文件变更清单

| 文件 | 动作 | 说明 |
|---|---|---|
| `start.sh` | 新增 | 菜单入口，约 150 行 |
| `platform/macos/release.sh` | 新增 | 签名 + 公证 + 装订 + zip |
| `platform/macos/make-app.sh` | 修改 | 版本号改读 `Cargo.toml`，其余不变 |
| `tests/start-sh.test.sh` | 新增 | `start.sh` 的 dry-run 测试，不联网、不编译 |
| `README.md` | 修改 | macOS 章节以 `./start.sh` 为入口，新增“发布”小节 |

CEF 时代的旧脚本（`build-cef.sh`、`dl-chromium-src.sh`、`fetch-platform-deps.py`）不动，也不进菜单：macOS 壳已改用 WebKit。

## start.sh 设计

### 菜单

```
X1Browser 0.2.0（main · e5bab9a）

  1) 运行                 自动按需打包，然后打开
  2) 运行（调试版）       前台运行，终端里看日志，Ctrl+C 退出
  3) 构建                 release 打包出 X1Browser.app
  4) 测试                 lite-core 单元测试
  5) 签名打包发布         Developer ID 签名 + 公证 + zip
  6) 清理
  0) 退出

请选择：
```

标题行：版本号读 `Cargo.toml`；分支与短提交号取自 `git rev-parse`，不在 git 仓库里时省略括号部分。

### 菜单项与命令的对应

| 菜单项 | 直接参数 | 实际执行 |
|---|---|---|
| 1 运行 | `run` | `platform/macos/run-macos.sh` |
| 2 运行（调试版） | `run-debug` | `platform/macos/run-macos.sh --debug --console` |
| 3 构建 | `build` | `platform/macos/make-app.sh release` |
| 4 测试 | `test` | `cargo test -p lite-core -- --test-threads=1` |
| 5 签名打包发布 | `release` | `platform/macos/release.sh` |
| 6 清理 | `clean` | `start.sh` 内置的清理流程（见“清理设计”） |
| 0 退出 | — | 退出 |

菜单不接受传网址等额外参数；需要时直接用 `run-macos.sh`。

### 交互流程

- **菜单模式**（不带参数启动）：读入选择 → 执行 → 显示成功或失败及退出码 → 提示按回车 → 重新显示菜单。输入 `0`、Ctrl+C 或 Ctrl+D 退出。不清屏，上一步的输出保留在终端里。
- 输入不在菜单内的内容：提示“没有这一项”，重新显示菜单。
- **直接模式**（`./start.sh <动作>`）：执行一项后退出，退出码透传。`--dry-run` 可以放在动作前或后。不带动作而带 `--dry-run` 时进入菜单，菜单里每一项都按 dry-run 执行。
- 不带参数 → 菜单；`-h` / `--help` → 用法说明，退出码 0；无法识别的参数 → 用法说明写到标准错误，退出码 1。
- 退出码只对直接模式有约定（透传）；菜单模式是给人用的，退出码不作约定。

### `--dry-run`

每一项都支持：打印“将执行：”加完整命令行（用 `printf %q` 转义），不执行。清理的 dry-run 只列出候选，不询问、不删除。这是测试的挂载点。

### 健壮性与风格

- 项目根目录由脚本自身位置推算（`${BASH_SOURCE[0]}`），从任意工作目录调用都能工作；执行前 `cd` 到项目根。
- 非 macOS：打印“Linux 请用 platform/linux/run.sh”后退出码 1。实现时不为这一点加测试开关。
- 某一项失败不影响回到菜单再试。
- `#!/usr/bin/env bash`、`set -euo pipefail`、兼容 bash 3.2（不展开空数组）、变量写成 `${var}`。

## release.sh 设计

### 流程

```
前置检查 → 构建打包 → 复制到暂存区 → Developer ID 签名 → 压缩
        → 提交 Apple 公证 → 装订 → 本地校验 → 冒烟启动 → 最终 zip
```

### 前置检查

缺任何一项就停下，打印缺什么和怎么补。

- **Xcode 命令行工具**：`xcrun --find notarytool` 能成功。
- **Developer ID Application 证书**：`security find-identity -v -p codesigning` 的输出里筛选含 `Developer ID Application:` 的有效证书。只有一张直接用；多张则列出序号让用户选，或用 `--identity` 指定；标准输入不是终端且未指定时报错。
- **公证凭据**：Apple 公证需要 App Store Connect API Key 或 Apple ID 的应用专用密码。凭据存在登录钥匙串里，配置名 `x1browser-notary`。
  - 检测是否已配置：查询登录钥匙串中 notarytool 的凭据项（服务名 `com.apple.gke.notary.tool`，账户名 `x1browser-notary`）。实现时先在本机核实这一存储方式；若与实际不符，改为用 `xcrun notarytool history --keychain-profile x1browser-notary` 探测。
  - `--no-notarize` 不需要凭据，跳过本项。`--dry-run` 下未配置只提示“尚未配置公证凭据”，不算错误。
  - 其余情况未配置时进入引导；标准输入不是终端时无法引导，直接报错并给出配置命令。引导的两种方式：
    - 方式 A（默认）：依次询问 Apple ID、Team ID，然后由 notarytool 自己提示输入应用专用密码。Team ID 从所选证书名末尾括号里的 10 位代码预填。脚本不接收、不保存密码，命令行里也不出现密码。
    - 方式 B：依次询问 `.p8` 文件路径、Key ID、Issuer ID。
    - 两种方式都执行 `xcrun notarytool store-credentials x1browser-notary …`，再用 `xcrun notarytool history --keychain-profile x1browser-notary` 验证能连通。
- **版本号**：`sed -nE 's/^version *= *"([^"]+)"/\1/p' crates/shell-macos/Cargo.toml` 的第一行，为空则报错退出。

### 构建与暂存

- `platform/macos/make-app.sh release`。加了 `--skip-build` 时跳过，此时要求 `target/bundle/X1Browser.app` 已存在，否则报错。
- 清空并重建 `target/release-macos/`，把 `.app` 复制进去。暂存目录每次从零开始，不会留下半新半旧的东西。

### 签名

```
codesign --force --sign "${IDENTITY}" --options runtime --timestamp --verbose=2 "${STAGE}/X1Browser.app"
codesign --verify --strict --verbose=2 "${STAGE}/X1Browser.app"
```

hardened runtime（`--options runtime`）是公证的硬性要求。暂不添加 entitlements；冒烟启动暴露出问题再按需加。

### 公证（`--no-notarize` 时跳过本步与装订）

1. 把签好的 app 压成 zip（notarytool 只接受 zip / dmg / pkg）：`ditto -c -k --keepParent`。
2. `xcrun notarytool submit <zip> --keychain-profile x1browser-notary --wait`。通常几分钟，期间打印“已提交，等待 Apple…”。
3. 状态为 `Accepted` 才继续。其他状态：用返回的提交 ID 执行 `xcrun notarytool log <id> --keychain-profile …`，把日志保存到 `target/release-macos/notary-log.json`，打印前若干行作为原因摘要，然后以非 0 退出。
4. 网络中断或超时：报错退出，提示可用 `--skip-build` 重试。

### 装订与本地校验

```
xcrun stapler staple "${STAGE}/X1Browser.app"
xcrun stapler validate "${STAGE}/X1Browser.app"
codesign --verify --strict --verbose=2 "${STAGE}/X1Browser.app"
spctl -a -t exec -vv "${STAGE}/X1Browser.app"
```

`spctl` 的输出必须包含 `accepted` 且来源为 `Notarized Developer ID`。加了 `--no-notarize` 时来源会是 `Developer ID`，属预期，只要求 `accepted`。

### 冒烟启动

1. `open -n "${STAGE}/X1Browser.app"`，强制新开一个实例。
2. 等 3 秒，用 `pgrep -f "<暂存 app 的完整路径>/Contents/MacOS/x1-browser-macos"` 查找进程。找不到即失败，提示可能是 hardened runtime 导致启动即退，建议从终端直接运行二进制查看输出。
3. 找到则对该 PID 执行 `kill`，只关这一个实例。按路径匹配，不影响正在运行的日常版本。

### 最终产物

- 用装订后的 app 重新压缩：`ditto -c -k --keepParent` → `target/release-macos/X1Browser-<版本>-macos-arm64.zip`（覆盖公证时用的同名 zip）。
- 打印路径、体积（`du -sh`）、SHA-256（`shasum -a 256`），然后 `open -R` 在 Finder 里定位到 zip。

### 参数

| 参数 | 作用 |
|---|---|
| `--skip-build` | 不重新构建打包，复用已有的 `target/bundle/X1Browser.app` |
| `--identity "<证书名>"` | 指定签名证书，跳过自动查找与选择 |
| `--no-notarize` | 签名、本地校验、冒烟启动、打 zip，跳过公证与装订。用于不上传就能验证签名这一段 |
| `--dry-run` | 只打印将执行的命令，不构建、不签名、不联网。多张证书且未指定时列出候选并标注“正式运行时选择” |
| `-h` / `--help` | 用法说明 |

参数可以组合；无法识别的参数报错退出。

### 失败处理与凭据安全

- 任何一步失败立即停止，并指出是哪一步（每步开始前打印 `▸ 步骤名`）。
- 凭据只存在于 macOS 钥匙串，由 notarytool 读写；脚本任何输出、日志、`--dry-run` 结果里都不出现密码或密钥内容。
- `set -euo pipefail`；`trap` 打印失败提示。
- `--dry-run` 不触碰暂存目录，不删除任何东西。

## 清理设计

```
可以清理的内容（当前占用）：
  1) 打包产物        target/bundle/           12M     X1Browser.app
  2) 发布暂存        target/release-macos/    8.0M    zip、公证日志
  3) 全部构建缓存    target/                  1.2G    下次构建全量重编
  0) 取消
```

- 候选固定为这三处，只列出实际存在的；体积用 `du -sh`。
- 路径由 `start.sh` 自身位置推算，全部位于项目的 `target/` 下；不接受外部传入的路径。
- 选中后二次确认（y/N），先打印将删除的完整路径。选 3 时额外提示下次构建会全量重编。
- `rm -rf` 的目标只会是上面三个由脚本算出的字面路径之一；删除前再次确认路径存在且位于 `target/` 之下。
- 不碰：`~/Library/Application Support/X1Browser/`（设置与收藏）、`cef/`、`vendor/`、截图与日志。
- `--dry-run`：只列出候选，不询问、不删除。
- 没有任何可清理的内容时提示“没有需要清理的内容”。

## 测试策略

原则：先写测试，再写实现。

**`tests/start-sh.test.sh`**（新增，不联网、不编译，用 `bash tests/start-sh.test.sh` 运行）：

- 菜单 1–5 项各自转发到正确的命令和参数（通过 `--dry-run` 断言输出）。
- 直接参数模式与菜单等价（`./start.sh build --dry-run` 与菜单选 3 的 dry-run 输出一致）。
- 清理的 dry-run 只列出不删除，执行前后 `target/` 内容不变。
- 直接模式退出码透传：把一个返回 3 的假 `cargo` 放到 `PATH` 最前面，`./start.sh test` 的退出码为 3。
- 无法识别的参数退出码为 1；`-h` 退出码为 0。
- 非菜单输入得到提示后可继续选择。

**其他检查**：

- `bash -n` 检查两个新脚本和改动后的 `make-app.sh`；本机有 `shellcheck` 时也跑，没有则跳过。
- `make-app.sh` 改动后，构建并检查 `target/bundle/X1Browser.app/Contents/Info.plist` 里的 `CFBundleShortVersionString` 与 `Cargo.toml` 的版本一致。
- `release.sh --dry-run`：核对打印的命令序列——证书名、zip 文件名、公证配置名 `x1browser-notary`。
- `release.sh --no-notarize`：在本机真实走一遍签名、校验、冒烟启动、打 zip，不上传。实现阶段以此为验证终点。

**人工验收**：真实公证会把应用上传到 Apple，无法自动测试。最后由用户亲自运行一次 `./start.sh release`，确认产物在另一台未安装开发环境的 Mac 上双击可开。

## 文档改动

- README 的“构建与运行 › macOS”改为以 `./start.sh` 为入口，一句话介绍菜单；`run-macos.sh`、`make-app.sh` 的直接用法保留为进阶说明。
- 新增“发布”小节：公证凭据的两种配置方式、`./start.sh release` 的流程、产物位置、`--skip-build` 与 `--no-notarize` 的用途。
