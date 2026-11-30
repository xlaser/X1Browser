# X1Browser 跨平台重构实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将 X1Browser 重构为 Cargo workspace 跨平台结构（Linux 壳保留、macOS Apple Silicon 壳新建、Windows 预留），并在本机跑通 macOS 版核心浏览体验。

**Architecture:** 平台无关核心 lite-core（收藏/设置/URL/路径/缓存）+ 各平台原生壳。macOS 壳 = AppKit（objc2）+ CEF 156 原生窗口模式（每标签一个 CEF 子 NSView，GPU 加速）；Linux 壳 = 现有 GTK+OSR 机械迁移。macOS 运行/打包走 cef-rs 官方 bundle-cef-app 工作流（主二进制 + helper 二进制 + .app）。

**Tech Stack:** Rust 1.96、cef-rs 156.3.0+156.0.15（vendored）、objc2 0.6 / objc2-app-kit 0.3 / objc2-foundation 0.3、GTK 0.18（仅 Linux）、cmake+Ninja（CEF wrapper 构建）。

**Spec:** `docs/superpowers/specs/2026-11-30-cross-platform-restructure-design.md`

## Global Constraints

- 设计文档为唯一需求来源；macOS 首版范围 = 多标签 + 地址栏 + 前进/后退/刷新 + 收藏夹 + 下载 + 设置 + Cmd 快捷键 + 隐私缓存（临时目录退出清理）+ GPU/WebGL 验证。弹性 tab 宽度、拖拽重排、配额 LRU 驱逐、右键菜单打磨**不在本期**。
- Linux 壳（shell-linux）行为零改动：迁移必须机械（文件移动 + 导入路径调整），依赖版本不变（gtk/gdkx11/glib 0.18、url 2）。Linux 编译无法在本机验证——以 diff 人工复核 + lite-core 测试为准。
- vendored `vendor/cef-rs` 是独立 workspace，**不注册为成员**，仅 path 依赖；不修改其代码。
- CEF 版本固定 156.0.15（cef-rs 156.3.0+156.0.15 自动对应）；macOS 架构 macosarm64。
- macOS 壳依赖按 `cfg(target_os = "macos")` 门控，非 macOS 平台编译为空壳 + stub main；shell-linux 同理（GTK 依赖仅 linux target）。
- 收藏/设置存储格式与 Linux 完全一致（LBMK1:/LSET1: 前缀，XOR+base64，OBF_KEY 不变）。
- commit 信息用中文，每个 Task 结束提交一次。
- objc2-app-kit 按类型名启用 feature（如 NSButton → "NSButton"）；编译报 feature 缺失时按报错追加，不整包启用。
- 隐私模式 macOS 实现 = `$TMPDIR/X1Browser-cef-<pid>` 每次启动唯一目录，正常退出删除；disk 模式 = `~/Library/Caches/X1Browser-cef`。
- macOS 数据目录 = `~/Library/Application Support/X1Browser/`；Linux 保持 `~/.config/X1Browser/`（含旧目录 x1-browser 迁移逻辑）。

## 文件结构总览

```
Cargo.toml                          # 虚拟 workspace（Task 1）
crates/lite-core/                   # Task 2
  src/lib.rs                        # 模块导出
  src/crypto.rs                     # XOR+base64（迁自 bookmarks.rs 1-72,170-188 行）
  src/paths.rs                      # 平台目录抽象
  src/bookmarks.rs                  # 收藏模型+存储（迁自 bookmarks.rs 74-168 行）
  src/prefs.rs                      # 设置模型+存储（迁自 shell.rs 20-145 行）
  src/url.rs                        # URL 判定/起始页（迁自 shell.rs 257-315 行）
  src/cache.rs                      # 缓存驱逐（迁自 main.rs 159-275 行）
crates/shell-linux/                 # Task 1 迁移，Task 2 改导入
  src/{main,shell,bridge}.rs        # 原 src/ 三文件
  src/bookmarks_bar.rs              # 原 bookmarks.rs 的 GTK UI 部分（190-325 行）
crates/shell-macos/                 # Task 3-7
  src/main.rs                       # 入口：LibraryLoader/多进程分流/初始化/主循环
  src/mac.rs                        # LiteApplication + AppDelegate + 主菜单
  src/app.rs                        # wrap_app! + on_context_initialized
  src/shell.rs                      # Shell：窗口/标签管理/导航/收藏栏/状态
  src/tabbar.rs                     # 自绘标签栏 NSView
  src/bridge.rs                     # CEF 回调桥（窗口模式）
  src/settings.rs                   # 设置对话框（Task 6）
  src/bin/helper.rs                 # CEF 子进程入口
  src/bin/bundle.rs                 # 打包入口（build_bundle）
crates/shell-windows/README.md      # 占位（Task 1）
platform/linux/                     # run.sh/make-dist.sh/install-desktop.sh/.desktop/sysroot（Task 1）
platform/macos/                     # run-macos.sh/make-app.sh/resources/mac/（Task 3/7）
cef/                                # 原 cef-downloads 整体改名（Task 1）
assets/x1-browser.svg             # 原根目录 svg（Task 1）
docs/screenshots/                   # 原根目录 33 张 PNG（Task 1）
```

---

### Task 1: workspace 骨架 + 目录整理 + Linux 壳机械迁移

**Files:**
- Create: `Cargo.toml`（覆盖原单 crate 配置）、`crates/shell-linux/Cargo.toml`、`crates/lite-core/Cargo.toml`、`crates/lite-core/src/lib.rs`（空骨架）、`crates/shell-windows/README.md`
- Move: `src/{main,shell,bridge,bookmarks}.rs` → `crates/shell-linux/src/`；`src/bin/mini.rs` → `crates/shell-linux/src/bin/mini.rs`；`run.sh make-dist.sh install-desktop.sh X1Browser.desktop sysroot/` → `platform/linux/`；`cef-downloads/` → `cef/`；`x1-browser.svg` → `assets/`；根目录 `*.png` → `docs/screenshots/`
- Modify: `platform/linux/make-dist.sh`（DIR/CEF/SYSROOT 路径）、`platform/linux/run.sh`（dist 路径）、`.gitignore`

**Interfaces:**
- Produces: workspace 成员 `lite-core`、`shell-linux`、`shell-macos`（后者 Task 3 创建，本任务先不注册）；shell-linux 的 crate 名仍为 `x1-browser`（二进制名不变，Linux 脚本少改）。

- [ ] **Step 1: 目录移动（git mv 跟踪文件，mv 未跟踪大目录）**

```bash
cd /Volumes/Develop/Projects/X1Browser
mkdir -p crates/shell-linux/src/bin crates/lite-core/src crates/shell-windows platform/linux platform/macos assets docs/screenshots
git mv src/main.rs src/shell.rs src/bridge.rs src/bookmarks.rs crates/shell-linux/src/
git mv src/bin/mini.rs crates/shell-linux/src/bin/mini.rs
git mv run.sh make-dist.sh install-desktop.sh X1Browser.desktop platform/linux/
git mv x1-browser.svg assets/
mv sysroot platform/linux/sysroot          # gitignore 未跟踪
mv cef-downloads cef                        # gitignore 未跟踪
mv *.png docs/screenshots/                  # gitignore 未跟踪
rmdir src/bin src 2>/dev/null || true
```

- [ ] **Step 2: 根 Cargo.toml 改为虚拟 workspace**

```toml
[workspace]
resolver = "2"
members = ["crates/lite-core", "crates/shell-linux"]

[profile.release]
opt-level = 2
strip = true
```

- [ ] **Step 3: crates/shell-linux/Cargo.toml（依赖按 linux 门控，版本与原一致）**

```toml
[package]
name = "x1-browser"
version = "0.1.0"
edition = "2021"
description = "极简 Chromium 内核浏览器（CEF 156 / Chromium 156）——Linux 壳（GTK3 + OSR）"

[dependencies]
lite-core = { path = "../lite-core" }
cef = { path = "../../vendor/cef-rs/cef" }
url = "2"

[target.'cfg(target_os = "linux")'.dependencies]
gtk = "0.18"
gdkx11 = "0.18"
glib = "0.18"
```

注意：原 Cargo.toml 的 cef 依赖无 default-features 调整，保持原样（vendor 的 cef 默认 features 含 sandbox/build-util/resources，Linux 原构建即如此）。lite-core 依赖本任务先挂上（Task 2 才真正使用，空骨架可编译）。

- [ ] **Step 4: shell-linux 代码 cfg 门控 + stub**

`crates/shell-linux/src/main.rs` 顶部（第 1 行 //! 注释之后）插入：

```rust
#![cfg(target_os = "linux")]
```

并在文件末尾追加非 Linux 平台的 stub（保证其他平台 cargo build 通过）：

```rust
#[cfg(not(target_os = "linux"))]
fn main() {}
```

注意：`#![cfg(...)]` 作用于整个模块时，文件内其余 item 在非 linux 下全部消失，stub 需放在**独立文件**更稳妥——改用如下方案：main.rs 内容整体移入 `linux_main.rs`，main.rs 改为：

```rust
//! x1-browser —— Linux 壳入口（GTK3 + CEF OSR）
#[cfg(target_os = "linux")]
mod linux_main;

#[cfg(target_os = "linux")]
fn main() {
    linux_main::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}
```

`linux_main.rs` = 原 main.rs 全文，但需把 `mod bookmarks; mod bridge; mod shell;` 改为 crate 根模块声明——因 main.rs 现在是 crate 根，模块声明留在 main.rs：

```rust
//! x1-browser —— Linux 壳（GTK3 + CEF OSR）
#[cfg(target_os = "linux")]
mod bookmarks;
#[cfg(target_os = "linux")]
mod bridge;
#[cfg(target_os = "linux")]
mod shell;
#[cfg(target_os = "linux")]
mod linux_main;

#[cfg(target_os = "linux")]
fn main() {
    linux_main::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}
```

`linux_main.rs` 内原 `mod bookmarks; mod bridge; mod shell;` 三行删除，`use crate::...`/`crate::SHELL` 等路径不变（SHELL thread_local 原在 main.rs，随 mod 声明留在 crate 根 main.rs 中——把原 main.rs 的 `thread_local! { pub static SHELL ... }` 块也留在 main.rs 的 cfg(linux) 区）。shell.rs/bridge.rs/bookmarks.rs 内容本任务**一字不改**。

- [ ] **Step 5: lite-core 空骨架**

`crates/lite-core/Cargo.toml`：

```toml
[package]
name = "lite-core"
version = "0.1.0"
edition = "2021"
description = "X1Browser 平台无关核心：收藏/设置/URL/路径/缓存"

[dependencies]
```

`crates/lite-core/src/lib.rs`：

```rust
//! X1Browser 平台无关核心。
```

- [ ] **Step 6: shell-windows 占位**

`crates/shell-windows/README.md`：

```markdown
# shell-windows（预留）

Windows 壳占位。架构与 shell-macos 对称：Win32/原生 UI + CEF 窗口模式子 HWND。
本期不实现；实现时注册为 workspace 成员，依赖按 cfg(target_os = "windows") 门控。
```

- [ ] **Step 7: Linux 脚本路径修正**

`platform/linux/make-dist.sh` 改三行（其余不动）：

```bash
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"   # 项目根
CEF="$DIR/cef/cef-dist"
SYSROOT="$DIR/platform/linux/sysroot/root"
```

`platform/linux/run.sh` 改 DIR 与 dist 引用：

```bash
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR/dist"
```

（run.sh 内 `export LD_LIBRARY_PATH="$DIR/dist..."` 随之正确。）`install-desktop.sh` 若引用 .desktop 路径，同步改为 `platform/linux/X1Browser.desktop`（先读原文件确认）。

- [ ] **Step 8: .gitignore 更新**

`cef-downloads/` 行改为 `cef/`；`sysroot/` 行改为 `platform/linux/sysroot/`；其余不动（`*.png` 保留——docs/screenshots 内截图仍不入库）。

- [ ] **Step 9: 验证 workspace 解析与 lite-core 编译**

Run: `cargo metadata --format-version 1 --no-deps | head -c 300 && cargo check -p lite-core`
Expected: metadata 列出 lite-core 与 x1-browser 两个成员；lite-core check 通过。shell-linux 在本机 check 会因 GTK 缺失失败——**预期行为**，不修。

- [ ] **Step 10: 人工复核 Linux 迁移 diff 的机械性**

Run: `git diff --cached --stat && git diff --cached crates/shell-linux/src/shell.rs crates/shell-linux/src/bridge.rs crates/shell-linux/src/bookmarks.rs`
Expected: shell.rs/bridge.rs/bookmarks.rs 为纯 rename（无内容 diff）；main.rs 的拆分按 Step 4 描述。

- [ ] **Step 11: Commit**

```bash
git add -A
git commit -m "重构：Cargo workspace 骨架 + Linux 壳机械迁移 + 目录整理（platform/cef/assets/docs）"
```

---

### Task 2: lite-core 提取（TDD）+ shell-linux 改用核心

**Files:**
- Create: `crates/lite-core/src/{crypto,paths,bookmarks,prefs,url,cache}.rs`
- Modify: `crates/lite-core/src/lib.rs`、`crates/shell-linux/src/shell.rs`（删 Prefs/URL 函数，改 re-export）、`crates/shell-linux/src/bookmarks.rs`（拆出 UI 部分）、`crates/shell-linux/src/linux_main.rs`（缓存函数改导入）

**Interfaces:**
- Produces（后续 macOS 壳依赖这些签名）:
  - `lite_core::crypto::{encrypt_ini(plain: &str) -> String, decrypt_ini(body: &str) -> Option<String>}`
  - `lite_core::paths::{config_dir() -> PathBuf, cache_dir() -> PathBuf, downloads_dir() -> PathBuf}`
  - `lite_core::bookmarks::{Bookmark { title: String, url: String }, Bookmarks::{new() -> Rc<Bookmarks>, contains(&self, url: &str) -> bool, all(&self) -> Vec<Bookmark>, toggle(&self, url: &str, title: &str) -> bool, rename(&self, url: &str, new_title: &str), remove(&self, url: &str)}}`
  - `lite_core::prefs::Prefs`（字段与原 shell.rs 完全一致：auto_switch_new_tab/search_engine/homepage/tab_min_width/tab_max_width/cache_backend/cache_quota_mb/ask_download_path/download_dir；`Prefs::{load() -> Self, save(&self), search_prefix(&self) -> &'static str}`，save 改 pub）
  - `lite_core::url::{START_URL: &str = "about:start", url_encode(s: &str) -> String, looks_like_url(s: &str) -> bool, normalize_input(s: &str, search_prefix: &str) -> String, start_page_uri(modifier: &str) -> String}`（modifier = "Ctrl"/"Cmd"，起始页快捷键提示用）
  - `lite_core::cache::{dir_size(p: &Path) -> u64, cache_evict(root: &str, quota: u64)}`（仅 linux 实现体；其他平台空操作）

- [ ] **Step 1: 写 crypto 失败测试**

`crates/lite-core/src/crypto.rs` 先只写测试模块：

```rust
//! 混淆层（XOR 流 + base64，防扫描非防逆向）——迁自原 bookmarks.rs，算法与密钥不变。

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_roundtrip() {
        let plain = "homepage=https://example.com/\nsearch_engine=bing\n";
        let enc = encrypt_ini(plain);
        assert_ne!(enc, plain);
        assert_eq!(decrypt_ini(&enc).as_deref(), Some(plain));
    }

    #[test]
    fn decrypt_garbage_returns_none_or_lossy() {
        // 非法 base64 → None
        assert!(decrypt_ini("!!!not-base64!!!").is_none());
    }
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cargo test -p lite-core crypto`
Expected: FAIL（encrypt_ini/decrypt_ini 未定义）

- [ ] **Step 3: 实现 crypto（从原 bookmarks.rs 逐字迁移）**

把原 `crates/shell-linux/src/bookmarks.rs` 的 OBF_KEY、xor_stream、B64、b64_encode、b64_decode、IntoUtf8 trait（1-72 行与 170-178 行）复制到 crypto.rs，加 pub 封装：

```rust
/// settings.ini 加密（同 OBF_KEY 流）
pub fn encrypt_ini(plain: &str) -> String {
    b64_encode(&xor_stream(plain.as_bytes()))
}

/// settings.ini 解密
pub fn decrypt_ini(body: &str) -> Option<String> {
    b64_decode(body).map(|d| xor_stream(&d)).and_then(|d| String::from_utf8(d).ok())
}
```

b64_encode/b64_decode/xor_stream 保持私有；bookmarks.rs（核心版）需要它们——改为 `pub(crate)`。

- [ ] **Step 4: 运行确认通过 + 提交 crypto**

Run: `cargo test -p lite-core crypto` → PASS
Run: `git add crates/lite-core && git commit -m "lite-core：crypto 混淆层迁移（XOR+base64，含往返测试）"`

- [ ] **Step 5: paths 实现 + 测试**

`crates/lite-core/src/paths.rs`：

```rust
//! 各平台数据目录抽象。Linux 保持 ~/.config/X1Browser（含旧目录迁移）；
//! macOS 用 ~/Library/Application Support/X1Browser。

use std::path::PathBuf;

fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| ".".into())
}

/// 配置目录（settings.ini / bookmarks.dat 所在），保证存在
pub fn config_dir() -> PathBuf {
    let dir = if cfg!(target_os = "macos") {
        format!("{}/Library/Application Support/X1Browser", home())
    } else {
        let d = format!("{}/.config/X1Browser", home());
        // 旧版目录自动迁移（仅 Linux 历史路径）
        let old = format!("{}/.config/x1-browser", home());
        if !std::path::Path::new(&d).exists() && std::path::Path::new(&old).exists() {
            let _ = std::fs::rename(&old, &d);
        }
        d
    };
    let p = PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&p);
    p
}

/// CEF 磁盘缓存目录（disk 模式）
pub fn cache_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from(format!("{}/Library/Caches/X1Browser-cef", home()))
    } else {
        PathBuf::from(format!("{}/.cache/X1Browser-cef", home()))
    }
}

/// 默认下载目录
pub fn downloads_dir() -> PathBuf {
    let d = PathBuf::from(format!("{}/Downloads", home()));
    if d.is_dir() { d } else { PathBuf::from(home()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_dir_ends_with_x1browser() {
        let p = config_dir();
        assert!(p.ends_with("X1Browser"));
    }

    #[test]
    fn downloads_dir_exists() {
        assert!(downloads_dir().exists());
    }
}
```

Run: `cargo test -p lite-core paths` → PASS

- [ ] **Step 6: bookmarks 核心迁移 + 测试**

`crates/lite-core/src/bookmarks.rs`：原 bookmarks.rs 的 Bookmark/Bookmarks（74-168 行）逐字迁移，`dat_path()` 删除，load/save 内改用 `crate::paths::config_dir()`；加测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_roundtrip_in_temp_dir() {
        // 用临时 HOME 隔离真实用户数据
        let tmp = std::env::temp_dir().join(format!("lite-core-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("HOME", &tmp);
        let bs = Bookmarks::new();
        assert!(!bs.contains("https://a.example/"));
        assert!(bs.toggle("https://a.example/", "A"));
        assert!(bs.contains("https://a.example/"));
        // 重新加载验证持久化
        let bs2 = Bookmarks::new();
        assert!(bs2.contains("https://a.example/"));
        assert!(!bs2.toggle("https://a.example/", ""));
        assert!(bs2.all().is_empty());
        std::fs::remove_dir_all(&tmp).ok();
    }
}
```

注意：测试改 HOME 是进程级副作用，cargo test 默认多线程跑测试可能互相干扰——本 crate 测试若出现竞态，用 `cargo test -- --test-threads=1` 验证并在 lib.rs 注释说明。

- [ ] **Step 7: prefs 迁移 + 测试**

`crates/lite-core/src/prefs.rs`：原 shell.rs 的 Prefs（20-145 行）逐字迁移，改动仅三处：
1. `Prefs::path()` 改为 `crate::paths::config_dir().join("settings.ini")`（旧目录迁移逻辑已在 paths 内）；
2. `crate::bookmarks::{encrypt_ini, decrypt_ini}` 改为 `crate::crypto::{encrypt_ini, decrypt_ini}`；
3. `fn save` 改 `pub fn save`；`SEARCH_BING/SEARCH_BAIDU` 常量随迁（search_prefix 用）；`Default` 的 download_dir 改用 `crate::paths::downloads_dir()`。

测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("lite-core-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("HOME", &tmp);
        let mut p = Prefs::default();
        p.homepage = "https://example.org/".into();
        p.cache_backend = "disk".into();
        p.save();
        let q = Prefs::load();
        assert_eq!(q.homepage, "https://example.org/");
        assert_eq!(q.cache_backend, "disk");
        std::fs::remove_dir_all(&tmp).ok();
    }
}
```

- [ ] **Step 8: url 迁移 + 测试**

`crates/lite-core/src/url.rs`：原 shell.rs 257-315 行的 url_encode/looks_like_url/normalize_input 逐字迁移；`START_URL` 常量随迁；start_page_uri 加 modifier 参数（把 HTML 里四处 `Ctrl+` 替换为 `{modifier}+`，用 format! 拼接）：

```rust
pub const START_URL: &str = "about:start";

pub fn start_page_uri(modifier: &str) -> String {
    let html = format!(
        concat!(
            "<!doctype html><html><head><meta charset='utf-8'><title>新标签页</title><style>",
            "html,body{{height:100%;margin:0}}body{{display:flex;align-items:center;justify-content:center;",
            "background:#fafafa;color:#444;font-family:system-ui,'Noto Sans CJK SC',sans-serif}}",
            "div{{text-align:center}}",
            "h1{{font-size:34px;font-weight:600;margin:0 0 22px;color:#2b2f33}}",
            "p{{color:#666;margin:8px;font-size:15px}}",
            "kbd{{background:#eee;border:1px solid #d5d5d5;border-bottom-width:2px;border-radius:5px;",
            "padding:2px 8px;font-size:13px;color:#555;margin:0 2px}}",
            "</style></head><body><div><h1>X1 Browser</h1>",
            "<p style='font-size:17px;color:#4a4f55'>在上方地址栏输入网址，回车打开</p>",
            "<p style='margin-top:18px'>",
            "<kbd>{m}+T</kbd> 新标签&nbsp;&nbsp;<kbd>{m}+W</kbd> 关闭&nbsp;&nbsp;",
            "<kbd>{m}+L</kbd> 地址栏&nbsp;&nbsp;<kbd>{m}+Q</kbd> 退出</p>",
            "</div></body></html>"
        ),
        m = modifier
    );
    format!("data:text/html;charset=utf-8,{}", url_encode(&html))
}
```

注意：format! 与 CSS 花括号冲突——CSS 的 `{` 全部写 `{{` 转义（上面已处理）。normalize_input 内 `start_page_uri()` 调用改为 `start_page_uri(if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" })`。

测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_judgement() {
        assert!(looks_like_url("example.com"));
        assert!(looks_like_url("https://a.b/"));
        assert!(looks_like_url("localhost:8080"));
        assert!(!looks_like_url("你好 世界"));
        assert!(!looks_like_url("rust lang"));
    }

    #[test]
    fn normalize() {
        assert_eq!(normalize_input("example.com", "https://s/?q="), "https://example.com");
        assert_eq!(normalize_input("https://a.b/", "x"), "https://a.b/");
        assert_eq!(normalize_input("你好", "https://s/?q="), "https://s/?q=%E4%BD%A0%E5%A5%BD");
        assert!(normalize_input(START_URL, "x").starts_with("data:text/html"));
    }
}
```

- [ ] **Step 9: cache 迁移（linux 实现体）**

`crates/lite-core/src/cache.rs`：原 linux_main.rs（原 main.rs）的 dir_size/cache_subdirs/file_atime_secs/cache_evict（159-275 行）逐字迁移，整体包在 `#[cfg(target_os = "linux")]` 内；非 linux 提供空操作：

```rust
#[cfg(not(target_os = "linux"))]
pub fn cache_evict(_root: &str, _quota: u64) {}
```

shm_avail_bytes 留在 shell-linux（/dev/shm 决策是 Linux 专属，不进核心）。

- [ ] **Step 10: lib.rs 导出 + 全量测试**

```rust
//! X1Browser 平台无关核心：收藏/设置/URL/路径/缓存。
//! 存储格式与加密（XOR+base64 防扫描，非密码学强度）与 Linux 版完全一致。

pub mod bookmarks;
pub mod cache;
pub mod crypto;
pub mod paths;
pub mod prefs;
pub mod url;
```

Run: `cargo test -p lite-core -- --test-threads=1` → 全部 PASS

- [ ] **Step 11: shell-linux 改用核心（机械替换）**

1. `shell.rs`：删除 Prefs 定义与 impl（20-145 行）、SEARCH_BING/SEARCH_BAIDU 常量、url_encode/start_page_uri/looks_like_url/normalize_input（257-315 行），顶部加：

```rust
pub use lite_core::prefs::Prefs;
pub use lite_core::url::{normalize_input, start_page_uri, START_URL};
```

（bridge.rs 引用的 `shell::Prefs`/`shell::START_URL`/`shell::normalize_input` 经 re-export 不变。原 `pub const START_URL` 删除。）
2. `bookmarks.rs`：删除数据模型与加密部分（1-188 行），仅留 GTK 收藏栏 UI（190-325 行），顶部导入改：

```rust
use crate::shell::{with_shell, Tab};
use cef::*;
use gtk::prelude::*;
use lite_core::bookmarks::{Bookmark, Bookmarks};
use std::rc::Rc;
```

（UI 部分用到的 Bookmark/Bookmarks 经此导入；encrypt_ini/decrypt_ini 的引用方 Prefs 已迁走。）文件改名 `bookmarks_bar.rs` 更清晰——main.rs 的 `mod bookmarks;` 改 `mod bookmarks_bar;`，shell.rs/bridge.rs 内 `crate::bookmarks::` 引用改 `crate::bookmarks_bar::`（grep 确认引用点）。
3. `linux_main.rs`：删除 dir_size/cache_subdirs/file_atime_secs/cache_evict，改 `use lite_core::cache::cache_evict;`；`shell::Prefs::load()` 经 re-export 不变。

- [ ] **Step 12: 验证 + Commit**

Run: `cargo test -p lite-core -- --test-threads=1 && cargo check -p lite-core`
Expected: PASS。shell-linux 本机无法 check（GTK 缺失）——用 `grep -n "crate::bookmarks::" crates/shell-linux/src/*.rs` 确认无残留旧路径，人工复核替换完整性。

```bash
git add -A
git commit -m "lite-core：收藏/设置/URL/路径/缓存提取（含测试），Linux 壳改用核心导入"
```

---

### Task 3: macOS 壳 MVP——单窗口 + CEF 子视图 + 地址栏导航 + GPU 验证

**Files:**
- Create: `crates/shell-macos/Cargo.toml`、`src/main.rs`、`src/mac.rs`、`src/app.rs`、`src/shell.rs`、`src/bridge.rs`、`src/bin/helper.rs`、`platform/macos/run-macos.sh`
- Modify: 根 `Cargo.toml`（members 追加 shell-macos）

**Interfaces:**
- Consumes: `lite_core::{prefs::Prefs, url::{normalize_input, start_page_uri, START_URL}, paths}`
- Produces: `shell::Shell::{create(initial_url: &str) -> Rc<Shell>, navigate(&self, text: &str), current_browser(&self) -> Option<Browser>}`；`bridge::TabClient::new(tab: Rc<Tab>) -> Client`；`shell::Tab { bid: Cell<i64>, browser: RefCell<Option<Browser>>, view: Retained<NSView>, title: RefCell<String>, url: RefCell<String> }`（Task 4 扩展）

- [ ] **Step 1: crate 配置**

`crates/shell-macos/Cargo.toml`：

```toml
[package]
name = "shell-macos"
version = "0.1.0"
edition = "2021"
description = "X1Browser macOS 壳（AppKit + CEF 原生窗口模式）"

[[bin]]
name = "x1-browser-macos"
path = "src/main.rs"

[[bin]]
name = "x1-browser-macos-helper"
path = "src/bin/helper.rs"

[package.metadata.cef.bundle]
helper_name = "x1-browser-macos-helper"

[dependencies]
lite-core = { path = "../lite-core" }
cef = { path = "../../vendor/cef-rs/cef", default-features = false, features = ["build-util", "resources"] }

[target.'cfg(target_os = "macos")'.dependencies]
objc2 = "0.6"
objc2-foundation = { version = "0.3", features = ["NSString", "NSBundle", "NSObject", "NSValue", "NSTimer", "NSNotification"] }
objc2-app-kit = { version = "0.3", default-features = false, features = [
    "NSApplication", "NSEvent", "NSResponder", "NSView", "NSWindow",
    "NSButton", "NSTextField", "NSControl", "NSGraphicsContext", "NSColor",
    "NSFont", "NSCursor", "NSMenu", "NSMenuItem", "NSRunningApplication",
] }
```

根 Cargo.toml members 追加 `"crates/shell-macos"`。

- [ ] **Step 2: helper 子进程入口**

`src/bin/helper.rs`（照 cefsimple_helper，去 sandbox）：

```rust
use cef::{args::Args, *};

fn main() {
    let args = Args::new();
    #[cfg(target_os = "macos")]
    let _loader = {
        let loader = library_loader::LibraryLoader::new(&std::env::current_exe().unwrap(), true);
        assert!(loader.load());
        loader
    };
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    execute_process(Some(args.as_main_args()), None::<&mut App>, std::ptr::null_mut());
}
```

- [ ] **Step 3: main.rs 入口**

```rust
//! x1-browser macOS 壳：AppKit + CEF 原生窗口模式（GPU 加速）。
//! 多进程分流与主循环沿用 cef-rs cefsimple 官方模式。

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod bridge;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod shell;

#[cfg(target_os = "macos")]
fn main() {
    use cef::*;

    // 加载 CEF framework（相对可执行文件；.app 内由 bundle 放置）
    let _library = {
        let loader = library_loader::LibraryLoader::new(&std::env::current_exe().unwrap(), false);
        assert!(loader.load(), "CEF framework 加载失败");
        loader
    };
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    let args = args::Args::new();
    let Some(cmd_line) = args.as_cmd_line() else {
        eprintln!("failed to parse command line");
        std::process::exit(1);
    };

    // 多进程分流：renderer/gpu/utility 子进程直接退出
    let is_browser_process = cmd_line.has_switch(Some(&CefString::from("type"))) != 1;
    let code = execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    if !is_browser_process {
        if code >= 0 { return; }
        eprintln!("subprocess failed: {code}");
        std::process::exit(1);
    }

    // NSApplication 子类必须先于任何 NSApp 访问
    mac::setup_application();

    let initial_url = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .unwrap_or_else(|| lite_core::url::START_URL.to_string());

    // 缓存路径：隐私模式（默认）= 每次启动唯一临时目录，退出删除
    let prefs = lite_core::prefs::Prefs::load();
    let tmp_cache = std::env::temp_dir().join(format!("X1Browser-cef-{}", std::process::id()));
    let (cache, using_memory) = if prefs.cache_backend == "memory" {
        (tmp_cache.to_string_lossy().to_string(), true)
    } else {
        (lite_core::paths::cache_dir().to_string_lossy().to_string(), false)
    };
    let _ = std::fs::create_dir_all(&cache);

    let settings = Settings {
        no_sandbox: 1,
        windowless_rendering_enabled: 0, // 原生窗口模式（非 OSR）
        cache_path: CefString::from(cache.as_str()),
        root_cache_path: CefString::from(cache.as_str()),
        log_severity: LogSeverity::WARNING,
        ..Default::default()
    };

    let mut app = app::LiteApp::new(initial_url);
    if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1 {
        eprintln!("failed to initialize CEF");
        std::process::exit(1);
    }

    let _delegate = mac::setup_app_delegate();
    run_message_loop();
    shutdown();

    if using_memory {
        let _ = std::fs::remove_dir_all(&tmp_cache);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
```

- [ ] **Step 4: mac.rs——NSApplication 子类 + AppDelegate + 主菜单**

照 `vendor/cef-rs/examples/cefsimple/src/mac/mod.rs` 的 SimpleApplication/SimpleAppDelegate 模式实现 LiteApplication/LiteAppDelegate，差异：
- `createApplication:` 不加载 nib，改调 `crate::mac::build_main_menu()` 与窗口创建（窗口在 on_context_initialized 已建，此处仅菜单）；
- `applicationShouldTerminate:` 返回 TerminateNow（MVP 简化；Task 6 完善关闭流程）；
- terminate: 覆写调 `cef::quit_message_loop()`（MVP 直接退主循环）。

主菜单（NSMenu key equivalents 即全局快捷键）：

```rust
pub fn build_main_menu() {
    use objc2_app_kit::{NSMenu, NSMenuItem, NSApp};
    use objc2_foundation::{NSString, ns_string};
    let mtm = objc2::MainThreadMarker::new().unwrap();
    unsafe {
        let main_menu = NSMenu::new(mtm);
        // 应用菜单（Cmd+Q）
        let app_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::new(mtm);
        let quit = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("退出 X1Browser"),
            Some(objc2::sel!(terminate:)),
            ns_string!("q"),
        );
        app_menu.addItem(&quit);
        app_item.setSubmenu(Some(&app_menu));
        main_menu.addItem(&app_item);
        // 文件菜单：Cmd+T 新标签 / Cmd+W 关闭标签
        let file_item = NSMenuItem::new(mtm);
        let file_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("文件"));
        let new_tab = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm), ns_string!("新建标签页"),
            Some(objc2::sel!(liteNewTab:)), ns_string!("t"),
        );
        file_menu.addItem(&new_tab);
        let close_tab = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm), ns_string!("关闭标签页"),
            Some(objc2::sel!(liteCloseTab:)), ns_string!("w"),
        );
        file_menu.addItem(&close_tab);
        file_item.setSubmenu(Some(&file_menu));
        main_menu.addItem(&file_item);
        NSApp(mtm).setMainMenu(Some(&main_menu));
    }
}
```

`liteNewTab:`/`liteCloseTab:` 在 AppDelegate 上实现（转发 Shell）。其余快捷键（Cmd+L/R/D、Ctrl+Tab、F5/F11、缩放）Task 6 补全菜单项。NSApplication 子类的 sendEvent:/CrAppProtocol/CefAppProtocol 实现逐字照 cefsimple（ ivars handling_send_event Cell<Bool>）。

- [ ] **Step 5: app.rs——on_context_initialized 建窗**

```rust
use cef::*;
use std::cell::RefCell;

wrap_app! {
    pub struct LiteApp {
        initial_url: String,
    }

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(X1BrowserProcessHandler::new(self.initial_url.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct X1BrowserProcessHandler {
        initial_url: String,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            // UI 线程：创建主壳（窗口 + 首个标签）
            crate::shell::Shell::create(&self.initial_url);
        }
    }
}
```

注意：MVP 用 `external_message_pump = 0` + `run_message_loop()`（cefsimple 模式），不需要 Linux 那套 on_schedule_message_pump_work 泵。

- [ ] **Step 6: shell.rs——窗口 + 单标签 + 地址栏**

MVP 结构（Task 4 扩展多标签）：

```rust
use cef::*;
use lite_core::prefs::Prefs;
use lite_core::url::{normalize_input, start_page_uri, START_URL};
use objc2::rc::Retained;
use objc2_app_kit::{NSView, NSWindow, NSButton, NSTextField, NSWindowStyleMask, NSBackingStoreType};
use objc2_foundation::{NSString, NSRect, NSPoint, NSSize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Tab {
    pub bid: Cell<i64>,
    pub browser: RefCell<Option<Browser>>,
    pub view: Retained<NSView>,      // CEF 子视图（on_after_created 后由 window_handle 取）
    pub title: RefCell<String>,
    pub url: RefCell<String>,
}

pub struct Shell {
    pub window: Retained<NSWindow>,
    pub content: Retained<NSView>,   // 内容区容器（CEF 子视图的父）
    pub entry: Retained<NSTextField>,
    pub tabs: RefCell<Vec<Rc<Tab>>>,
    pub current: Cell<usize>,
    pub prefs: RefCell<Prefs>,
}

thread_local! {
    pub static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

pub fn with_shell<R>(f: impl FnOnce(&Shell) -> R) -> Option<R> {
    SHELL.with(|s| s.borrow().as_ref().map(f))
}
```

`Shell::create`：NSWindow（contentRect 1200x800，styleMask = Titled|Closable|Miniaturizable|Resizable），contentView 纵向布局——工具栏行（back/fwd/reload NSButton + entry NSTextField，用 frame 手动布局：工具栏高 40，y 从窗口顶部向下；NSView 坐标系原点在左下，注意换算）+ content 容器（其余区域）。窗口 `makeKeyAndOrderFront`。随后 `new_tab(initial_url)`。

`new_tab(url)`：创建 Tab（view 先占位 NSView），`bridge::spawn_browser(&tab, url)` 同步创建 CEF browser（WindowInfo::default().set_as_child(content 的 NSView 指针, &Rect{0,0,content 宽,高})），on_after_created 回填 browser 与真实 view（`browser.host().window_handle().cast::<NSView>()`），addSubview 到 content。MVP 单标签：直接显示。

`navigate(text)`：`normalize_input(text, prefs.search_prefix())` → 当前 browser.main_frame().load_url。

地址栏回车：NSTextField delegate 的 `controlTextDidEndEditing:` 或 target/action（`setTarget/setAction` 接 `liteNavigate:`）→ navigate。MVP 用 target/action（NSTextField 回车触发 action）。

- [ ] **Step 7: bridge.rs——窗口模式回调桥（MVP 最小集）**

```rust
use cef::*;
use std::cell::RefCell;
use std::rc::Rc;
use crate::shell::{Tab, with_shell};

pub fn spawn_browser(tab: &Rc<Tab>, url: &str) {
    let parent = /* content NSView 指针，经 with_shell 取 */;
    let bounds = /* content bounds */;
    let window_info = WindowInfo::default().set_as_child(parent, &bounds);
    let mut client = TabClient::new(tab.clone());
    let u = CefString::from(url);
    if let Some(browser) = browser_host_create_browser_sync(
        Some(&window_info), Some(&mut client), Some(&u),
        Some(&BrowserSettings::default()), None, None,
    ) {
        *tab.browser.borrow_mut() = Some(browser);
    }
}

wrap_client! {
    pub struct TabClient { tab: Rc<Tab> }
    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(LiteLifeSpanHandler::new(self.tab.clone())) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(LiteDisplayHandler::new(self.tab.clone())) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(LiteLoadHandler::new(self.tab.clone())) }
    }
}
```

MVP 回调：
- `LifeSpanHandler::on_after_created`：回填 tab.bid/browser（照 Linux 版）；
- `DisplayHandler::on_title_change`：tab.title 更新 + 窗口标题（`window.setTitle`）；`on_address_change`：tab.url 更新 + 地址栏 setText（仅当前标签）；
- `LoadHandler::on_loading_state_change`：MVP 先只更新 back/fwd 按钮 enabled。

**回调内禁调 CEF API**（Linux 版踩坑结论同样适用）——状态用参数，UI 更新纯 AppKit。

- [ ] **Step 8: run-macos.sh 开发运行脚本**

`platform/macos/run-macos.sh`：

```bash
#!/usr/bin/env bash
# macOS 开发运行：构建主+helper 二进制并打包 .app，然后启动
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR"
cargo build -p shell-macos --bin x1-browser-macos --bin x1-browser-macos-helper
# 用 bundle 工具组装 .app（Task 7 提供 bundle 二进制；MVP 阶段先用 bundle-cef-app）
cargo run -p shell-macos --bin bundle-macos -- "$@"
```

MVP 阶段 bundle 二进制尚未写（Task 7），本任务先手动验证：构建后直接运行主二进制（framework 经 DYLD 路径定位）：

```bash
CEF_DIR="$(cargo metadata --format-version 1 | python3 -c '...')"  # 复杂——改用下面固定探测
```

简化：MVP 验证用 `cargo run -p shell-macos --bin x1-browser-macos`，cef-rs 构建已把 CEF 下载到 OUT_DIR；运行期 framework 定位靠 LibraryLoader（相对 exe 向上找 Frameworks）——裸二进制模式可能找不到 framework。**若加载失败，立即转 Task 7 的 bundle 二进制先行实现**（bundle 是 macOS 的正规运行路径，cefsimple README 亦如此），把 bundle.rs 提前到本任务：

`src/bin/bundle.rs`：

```rust
fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use cef::build_util::mac::{build_bundle, BundleInfo};
        let out = std::path::PathBuf::from("target/bundle");
        let info = BundleInfo::new(
            "X1Browser".into(),
            "com.x1browser.app".into(),
            "X1Browser".into(),
            "zh_CN".into(),
            semver::Version::parse("0.1.0")?,
        );
        let path = build_bundle(&out, "x1-browser-macos", info)?;
        println!("已打包: {}", path.display());
        // 直接启动
        let exe = path.join("Contents/MacOS/x1-browser-macos");
        std::process::Command::new(exe).spawn()?;
    }
    Ok(())
}
```

（anyhow/semver 经 cef 的 build-util feature 传递可用——若不可直接 use，shell-macos 加 anyhow/semver 依赖。BundleInfo::new 签名以 vendor/cef-rs/cef/src/build_util/mac.rs 22-58 行为准。）

- [ ] **Step 9: 构建 + 运行验证（GPU/WebGL）**

Run: `cargo build -p shell-macos 2>&1 | tail -20`
Expected: 编译通过（objc2 feature 缺失按报错追加）。
Run: `cargo run -p shell-macos --bin bundle-macos`
Expected: 窗口出现，加载起始页；地址栏输入 `https://www.baidu.com` 回车正常加载。
验证 WebGL：地址栏打开 `https://get.webgl.org/`，页面显示旋转立方体（非"不支持"提示）。
验证 WebGPU：打开 `https://webgpu.github.io/webgpu-samples/?sample=rotatingCube`，立方体渲染（若提示需开关，记录并试 `--enable-unsafe-webgpu`）。
验证 GPU 进程：Activity Monitor 搜 x1-browser，应见 GPU 子进程；记录单标签内存基线。

- [ ] **Step 10: Commit**

```bash
git add -A
git commit -m "macOS 壳 MVP：AppKit 窗口 + CEF 原生子视图 + 地址栏导航，GPU/WebGL 验证通过"
```

---

### Task 4: 多标签 + 自绘标签栏

**Files:**
- Create: `crates/shell-macos/src/tabbar.rs`
- Modify: `crates/shell-macos/src/shell.rs`（多标签管理）、`src/bridge.rs`（on_before_popup/on_before_close）、`src/mac.rs`（菜单 action 转发）

**Interfaces:**
- Consumes: Task 3 的 Shell/Tab/TabClient
- Produces: `Shell::{new_tab(&self, url: &str), close_current_tab(&self), switch_tab(&self, idx: usize), current_tab(&self) -> Option<Rc<Tab>>}`；`tabbar::TabBar`（NSView 子类，drawRect 自绘 + mouseDown 命中）

- [ ] **Step 1: TabBar 自绘视图**

`tabbar.rs`：define_class! 定义 TabBar（super NSView），ivars 存 `RefCell<Vec<(String, bool)>>`（标题+激活态）与回调闭包 `RefCell<Option<Box<dyn Fn(usize)>>>`（点击切换）、`Box<dyn Fn(usize)>`（点关闭）、`Box<dyn Fn()>`（点+）。
- `drawRect:`：NSColor 背景 + 每标签圆角矩形（激活浅色/非激活灰色）、标题 NSString drawAtPoint、关闭 ×（hover 简化为常显）、尾部 "+" 区；标签宽度策略 = min(200, 可用宽/标签数)，下限 80，超出裁剪标题。
- `mouseDown:`：取 event.locationInWindow 换算本视图坐标，命中测试 → 调回调。中键（event.buttonNumber == 2）→ 关闭回调。
- 布局：标签栏高 36，位于窗口最上；工具栏其下；content 最下。Shell 布局相应调整（窗口 contentView 用 flipped NSView 子类简化自上而下布局——define_class! 定义 FlippedView，`isFlipped` 返回 YES）。

- [ ] **Step 2: Shell 多标签管理**

- `new_tab`：创建 Tab + CEF 子视图（初始 hidden），tabs.push；按 prefs.auto_switch_new_tab 决定是否 switch_tab；tabbar 刷新。
- `switch_tab(idx)`：旧 tab.view.setHidden(true)，新的 setHidden(false)；current.set；地址栏/标题/导航按钮状态同步为新标签。
- `close_current_tab`：当前 browser.host().close_browser(0)；on_before_close 回调里从 tabs 移除、销毁视图、选相邻标签；最后一个标签关闭 → 退出（quit_message_loop）。
- 标签标题/URL 更新经 bridge 回调 → tabbar 重绘（setNeedsDisplay）。

- [ ] **Step 3: bridge 扩展**

- `on_before_popup`：取 target_url + 源页 URL 作 referrer（MVP 不做 curl 下载探测——那是 Linux 专属规避；macOS CEF 网络栈正常，下载走 Task 5 的 DownloadHandler），`with_shell(|sh| sh.new_tab(&url))`，返回 1。
- `on_before_close`：`with_shell(|sh| sh.tab_closed(bid))`。
- `on_loading_state_change`：更新当前标签 back/fwd/reload 状态。

- [ ] **Step 4: 菜单 action 转发**

AppDelegate 的 `liteNewTab:` → `with_shell(|sh| sh.new_tab(START_URL))`；`liteCloseTab:` → close_current_tab。Cmd+T/W 生效。

- [ ] **Step 5: 验证**

Run: `cargo run -p shell-macos --bin bundle-macos`
手动：Cmd+T 开 3 个标签分别加载 baidu/bing/example.com；点标签头切换——**切换即显不重载**（断网瞬间切换仍显示旧帧）；中键点标签关闭；Cmd+W 关闭；关到最后一个退出；页面内链接 target=_blank 开新标签。

- [ ] **Step 6: Commit**

```bash
git add -A
git commit -m "macOS 壳：多标签 + 自绘标签栏（切换不重载、中键关闭、popup 接管）"
```

---

### Task 5: 收藏夹 + 下载

**Files:**
- Modify: `crates/shell-macos/src/shell.rs`（收藏栏 + ☆ 按钮）、`src/bridge.rs`（DownloadHandler + ContextMenuHandler 基础）、`src/mac.rs`（Cmd+D）

**Interfaces:**
- Consumes: `lite_core::bookmarks::Bookmarks`（Shell 持有 `bookmarks: Rc<Bookmarks>`）
- Produces: `Shell::{toggle_bookmark_current(&self), refresh_bookmark_bar(&self)}`；下载状态提示 `Shell::set_status(&self, msg: Option<&str>)`

- [ ] **Step 1: 收藏栏 + ☆ 收藏**

- Shell 加 `bookmarks: Rc<Bookmarks>`（lite_core）与收藏栏 NSView（工具栏下方一行，高 28）：横向 NSButton 列表（标题截 20 字符），左键当前标签打开、Ctrl+左键/中键新标签、右键 NSMenu（打开/新标签/重命名…/删除）。重命名用 NSAlert + NSTextField accessory。
- 工具栏 ☆ 按钮：toggle_bookmark_current → bookmarks.toggle(url, title) → refresh_bookmark_bar + 按钮标题 ☆/★ 切换。
- 数据变更即时落盘（Bookmarks::toggle 内部已 save）。

- [ ] **Step 2: DownloadHandler**

bridge 加 `wrap_download_handler!`（照 Linux 版结构，对话框换 NSSavePanel）：

```rust
fn on_before_download(&self, _browser, download_item, suggested_name, callback) -> i32 {
    let Some(cb) = callback.cloned() else { return 0 };
    let name = suggested_name.map(|s| s.to_string()).filter(|s| !s.is_empty())
        .unwrap_or_else(|| "下载文件".into());
    // NSSavePanel 异步运行，完成后 cb.cont
    unsafe {
        let panel = objc2_app_kit::NSSavePanel::new(mtm);
        panel.setNameFieldStringValue(&NSString::from_str(&name));
        let cb2 = cb.clone();
        panel.beginWithCompletionHandler(&block2::RcBlock::new(move |result| {
            if result == 1 /* NSModalResponseOK */ {
                if let Some(url) = panel.URL() {
                    let path = url.path().unwrap_or_default();
                    cb2.cont(Some(&CefString::from(path.to_string().as_str())), 0);
                }
            }
        }));
    }
    0
}
```

（block2 crate 若未传递可用，shell-macos 加 `block2 = "0.5"` 依赖；objc2-app-kit 加 "NSSavePanel"、"NSAlert" feature。RcBlock 签名以 objc2 0.6 生态为准，编译报错时查 objc2-foundation 的 block 支持。）
`on_download_updated`：is_complete → set_status("✓ 已保存 {name}")，NSTimer 3 秒后清除。

- [ ] **Step 3: 右键菜单（基础版）**

`wrap_context_menu_handler!` 的 `run_context_menu`：用 params 构建 NSMenu（后退/前进/刷新/收藏/复制/粘贴/全选——复制/粘贴/全选经 browser frame 的 cut/copy/paste/select_all），`NSMenu::popUpMenuPositioningItem_atLocation_inView`。Linux 版的时序矩阵（按下回调 vs 释放事件）在 macOS 原生窗口模式不存在——CEF 直接给回调，直接弹。

- [ ] **Step 4: 验证**

手动：☆ 收藏 baidu → 收藏栏出现按钮 → 重启 app 仍在（持久化）；右键收藏项重命名/删除；打开 `https://dldir1.qq.com/qqfile/qq/QQNT/Windows/QQ_9.9.15_240902_x64_01.exe` 类直链或任意下载站触发下载 → 保存面板 → 完成提示；页面右键菜单复制/粘贴可用。

- [ ] **Step 5: Commit**

```bash
git add -A
git commit -m "macOS 壳：收藏夹（栏+☆+持久化）+ 下载（NSSavePanel+进度提示）+ 基础右键菜单"
```

---

### Task 6: 设置对话框 + 快捷键补全 + 隐私缓存完善 + 起始页

**Files:**
- Create: `crates/shell-macos/src/settings.rs`
- Modify: `src/mac.rs`（菜单补全）、`src/shell.rs`（设置入口/缩放/全屏）、`src/main.rs`（退出清理已含，验证）

**Interfaces:**
- Consumes: `lite_core::prefs::Prefs`
- Produces: `settings::show_prefs_window(parent: &NSWindow, prefs: &Prefs, on_save: impl Fn(Prefs))`

- [ ] **Step 1: 设置对话框**

独立 NSWindow（非模态 sheet 亦可，MVP 用普通窗口）：表单字段——自动切换新标签（NSButton checkbox）、搜索引擎（NSPopUpButton bing/baidu）、主页（NSTextField）、缓存模式（memory/disk 下拉）、下载目录（NSTextField + 选择按钮）。保存 → Prefs 更新 + save() + 应用（主页/搜索引擎即时生效；缓存模式提示重启生效）。⚙ 按钮打开。

- [ ] **Step 2: 快捷键补全（主菜单 key equivalents）**

Cmd+L（聚焦地址栏 `makeFirstResponder`）、Cmd+R（reload）、Cmd+D（收藏）、Cmd+±/0（zoom：browser.host().set_zoom_level）、Ctrl+Tab / Ctrl+Shift+Tab（切换标签——菜单项 keyEquivalent "t" + modifier mask 含 Control；NSMenuItem keyEquivalentModifierMask 设 NSEventModifierFlags::Control）、F5（reload）、F11（toggleFullScreen）。Alt+←/→（go_back/go_forward）。
页面级快捷键不经菜单的（如 Ctrl+Tab 被页面拦截风险）：菜单 key equivalents 优先于页面，NSMenu 机制天然保证。

- [ ] **Step 3: 起始页 + 新标签默认页**

new_tab 默认 URL = prefs.homepage（默认 START_URL）；normalize_input 已处理 START_URL → start_page_uri("Cmd")。验证起始页渲染与快捷键提示文案。

- [ ] **Step 4: 隐私缓存验证 + 退出流程**

- 隐私模式：启动后 `ls $TMPDIR | grep X1Browser-cef` 见目录；正常退出（Cmd+Q）后目录消失。
- disk 模式：设置切换 → 重启 → `~/Library/Caches/X1Browser-cef` 存在且登录态保留。
- 退出流程完善：AppDelegate applicationShouldTerminate → 关闭所有 browser（照 cefsimple terminate 注释的 DoClose 流程）→ on_before_close 全清 → quit_message_loop → main 的 shutdown + 临时目录清理。若 MVP 的 TerminateNow 导致清理不执行，改在此处同步清理。

- [ ] **Step 5: 中文输入法验证**

页面输入框（baidu 搜索框）切 macOS 原生拼音输入法，输入中文正常上屏、候选窗跟随光标。原生窗口模式 IME 由 CEF/NSView 原生处理——**预期无需任何桥接代码**；若有问题记录现象另查（不在本期修复范围外扩）。

- [ ] **Step 6: 验证 + Commit**

手动过一遍全部快捷键；设置各字段保存重启后保持；隐私/disk 两模式缓存行为正确；中文输入正常。

```bash
git add -A
git commit -m "macOS 壳：设置对话框 + 快捷键补全 + 隐私缓存完善 + 中文输入验证"
```

---

### Task 7: .app 打包完善 + 图标 + README 重写 + 最终验证

**Files:**
- Create: `platform/macos/make-app.sh`、`platform/macos/resources/mac/`（图标等）、`assets/icon.icns`（由 svg 生成）
- Modify: `crates/shell-macos/src/bin/bundle.rs`（release 支持）、`README.md`（重写）、`crates/shell-macos/Cargo.toml`（resources_path metadata）

**Interfaces:**
- Consumes: Task 3 的 bundle.rs
- Produces: `target/bundle/X1Browser.app` 可独立双击运行；README 覆盖三平台构建说明

- [ ] **Step 1: 图标**

`assets/x1-browser.svg` → icns：`sips` 不直接支持 svg，用 `qlmanage -t -s 1024 -o /tmp assets/x1-browser.svg` 产 png 再 `iconutil`（或 `sips -s format icns`）。产物放 `platform/macos/resources/mac/icon.icns`，Cargo.toml metadata 加 `resources_path = "../../platform/macos/resources"`（bundle 会拷 resources/mac/ 进 .app Contents/Resources）。BundleInfo 的 icon_file 设 "icon"。

- [ ] **Step 2: make-app.sh（release 打包）**

```bash
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$DIR"
cargo build -p shell-macos --release --bin x1-browser-macos --bin x1-browser-macos-helper
cargo run -p shell-macos --release --bin bundle-macos -- --release
echo "产物: target/bundle/X1Browser.app"
```

bundle.rs 加 `--release` 参数：build_bundle 内部 cargo_build 默认 debug——若需 release，改 bundle.rs 自行 `cargo build --release` 两二进制后调 `cef::build_util::mac::bundle`（非 build_bundle）传 release target 路径。以 vendor build_util/mac.rs 的 bundle/build_bundle 签名为准。

- [ ] **Step 3: README 重写**

结构：项目简介（跨平台 Chromium 156 内核浏览器）→ 平台支持矩阵（macOS arm64 ✅ / Linux aarch64 ✅ 麒麟 / Windows 预留）→ 各平台构建运行（macOS: make-app.sh；Linux: platform/linux/make-dist.sh + run.sh，依赖 sysroot/cef 说明）→ 功能列表（分平台标注）→ 已知限制（H.264 许可、Linux CPU 忙等、WebGPU 实测状态）→ 目录结构说明 → 原麒麟踩坑记录移入 docs/kylin-notes.md（README 原 82-171 行内容保留不丢）。

- [ ] **Step 4: 最终冒烟（打包产物）**

双击 `target/bundle/X1Browser.app`：起始页 → baidu/bing 多标签 → WebGL 立方体 → 收藏/下载/设置/快捷键/中文输入 → Cmd+Q 退出 → 临时缓存已清。Activity Monitor 记录内存（对比 Linux 版基线：单标签约 900MB）。

- [ ] **Step 5: Commit**

```bash
git add -A
git commit -m "macOS .app 打包（图标+release）+ README 跨平台重写 + 最终冒烟通过"
```

---

## 自审记录

- **Spec 覆盖**：目录结构（T1）、核心提取（T2）、macOS 渲染/主循环/UI/桥/快捷键/隐私/打包（T3-7）、Linux 零改动（T1/T2 机械约束）、Windows 预留（T1）、验证清单（各 Task 验证步 + T7 冒烟）——全覆盖。弹性 tab/拖拽/配额驱逐明确排除（Global Constraints）。
- **已知不确定点（实施时以编译/实测收敛，非占位符）**：objc2-app-kit feature 名按类型追加；NSSavePanel block 回调签名以 objc2 0.6 生态为准；BundleInfo::new 签名以 vendor 源码为准；WebGPU 是否需启动开关以实测为准。这些在对应 Task 内给出了查证路径（vendor 文件路径）。
- **类型一致性**：Shell/Tab/TabClient 签名 T3 定义、T4-6 消费一致；lite-core 导出签名 T2 定义、T3 消费一致；normalize_input(s, search_prefix) 两参签名贯穿。