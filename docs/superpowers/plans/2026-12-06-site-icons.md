# 站点图标（收藏夹 / 收藏栏 / 历史）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 收藏夹、收藏栏、历史条目显示各自网站的图标，图标按需获取、加密落盘、内存复用，收藏栏放不下的收进「»」子菜单。

**Architecture:** lite-core 新增 `icons`（站点标识 / HTML 声明解析 / 加密的 `icons.db`）与 `secure::Key` 的子密钥派生；
壳的 `favicon.rs` 扩展成站点图标缓存（内存状态 + 取图队列 + 落盘），标签页与三处界面都从它取；
收藏栏的排版抽成纯函数 `bookmark_bar.rs`。

**Tech Stack:** Rust、objc2 / AppKit、SQLite（现有封装）、CommonCrypto（现有封装）。

## Global Constraints

- 设计文档：`docs/superpowers/specs/2026-12-06-site-icons-design.md`，一切以它为准。
- **不提交 Git**：工作区里有用户与其它会话的未提交修改，提交由用户决定。计划里的每个任务以「测试通过」收尾，不 commit。
- **不上屏**：只允许 `Shell::build` 与离屏渲染；不运行 `popup_selftest` / `exit_selftest`。
- 构建零警告（debug、examples、release）。
- 只对新建文件运行 `rustfmt --config skip_children=true --edition 2021`；不格式化整个工作区。
- 单测（`cargo test`）跑在非主线程：只放纯函数；需要 AppKit 视图的验证写进 `examples/*_selftest.rs`。
- 新增的 example 必须带与 `favicon_selftest.rs` 相同的 `#[path]` 模块列表。
- 文案用中文；注释密度与周围代码一致。
- 密钥派生标签（逐字）：`litebrowser-site-icons-v1`、`litebrowser-site-icons-index-v1`。
- 上限：磁盘 1000 个站点；内存 2000 个站点；单张 PNG ≤ 65536 字节；下载 ≤ 2 MiB（沿用）；页面响应 ≤ 2 MiB。
- 取图：最多同时 4 个；超时 10 秒（沿用）；声明图标最多试前 3 个。

---

### Task 1: `secure::Key` 子密钥派生与盲索引

**Files:**
- Modify: `crates/lite-core/src/secure.rs`（`impl Key` 内，`decrypt` 之后）

**Interfaces:**
- Produces: `Key::derive(&self, purpose: &[u8]) -> Key`、`Key::mac(&self, data: &[u8]) -> [u8; 32]`

- [x] **Step 1: 写失败的测试**（`secure.rs` 的 `mod tests`）

```rust
#[test]
fn derive_and_mac_are_domain_separated() {
    let key = Key([7u8; 32]);
    let icons = key.derive(b"litebrowser-site-icons-v1");
    let index = key.derive(b"litebrowser-site-icons-index-v1");
    // 与原密钥、与别的用途都不同；同一用途可重复
    assert_ne!(icons.0, key.0);
    assert_ne!(index.0, key.0);
    assert_ne!(icons.0, index.0);
    assert_eq!(icons.0, key.derive(b"litebrowser-site-icons-v1").0);
    // 盲索引：32 字节、确定、随密钥与内容变化
    assert_eq!(index.mac(b"https://example.com"), index.mac(b"https://example.com"));
    assert_ne!(index.mac(b"https://example.com"), index.mac(b"https://example.org"));
    assert_ne!(index.mac(b"https://example.com"), icons.mac(b"https://example.com"));
}
```

- [x] **Step 2: 跑测试确认失败**

Run: `cargo test -p lite-core --lib derive_and_mac_are_domain_separated`
Expected: FAIL，`no method named derive` / `mac`。

- [x] **Step 3: 最小实现**

```rust
/// 派生子密钥：HMAC-SHA256(自身, purpose)。与原密钥、其它用途的子密钥互不相同，不用另外保存。
pub fn derive(&self, purpose: &[u8]) -> Key {
    let mut out = [0u8; KEY_LEN];
    out.copy_from_slice(&hmac_sha256(&self.0, purpose));
    Key(out)
}

/// HMAC-SHA256(自身, data)，用作无法还原原文的盲索引
pub fn mac(&self, data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; KEY_LEN];
    out.copy_from_slice(&hmac_sha256(&self.0, data));
    out
}
```

- [x] **Step 4: 跑测试确认通过**

Run: `cargo test -p lite-core --lib derive_and_mac_are_domain_separated`
Expected: PASS

---

### Task 2: 站点标识与 HTML 声明解析（`icons.rs` 纯函数）

**Files:**
- Create: `crates/lite-core/src/icons.rs`
- Modify: `crates/lite-core/src/lib.rs`（加 `pub mod icons;`）

**Interfaces:**
- Produces: `pub fn site_key(url: &str) -> Option<String>`、`pub fn icon_url(site: &str) -> String`、
  `pub fn declared_icon_hrefs(html: &str) -> Vec<String>`

- [x] **Step 1: 写失败的测试**

```rust
#[test]
fn site_key_normalizes_and_rejects() {
    assert_eq!(site_key("https://GitHub.com:443/xlaser/X1Browser?tab=1#readme").as_deref(),
        Some("https://github.com"));
    assert_eq!(site_key("http://Example.com:8080/a").as_deref(), Some("http://example.com:8080"));
    assert_eq!(site_key("https://user:pw@Mail.Example.com/").as_deref(), Some("https://mail.example.com"));
    assert_eq!(site_key("http://[::1]:8080/").as_deref(), Some("http://[::1]:8080"));
    for bad in ["about:blank", "data:text/html,hi", "ftp://x.com/", "https:///path", "file:///tmp/a", ""] {
        assert!(site_key(bad).is_none(), "{bad}");
    }
}

#[test]
fn icon_url_is_site_root_favicon() {
    assert_eq!(icon_url("https://example.com"), "https://example.com/favicon.ico");
    assert_eq!(icon_url("http://example.com:8080"), "http://example.com:8080/favicon.ico");
}

#[test]
fn declared_icons_filtered_scored_and_deduped() {
    let html = r#"<head>
<link rel="shortcut icon" href="/old.ico">
<LINK REL="apple-touch-icon" HREF="/touch.png">
<link rel="icon" sizes="32x32" href="a.png&amp;x=1">
<link rel="icon" href="any.svg" sizes="any">
<link rel="stylesheet" href="/no.css">
<link rel="mask-icon" href="/mask.svg">
<link rel="icon" href="a.png&amp;x=1">
</head>"#;
    assert_eq!(declared_icon_hrefs(html), vec![
        "any.svg".to_string(),        // sizes=any 5 分
        "a.png&x=1".to_string(),      // 32x32 4 分；&amp; 已还原；重复的去掉
        "/old.ico".to_string(),       // shortcut icon 含 icon，2 分
        "/touch.png".to_string(),     // apple-touch-icon 1 分
    ]);
    // 只看前 64 KiB
    let far = format!("{}<link rel=\"icon\" href=\"/late.png\">", "x".repeat(70 * 1024));
    assert!(declared_icon_hrefs(&far).is_empty());
    assert!(declared_icon_hrefs("<link rel=\"icon\">").is_empty());
}
```

- [x] **Step 2: 跑测试确认失败**（模块不存在，编译失败）

Run: `cargo test -p lite-core --lib icons::`

- [x] **Step 3: 实现**（要点：手工解析 scheme/authority；`<link` 起止标签内找 `rel=` 与 `href=` 属性；
  打分：`sizes` 含 `any`→5、`32x32`→4、`16x16`→3、其它→2、rel 含 `apple-touch-icon`→1；稳定排序）

- [x] **Step 4: 跑测试确认通过**

---

### Task 3: `IconStore`（`icons.db`）

**Files:**
- Modify: `crates/lite-core/src/icons.rs`

**Interfaces:**
- Consumes: Task 1 的 `Key::derive` / `Key::mac`、`secure::load_or_create_key`、`sqlite::Db`
- Produces:
  `pub struct IconStore`、`pub struct StoredIcon { pub site: String, pub png: Vec<u8>, pub ts: i64 }`、
  `IconStore::open() -> Result<IconStore, String>`、`path()`、`load_all()`、`put(&self, site: &str, png: &[u8], ts: i64) -> bool`、
  `retain(&self, keep: impl Fn(&str) -> bool) -> usize`、`clear()`、`count()`

- [x] **Step 1: 写失败的测试**

```rust
fn tiny_png() -> Vec<u8> { vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4] }

#[test]
fn store_roundtrips_without_plaintext() {
    let _home = crate::paths::test_support::TempHome::new("icons");
    let store = IconStore::open().expect("icons.db");
    assert_eq!(store.count(), 0);
    assert!(store.put("https://very-secret-site.example", &tiny_png(), 1_000));
    assert!(store.put("https://example.org", &tiny_png(), 2_000));
    assert!(store.put("https://very-secret-site.example", &[9, 9, 9, 137], 3_000)); // 同站点覆盖
    assert_eq!(store.count(), 2);
    let rows = store.load_all();            // 新的在前
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].site, "https://very-secret-site.example");
    assert_eq!(rows[0].png, vec![9, 9, 9, 137]);
    assert_eq!(rows[1].site, "https://example.org");
    let path = store.path().to_path_buf();
    for p in [path.clone(), path.with_extension("db-wal"), path.with_extension("db-shm")] {
        if let Ok(bytes) = std::fs::read(&p) {
            assert!(!bytes.windows(11).any(|w| w == b"very-secret"));
            assert!(!bytes.windows(8).any(|w| w == &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
                "PNG 明文落盘：{}", p.display());
        }
    }
    drop(store);
    assert_eq!(IconStore::open().unwrap().load_all().len(), 2);   // 重新打开仍能读回
}

#[test]
fn icon_ciphertext_differs_from_history_and_itself() {
    let _home = crate::paths::test_support::TempHome::new("icons-cipher");
    let url = "https://example.com/";
    let history = crate::history::History::open().unwrap();
    history.add(url, "t", 1);
    let hist_cipher = {
        let mut st = history.db.prepare("SELECT url FROM history").unwrap();
        assert!(matches!(st.step(), Ok(Step::Row)));
        st.column_blob(0)
    };
    let store = IconStore::open().unwrap();
    store.put(crate::icons::site_key(url).unwrap().as_str(), &tiny_png(), 1);
    store.put("https://example.org", &tiny_png(), 2);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    {
        let mut st = store.db.prepare("SELECT site FROM icons ORDER BY ts").unwrap();
        while let Ok(Step::Row) = st.step() { (if a.is_empty() { &mut a } else { &mut b }).extend(st.column_blob(0)); }
    }
    assert!(!a.is_empty() && !b.is_empty());
    // 站点明文比网址短（去了末尾斜杠），密文仍不可能与历史里同一网址的密文相同；这里比较密文长度与内容都不同
    assert_ne!(a, hist_cipher);
    assert_ne!(a, b);
    // 同一站点再写一次：密文又变（随机 IV）
    store.put("https://example.com", &tiny_png(), 3);
    let mut c = Vec::new();
    {
        let mut st = store.db.prepare("SELECT site FROM icons ORDER BY ts LIMIT 1").unwrap();
        assert!(matches!(st.step(), Ok(Step::Row)));
        c.extend(st.column_blob(0));
    }
    assert_ne!(a, c);
    assert_eq!(store.count(), 2);
}

#[test]
fn store_caps_retains_and_clears() {
    let _home = crate::paths::test_support::TempHome::new("icons-cap");
    let store = IconStore::open().unwrap();
    for i in 0..(MAX_ICONS + 5) {
        assert!(store.put(&format!("https://s{i}.example"), &tiny_png(), i as i64));
    }
    assert_eq!(store.count(), MAX_ICONS);
    assert!(store.load_all().iter().all(|r| r.site != "https://s0.example"));   // 最旧的被淘汰
    assert!(!store.put("", &tiny_png(), 1));
    assert!(!store.put("https://x.example", &[], 1));
    let removed = store.retain(|site| site.ends_with("4.example"));
    assert_eq!(removed, MAX_ICONS - 5);
    assert_eq!(store.count(), 5);
    store.clear();
    assert_eq!(store.count(), 0);
}
```

- [x] **Step 2: 跑测试确认失败**

- [x] **Step 3: 实现**

```rust
const MAX_ICONS: usize = 1000;
const MAX_PNG_BYTES: usize = 64 * 1024;

pub struct IconStore { db: Db, key: Key, index_key: Key, path: PathBuf }

fn db_path() -> PathBuf { crate::paths::config_dir().join("icons.db") }

impl IconStore {
    pub fn open() -> Result<IconStore, String> {
        let data = secure::load_or_create_key().map_err(|e| format!("生成图标库密钥失败：{e}"))?;
        let key = data.derive(b"litebrowser-site-icons-v1");
        let index_key = data.derive(b"litebrowser-site-icons-index-v1");
        let path = db_path();
        let db = Db::open(&path)?;
        #[cfg(unix)] { /* set_permissions 0600 */ }
        db.exec("CREATE TABLE IF NOT EXISTS icons (\
             tag BLOB PRIMARY KEY,\
             site BLOB NOT NULL,\
             png BLOB NOT NULL,\
             ts INTEGER NOT NULL\
         );\
         PRAGMA secure_delete=ON;")?;
        Ok(IconStore { db, key, index_key, path })
    }
    pub fn put(&self, site: &str, png: &[u8], ts: i64) -> bool {
        if site.is_empty() || png.is_empty() || png.len() > MAX_PNG_BYTES { return false; }
        let tag = self.index_key.mac(site.as_bytes());
        let (enc_site, enc_png) = (self.key.encrypt(site.as_bytes()), self.key.encrypt(png));
        let Ok(mut st) = self.db.prepare("INSERT OR REPLACE INTO icons(tag, site, png, ts) VALUES(?, ?, ?, ?)") else { return false };
        let _ = st.bind_blob(1, &tag); let _ = st.bind_blob(2, &enc_site);
        let _ = st.bind_blob(3, &enc_png); let _ = st.bind_i64(4, ts);
        if !matches!(st.step(), Ok(Step::Done)) { return false; }
        // 上限：留最近写入的 MAX_ICONS 个
        if let Ok(mut st) = self.db.prepare("DELETE FROM icons WHERE tag NOT IN (SELECT tag FROM icons ORDER BY ts DESC, rowid DESC LIMIT ?)") {
            let _ = st.bind_i64(1, MAX_ICONS as i64);
            let _ = st.step();
        }
        true
    }
    pub fn load_all(&self) -> Vec<StoredIcon> { /* SELECT site, png, ts ORDER BY ts DESC, rowid DESC；解不开的行跳过 */ }
    pub fn retain(&self, keep: impl Fn(&str) -> bool) -> usize { /* SELECT tag, site；解出站点；不满足的按 tag 删除；删过则 VACUUM */ }
    pub fn clear(&self) { let _ = self.db.exec("DELETE FROM icons; VACUUM;"); }
    pub fn count(&self) -> usize { /* SELECT COUNT(*) */ }
}
```

- [x] **Step 4: 跑 `cargo test -p lite-core --lib`**（全部通过，含历史库的旧测试）

---

### Task 4: 站点图标缓存（内存 + 库 + 落盘规则）

**Files:**
- Modify: `crates/shell-macos/src/favicon.rs`、`crates/shell-macos/src/tabbar.rs`（`draw_favicon` / `default_favicon` 改成 `pub(crate)`）、
  `crates/shell-macos/src/shell.rs`（`Shell::site_is_bookmarked`、`update_bookmark_bar_icons` 空实现）

**Interfaces:**
- Produces:
  - `favicon::Icon { pub image: Retained<NSImage>, pub png: Vec<u8> }`
  - `favicon::site_icon(page_url: &str) -> Option<Retained<NSImage>>`（未知站点会触发取图）
  - `favicon::site_icon_or_globe(page_url: &str) -> Retained<NSImage>`（收藏栏 / 菜单的占位用）
  - `favicon::store_site_icon(page_url: &str, bytes: &[u8]) -> bool`
  - `favicon::retain_sites(keep: impl Fn(&str) -> bool)`
  - 自检钩子：`debug_reset() -> Result<(), String>`（清内存并删除 `icons.db`）、`debug_site_state(page_url) -> Option<&'static str>`、
    `debug_store_path() -> Option<PathBuf>`
- Consumes: Task 2 / 3

- [x] **Step 1: 写失败的自检**（新 example `site_icons_selftest.rs`，用 `Shell::build`）

```rust
// 1) 三条收藏（两条同站点）+ 历史若干条；离线取图句柄按 URL 计数并提供图片字节
// 2) 打开历史 / 收藏抽屉（绘制时触发取图）→ pump → 断言：
ok &= expect(favicon::debug_site_state(&a1) == Some("ready"), "站点 A 的图标已取到");
ok &= expect(favicon::debug_site_state(&b1) == Some("ready"), "站点 B：/favicon.ico 不是图片 → 读页面声明 → 取到");
ok &= expect(favicon::debug_site_state(&c1) == Some("failed"), "站点 C：两步都失败 → 本次会话不再试");
ok &= expect(fetches("http://a.test/favicon.ico") == 1, "同一站点多个条目只取一次");
ok &= expect(fetches("http://b.test/favicon.ico") == 1 && fetches("http://b.test/p") == 1 && fetches("http://b.test/icon.png") == 1, "B 的三步各一次");
ok &= expect(fetches("http://c.test/favicon.ico") == 1, "C 只试了根图标与页面各一次");
// 3) 落盘：icons.db 存在、不含站点明文、不含 PNG 头；清掉内存后仍能读回且不再取图
// 4) 清空历史（白名单保留 A）：B、C 的图标被删，A 保留（白名单），收藏的站点也保留
// 5) 关闭历史：磁盘只剩收藏夹里的站点
```

- [x] **Step 2: 跑自检确认失败**（`debug_site_state` 等不存在，编译失败）

- [x] **Step 3: 实现**（状态机、惰性加载、落盘规则 `history_enabled || 收藏里有`、内存上限、`notify`）

- [x] **Step 4: 跑自检确认通过**

---

### Task 5: 取图队列与标签页联动

**Files:**
- Modify: `crates/shell-macos/src/favicon.rs`、`crates/shell-macos/src/delegates.rs`（`did_commit` 调 `favicon::reset(&t, web_view)`）

**Interfaces:**
- Produces: `favicon::reset(tab: &Rc<Tab>, webview: &WKWebView)`（提交时先用库里的图标）；
  内部 `Target::{Tab, Site}` 统一走同一个 `download`；`normalize(bytes) -> Option<Icon>`（32×32 PNG，16pt 图片）
- 自检钩子：`debug_set_offline_fetch(Option<Box<dyn Fn(&str) -> Option<Vec<u8>>>)`（返回 None 表示请求失败）

- [x] **Step 1: 扩展 `favicon_selftest.rs`**：真实 HTTP 下标签页取到图标后，`debug_site_state(page_url) == "ready"`；
  再打开一个同站点的标签，提交后（未加载完）标签已有图标（先不取）。

- [x] **Step 2: 跑确认失败 → 实现 → 通过**

---

### Task 6: 历史条目显示图标

**Files:**
- Modify: `crates/shell-macos/src/history_panel.rs`

- [x] **Step 1: 写失败的单测**（`layout_tests`）

```rust
#[test]
fn row_places_icon_before_text() {
    // 浏览：图标在最左，文字右移；编辑：勾选框 → 图标 → 文字
    assert_eq!(row_x(false), (16.0, 42.0));
    assert_eq!(row_x(true), (42.0, 68.0));
    let (icon_x, text_x) = row_x(true);
    assert!(icon_x >= PAD + CHECK && text_x - (icon_x + ICON) >= 10.0);
}
```

- [x] **Step 2: 失败 → 实现（`draw_list` 里画图标，文字与截断宽度按 `row_x`）→ 通过**

---

### Task 7: 收藏列表显示图标

**Files:**
- Modify: `crates/shell-macos/src/bookmarks_panel.rs`

- [x] **Step 1: 写失败的单测**（`hit_tests`）

```rust
#[test]
fn row_places_icon_before_text() {
    assert_eq!(icon_x(false), 16.0);
    assert_eq!(text_x(false), 42.0);
    assert_eq!(icon_x(true), 42.0);
    assert_eq!(text_x(true), 68.0);
}
```

- [x] **Step 2: 失败 → 实现 → 通过**

---

### Task 8: 收藏栏按钮与溢出布局（纯函数 + 重建 / 重排）

**Files:**
- Create: `crates/shell-macos/src/bookmark_bar.rs`（纯函数）
- Modify: `crates/shell-macos/src/main.rs`、全部 example 的模块列表、`crates/shell-macos/src/shell.rs`
  （`refresh_bookmark_bar` 改为「每个收藏一个按钮 + 一个『»』」，新增 `layout_bookmark_bar`、`update_bookmark_bar_icons`；
  `apply_layout` 末尾调用 `layout_bookmark_bar`）

**Interfaces:**
- Produces: `bookmark_bar::{START_X, GAP, PAD_X, MAX_W, OVERFLOW_W, OVERFLOW_RIGHT}`,
  `bookmark_bar::button_width(content_w: f64) -> f64`、`bookmark_bar::layout(widths: &[f64], bar_w: f64) -> Layout`
  （`Layout { visible: Vec<(usize, f64)>, overflow_x: Option<f64> }`）

- [x] **Step 1: 写失败的单测**（`bookmark_bar.rs`；与文件里的最终版本一致）

> 实施时更正：原计划的样例在 400 宽下四个按钮其实放得下（右缘 380 < 392），与「全部放得下时不显示 »」矛盾；
> 预览后又把间距定成「留白 10 + 按钮间距 12」（见下方自查记录）。下面是最终用的测试：

```rust
#[test]
fn all_fit_has_no_overflow() {
    let lay = layout(&[80.0, 100.0, 60.0], 400.0);
    assert_eq!(lay.visible, vec![(0, 8.0), (1, 100.0), (2, 212.0)]);
    assert!(lay.overflow_x.is_none());
    // 没有收藏时也没有「»」
    assert!(layout(&[], 400.0).overflow_x.is_none());
}

#[test]
fn overflow_reserves_the_more_button_and_hides_the_rest() {
    // 400 宽：四个按钮占到 8+80+12+100+12+60+12+160=444，超过 400-8 → 要显示「»」
    let widths = [80.0, 100.0, 60.0, 160.0];
    let lay = layout(&widths, 400.0);
    assert_eq!(lay.overflow_x, Some(400.0 - 8.0 - 28.0));
    // 预留后上限是 400-8-28-12=352：前三个右缘 272 ≤ 352，第四个 444 > 352
    assert_eq!(lay.visible, vec![(0, 8.0), (1, 100.0), (2, 212.0)]);
    // 窗口变窄到 300：上限 252；第三个右缘 272 > 252
    assert_eq!(layout(&widths, 300.0).visible.len(), 2);
    // 再窄到 250：上限 202；第二个右缘 200 ≤ 202
    assert_eq!(layout(&widths, 250.0).visible.len(), 2);
    // 再窄到 180：上限 132；第二个右缘 200 > 132
    assert_eq!(layout(&widths, 180.0).visible.len(), 1);
    // 第一项就放不下：只剩「»」
    let lay = layout(&[900.0, 100.0], 300.0);
    assert!(lay.visible.is_empty() && lay.overflow_x.is_some());
}

#[test]
fn window_widening_brings_buttons_back() {
    let widths = [80.0, 100.0, 60.0, 160.0];
    // 够宽时四个全放下、「»」消失
    let lay = layout(&widths, 600.0);
    assert_eq!(lay.visible.len(), 4);
    assert!(lay.overflow_x.is_none());
    // 刚好放下：右缘与左缘对称留白（8 + 400 + 12×3 = 444 ≤ 452 - 8）
    assert!(layout(&widths, 452.0).overflow_x.is_none());
    assert!(layout(&widths, 451.0).overflow_x.is_some());
}
#[test]
fn button_width_is_content_plus_padding_capped() {
    assert_eq!(button_width(61.3), 72.0);
    assert_eq!(button_width(400.0), 240.0);
}
```

- [x] **Step 2: 失败 → 实现 → 通过**
- [x] **Step 3: 自检**（`bookmark_overflow_selftest.rs`）：34 条收藏、栏宽 1200 → 可见按钮数 = `layout` 的结果；
  窗口变窄 600 → 可见数变少、被隐藏的按钮 `isHidden`、「»」的可见性与 `overflow_x` 一致，再拉宽又放回来；
  图标到达前后按钮宽度不变

---

### Task 9: 「»」菜单（子菜单）与弹出

**Files:**
- Modify: `crates/shell-macos/src/shell.rs`（`rebuild_overflow_menu`、`show_bookmark_overflow`）、`crates/shell-macos/src/mac.rs`（动作 `liteBookmarkOverflow:`）

- [x] **Step 1: 自检加断言**：「»」菜单项数 = 放不下的收藏数；每项有图标、有子菜单；子菜单四项的标题与 tag 正确；
  通过 `NSApp.sendAction_to_from` 触发第 k 个子菜单的「在新标签页打开」→ 当前标签地址是对应收藏
- [x] **Step 2: 失败 → 实现 → 通过**

---

### Task 10: 隐私联动与收尾

**Files:**
- Modify: `crates/shell-macos/src/shell.rs`（`clear_history`、`set_history_enabled`）、`crates/shell-macos/src/settings.rs`（无需改：已调用 `set_history_enabled`）

- [x] **Step 1: Task 4 的自检里 4) 5) 两段已经写好，此时应通过；未通过则修**
- [x] **Step 2: 预览图**：历史 / 收藏列表（`--ignored` 预览测试）与收藏栏（自检里用 `cacheDisplayInRect_toBitmapImageRep` 出图），逐张看图核对
- [x] **Step 3: 全量回归**：`cargo test --workspace --all-targets`、全部不上屏自检、`cargo build --release`、零警告、`git diff --check`

---

## 自查记录

- 规格覆盖：存储（Task 1–3）、内存与取图（Task 4–5）、标签页联动（Task 5）、历史 / 收藏条目（Task 6–7）、
  收藏栏与溢出菜单（Task 8–9）、隐私联动（Task 4 自检 + Task 10）、验证（各任务 + Task 10）。
- 类型一致：`site_key` 返回 `Option<String>`；`IconStore::put(site, png, ts) -> bool`；`favicon::site_icon` 返回
  `Option<Retained<NSImage>>`；`bookmark_bar::layout` 返回 `Layout`。
- 与规格的差异：无。

**实施中与计划的出入（都已回归验证）**：

- Task 3–5：`handle_site` 的状态机用 `site.clone()` 构造下一步的 `Job`，收尾仍借用原 `site`；`site_icon` 对
  「正在取 / 本次会话已失败」的站点不再排队；`finish_site` 拆成 `remember_icon`（进内存，不依赖 Shell）+
  `persist_icon`（落盘规则才要 Shell），列表的离屏预览因此能画出真图标。
- Task 5：`normalize` 按「等比缩进 32×32 画布」实现——小图标（16×16）也放大填满。我先写成了「不放大」，
  预览里真图标只有 8pt，单测 `small_icons_fill_the_canvas` 守着。
- Task 7：收藏列表的行图标最初漏了行偏移（三行的图标全画在第一行），预览发现，`row_places_icon_before_text` 补了逐行断言。
- Task 8：见上面更正。按钮 cell 设 `ByTruncatingTail`（默认居中裁切，长标题两头被切）。
- Task 9：自检装的是正式的 `LiteAppDelegate` 的子类 `QuietDelegate`（只屏蔽 `createApplication:`）——
  不装 delegate 时窗口尺寸变化的通知、菜单动作都没有目标，「目标是 app delegate」是空对空才通过的。
- 预览：列表预览测试改用 `favicon::preview_support::{TempHome, load_icons}`（临时 HOME + 离线图标，不碰真实图标库、不联网）；
  收藏栏预览 `LITE_BMBAR_PNG=1 cargo run -p shell-macos --example bookmark_overflow_selftest` 出 `/tmp/lite-bookmark-bar-{1200,600,tail}.png`。
- 回归（2026-12-06）：`cargo test --workspace --all-targets` 全过、零警告；不上屏自检全过；release（主程序 + examples）零警告；`git diff --check` 干净。
