//! 站点图标库：每个站点一条图标（站点与图标内容都加密），供收藏夹、收藏栏、历史共用。
//!
//! 磁盘上只有密文：用 SQLite 查看器打开 `icons.db` 看不到任何站点，也看不到图片。
//! 站点标识是 `scheme://host[:port]`，同一站点的所有页面共用一条图标。
//! 用的密钥是从本机数据密钥派生的子密钥，所以同一网址在这里、在历史库、在收藏夹里的密文互不相同。

use crate::secure::{self, Key};
use crate::sqlite::{Db, Step};
use std::path::{Path, PathBuf};

/// 最多保留的站点数（超出按最近写入时间淘汰）
pub const MAX_ICONS: usize = 1000;
/// 单张图标（32×32 PNG）的上限
pub const MAX_PNG_BYTES: usize = 64 * 1024;

fn db_path() -> PathBuf {
    crate::paths::config_dir().join("icons.db")
}

fn set_private_permissions(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置 {} 权限失败：{e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 从库里读出的一条图标
pub struct StoredIcon {
    pub site: String,
    pub png: Vec<u8>,
    /// Unix 秒
    pub ts: i64,
}

/// 站点图标库（`icons.db`）
pub struct IconStore {
    db: Db,
    /// 加密站点与图标内容
    key: Key,
    /// 盲索引：库里只存 HMAC，用来等值查找，还原不出站点
    index_key: Key,
    path: PathBuf,
}

impl IconStore {
    pub fn open() -> Result<IconStore, String> {
        let data = secure::load_or_create_key().map_err(|e| format!("生成图标库密钥失败：{e}"))?;
        // 派生标签属于落盘格式（已加密的图标库靠它解密/建索引），不能改
        let key = data.derive(b"litebrowser-site-icons-v1");
        let index_key = data.derive(b"litebrowser-site-icons-index-v1");
        let path = db_path();
        let db = Db::open(&path)?;
        set_private_permissions(&path)?;
        db.exec(
            "CREATE TABLE IF NOT EXISTS icons (\
                 tag BLOB PRIMARY KEY,\
                 site BLOB NOT NULL,\
                 png BLOB NOT NULL,\
                 ts INTEGER NOT NULL\
             );\
             PRAGMA secure_delete=ON;",
        )?;
        Ok(IconStore {
            db,
            key,
            index_key,
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 写入（同一站点覆盖）。超过上限时淘汰最久没写入的站点。
    /// 兼容原接口；调用方需要错误原因时使用 `try_put`。
    pub fn put(&self, site: &str, png: &[u8], ts: i64) -> bool {
        match self.try_put(site, png, ts) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("网站图标写入失败：{e}");
                false
            }
        }
    }

    pub fn try_put(&self, site: &str, png: &[u8], ts: i64) -> Result<(), String> {
        if site.is_empty() || png.is_empty() {
            return Err("站点或图标为空".into());
        }
        if png.len() > MAX_PNG_BYTES {
            return Err(format!("图标超过 {MAX_PNG_BYTES} 字节上限"));
        }
        let tag = self.index_key.mac(site.as_bytes());
        let enc_site = self.key.encrypt(site.as_bytes());
        let enc_png = self.key.encrypt(png);
        self.transaction(|| {
            let mut st = self.db.prepare(
                "INSERT OR REPLACE INTO icons(tag, site, png, ts) VALUES(?, ?, ?, ?)",
            )?;
            st.bind_blob(1, &tag)?;
            st.bind_blob(2, &enc_site)?;
            st.bind_blob(3, &enc_png)?;
            st.bind_i64(4, ts)?;
            if !matches!(st.step()?, Step::Done) {
                return Err("图标插入意外返回数据行".into());
            }
            drop(st);
            self.trim(MAX_ICONS)
        })
    }

    /// 容量清理也是写入的一部分；prepare / bind / step 任一失败都不能返回成功。
    fn trim(&self, max: usize) -> Result<(), String> {
        let mut st = self.db.prepare(
            "DELETE FROM icons WHERE tag NOT IN (\
                 SELECT tag FROM icons ORDER BY ts DESC, rowid DESC LIMIT ?\
             )",
        )?;
        st.bind_i64(1, max as i64)?;
        if matches!(st.step()?, Step::Done) {
            Ok(())
        } else {
            Err("图标容量清理意外返回数据行".into())
        }
    }

    fn transaction<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.db.exec("BEGIN IMMEDIATE;")?;
        match f() {
            Ok(value) => match self.db.exec("COMMIT;") {
                Ok(()) => Ok(value),
                Err(e) => {
                    let _ = self.db.exec("ROLLBACK;");
                    Err(format!("提交图标事务失败：{e}"))
                }
            },
            Err(e) => {
                let _ = self.db.exec("ROLLBACK;");
                Err(e)
            }
        }
    }

    /// 全部图标，最近写入的在前。解不开的行（比如换过密钥）直接跳过。
    pub fn load_all(&self) -> Vec<StoredIcon> {
        let mut out = Vec::new();
        let Ok(mut st) = self
            .db
            .prepare("SELECT site, png, ts FROM icons ORDER BY ts DESC, rowid DESC")
        else {
            return out;
        };
        while let Ok(Step::Row) = st.step() {
            let Some(site) = self.decrypt_site(&st.column_blob(0)) else {
                continue;
            };
            let Some(png) = self.key.decrypt(&st.column_blob(1)) else {
                continue;
            };
            out.push(StoredIcon {
                site,
                png,
                ts: st.column_i64(2),
            });
        }
        out
    }

    /// 只保留 `keep` 认可的站点，返回删除的条数。
    /// 解不开的行不知道是哪个站点，一并删除。兼容原接口；错误原因见 `try_retain`。
    pub fn retain(&self, keep: impl Fn(&str) -> bool) -> usize {
        match self.try_retain(keep) {
            Ok(removed) => removed,
            Err(e) => {
                eprintln!("网站图标隐私清理失败：{e}");
                0
            }
        }
    }

    pub fn try_retain(&self, keep: impl Fn(&str) -> bool) -> Result<usize, String> {
        let mut drop = Vec::new();
        {
            let mut st = self.db.prepare("SELECT tag, site FROM icons")?;
            loop {
                match st.step()? {
                    Step::Row => {
                        let tag = st.column_blob(0);
                        let site = self.decrypt_site(&st.column_blob(1));
                        if !site.is_some_and(|site| keep(&site)) {
                            drop.push(tag);
                        }
                    }
                    Step::Done => break,
                }
            }
        }
        if drop.is_empty() {
            return Ok(0);
        }
        let removed = drop.len();
        self.transaction(|| {
            for tag in &drop {
                let mut st = self.db.prepare("DELETE FROM icons WHERE tag=?")?;
                st.bind_blob(1, tag)?;
                if !matches!(st.step()?, Step::Done) {
                    return Err("图标逐条删除意外返回数据行".into());
                }
            }
            Ok(())
        })?;
        self.db
            .exec("VACUUM;")
            .map_err(|e| format!("图标清理后压缩数据库失败：{e}"))?;
        Ok(removed)
    }

    /// 兼容原接口；需要发现清理失败时调用 `try_clear`。
    pub fn clear(&self) {
        if let Err(e) = self.try_clear() {
            eprintln!("网站图标库清空失败：{e}");
        }
    }

    pub fn try_clear(&self) -> Result<(), String> {
        self.transaction(|| self.db.exec("DELETE FROM icons;"))?;
        self.db
            .exec("VACUUM;")
            .map_err(|e| format!("图标清空后压缩数据库失败：{e}"))
    }

    pub fn count(&self) -> usize {
        let Ok(mut st) = self.db.prepare("SELECT COUNT(*) FROM icons") else {
            return 0;
        };
        match st.step() {
            Ok(Step::Row) => st.column_i64(0).max(0) as usize,
            _ => 0,
        }
    }

    fn decrypt_site(&self, blob: &[u8]) -> Option<String> {
        String::from_utf8(self.key.decrypt(blob)?).ok()
    }
}

/// 网址 → 站点标识 `scheme://host[:port]`：scheme、host 小写，去掉用户信息和默认端口。
/// 只认 http / https，没有主机的（about:、data:、file: 等）返回 None。
pub fn site_key(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    // 主机部分到第一个 / ? # 为止
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    // 去掉 user:pass@
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port): (String, &str) = if let Some(after) = authority.strip_prefix('[') {
        // IPv6 字面量：[::1]:8080
        let close = after.find(']')?;
        (
            format!("[{}]", after[..close].to_ascii_lowercase()),
            after[close + 1..].strip_prefix(':').unwrap_or(""),
        )
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_ascii_lowercase(), port),
            None => (authority.to_ascii_lowercase(), ""),
        }
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return None;
    }
    let default = matches!((scheme.as_str(), port), ("http", "80") | ("https", "443"));
    let port = if port.is_empty() || default {
        None
    } else if port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok() {
        Some(port)
    } else {
        return None;
    };
    Some(match port {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

/// 站点根目录下的默认图标地址
pub fn icon_url(site: &str) -> String {
    format!("{site}/favicon.ico")
}

/// 只解析页面开头的这么多字节：`<link rel=icon>` 都在 `<head>` 里
const HTML_SCAN_BYTES: usize = 64 * 1024;

/// 从 HTML 里找声明的网站图标地址（`<link rel=icon …>` 的 href，原样，不去重解引用）。
/// 打分规则与标签页注入的脚本一致，分高的在前；`&amp;` 还原成 `&`；去重、去空。
pub fn declared_icon_hrefs(html: &str) -> Vec<String> {
    let mut end = HTML_SCAN_BYTES.min(html.len());
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let head = &html[..end];
    let mut links: Vec<(u8, String)> = Vec::new();
    let bytes = head.as_bytes();
    let mut i = 0;
    let mut raw_text: Option<&'static [u8]> = None;
    while i < bytes.len() {
        if let Some(name) = raw_text {
            // 原始文本里只有匹配的结束标签能恢复普通扫描；其余 '<link' 都只是文本。
            if tag_start(bytes, i, name, true) {
                let Some((_, next)) = tag_text(bytes, i, name.len() + 2) else {
                    break;
                };
                i = next;
                raw_text = None;
            } else {
                i += 1;
            }
            continue;
        }
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = comment_end(bytes, i + 4);
            continue;
        }
        if tag_start(bytes, i, b"plaintext", false) {
            break;
        }
        if let Some(name) = raw_text_tag_at(bytes, i) {
            let Some((_, next)) = tag_text(bytes, i, name.len() + 1) else {
                break;
            };
            i = next;
            raw_text = Some(name);
            continue;
        }
        if !tag_start(bytes, i, b"link", false) {
            i += 1;
            continue;
        }
        let Some((tag, next)) = tag_text(bytes, i, 5) else {
            break;
        };
        i = next;
        let attrs = Attrs::new(tag);
        let (Some(rel), Some(href)) = (attrs.get(b"rel"), attrs.get(b"href")) else {
            continue;
        };
        let rel = rel.to_ascii_lowercase();
        let tokens: Vec<&str> = rel.split_whitespace().collect();
        let icon = tokens.iter().any(|t| {
            matches!(
                *t,
                "icon" | "apple-touch-icon" | "apple-touch-icon-precomposed"
            )
        });
        if !icon {
            continue;
        }
        let sizes = attrs.get(b"sizes").unwrap_or_default().to_ascii_lowercase();
        let sizes = sizes.trim();
        let score = if rel.contains("apple-touch-icon") {
            1
        } else if sizes == "any" {
            5
        } else if sizes.split_whitespace().any(|s| s == "32x32") {
            4
        } else if sizes.split_whitespace().any(|s| s == "16x16") {
            3
        } else {
            2
        };
        let href = href.replace("&amp;", "&").trim().to_string();
        if !href.is_empty() {
            links.push((score, href));
        }
    }
    links.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let mut out: Vec<String> = Vec::new();
    for (_, href) in links {
        if !out.contains(&href) {
            out.push(href);
        }
    }
    out
}

/// HTML 原始文本元素：其中的标记不应被当成页面声明。
const RAW_TEXT_TAGS: &[&[u8]] = &[
    b"script",
    b"style",
    b"textarea",
    b"title",
    b"xmp",
    b"iframe",
    b"noembed",
    b"noscript",
];

/// `start` 是否是指定标签的开头；标签名后必须是空白、`/` 或 `>`。
fn tag_start(bytes: &[u8], start: usize, name: &[u8], closing: bool) -> bool {
    let name_at = start + if closing { 2 } else { 1 };
    if bytes.get(start) != Some(&b'<')
        || (closing && bytes.get(start + 1) != Some(&b'/'))
        || bytes.len() < name_at + name.len()
    {
        return false;
    }
    if !bytes[name_at..name_at + name.len()].eq_ignore_ascii_case(name) {
        return false;
    }
    matches!(
        bytes.get(name_at + name.len()).copied(),
        None | Some(b' ')
            | Some(b'\t')
            | Some(b'\n')
            | Some(b'\r')
            | Some(b'/')
            | Some(b'>')
    )
}

fn raw_text_tag_at(bytes: &[u8], start: usize) -> Option<&'static [u8]> {
    RAW_TEXT_TAGS
        .iter()
        .copied()
        .find(|name| tag_start(bytes, start, name, false))
}

/// 返回 HTML 注释之后的位置；未闭合的注释占满余下扫描区。
fn comment_end(bytes: &[u8], mut i: usize) -> usize {
    while i + 3 <= bytes.len() {
        if bytes[i..i + 3] == *b"-->" {
            return i + 3;
        }
        i += 1;
    }
    bytes.len()
}

/// 标签名之后到 `>` 之间的文本（引号里的 > 不算结束），以及 `>` 之后的位置。
/// `marker_len` 是 `<link`、`</script` 这类开头标记的字节数。
fn tag_text(bytes: &[u8], start: usize, marker_len: usize) -> Option<(&str, usize)> {
    let body = start + marker_len;
    let mut i = body;
    let mut quote = 0u8;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            let text = std::str::from_utf8(&bytes[body..i]).ok()?;
            return Some((text, i + 1));
        }
        i += 1;
    }
    None
}

/// 标签里的属性：名字不分大小写，值可以带单/双引号或不带
struct Attrs<'a>(&'a str);

impl<'a> Attrs<'a> {
    fn new(tag: &'a str) -> Self {
        Attrs(tag)
    }

    fn get(&self, name: &[u8]) -> Option<&'a str> {
        let text = self.0;
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let name_start = i;
            while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let attr_name = &bytes[name_start..i];
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut value = "";
            if bytes.get(i) == Some(&b'=') {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let value_start = i;
                if matches!(bytes.get(i), Some(b'"') | Some(b'\'')) {
                    let q = bytes[i];
                    i += 1;
                    let inner = i;
                    while i < bytes.len() && bytes[i] != q {
                        i += 1;
                    }
                    value = &text[inner..i];
                    i = (i + 1).min(bytes.len());
                } else {
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    value = &text[value_start..i];
                }
            }
            if attr_name.eq_ignore_ascii_case(name) {
                return Some(value);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_key_normalizes_and_rejects() {
        assert_eq!(
            site_key("https://GitHub.com:443/xlaser/X1Browser?tab=1#readme").as_deref(),
            Some("https://github.com")
        );
        assert_eq!(
            site_key("http://Example.com:8080/a").as_deref(),
            Some("http://example.com:8080")
        );
        assert_eq!(
            site_key("https://user:pw@Mail.Example.com/").as_deref(),
            Some("https://mail.example.com")
        );
        assert_eq!(
            site_key("http://[::1]:8080/").as_deref(),
            Some("http://[::1]:8080")
        );
        for bad in [
            "about:blank",
            "data:text/html,hi",
            "ftp://x.com/",
            "https:///path",
            "file:///tmp/a",
            "http://host:abc/",
            "",
        ] {
            assert!(site_key(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn icon_url_is_site_root_favicon() {
        assert_eq!(
            icon_url("https://example.com"),
            "https://example.com/favicon.ico"
        );
        assert_eq!(
            icon_url("http://example.com:8080"),
            "http://example.com:8080/favicon.ico"
        );
    }

    #[test]
    fn declared_icons_ignore_comments_and_raw_text() {
        let html = r#"<head>
<!-- <link rel="icon" href="/comment.png"> -->
<script>const fake = "<link rel='icon' href='/js-string.png'>";</script>
<script><link rel="icon" href="/script-tag.png"></script>
<style>.x::before { content: "<link rel=icon href=/style.png>"; }</style>
<textarea><link rel="icon" href="/textarea.png"></textarea>
<title><link rel="icon" href="/title.png"></title>
<link rel="icon" href="/real.png">
</head>"#;
        assert_eq!(declared_icon_hrefs(html), ["/real.png"]);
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
        assert_eq!(
            declared_icon_hrefs(html),
            vec![
                "any.svg".to_string(),    // sizes=any 5 分
                "a.png&x=1".to_string(),  // 32x32 4 分；&amp; 已还原；重复的去掉
                "/old.ico".to_string(),   // shortcut icon 含 icon，2 分
                "/touch.png".to_string()  // apple-touch-icon 1 分
            ]
        );
        // 只看前 64 KiB
        let far = format!(
            "{}<link rel=\"icon\" href=\"/late.png\">",
            "x".repeat(70 * 1024)
        );
        assert!(declared_icon_hrefs(&far).is_empty());
        assert!(declared_icon_hrefs("<link rel=\"icon\">").is_empty());
        assert!(declared_icon_hrefs("<link rel=\"icon\" href=\"  \">").is_empty());
    }

    fn tiny_png() -> Vec<u8> {
        vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4]
    }

    fn read_all_blobs(db: &Db, sql: &str, col: usize) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut st = db.prepare(sql).expect("prepare");
        while let Ok(Step::Row) = st.step() {
            out.push(st.column_blob(col as i32));
        }
        out
    }

    #[test]
    fn store_roundtrips_without_plaintext() {
        let _home = crate::paths::test_support::TempHome::new("icons");
        let store = IconStore::open().expect("icons.db");
        assert_eq!(store.count(), 0);
        assert!(store.put("https://very-secret-site.example", &tiny_png(), 1_000));
        assert!(store.put("https://example.org", &tiny_png(), 2_000));
        // 同站点覆盖
        assert!(store.put("https://very-secret-site.example", &[9, 9, 9, 137], 3_000));
        assert_eq!(store.count(), 2);
        let rows = store.load_all();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].site, "https://very-secret-site.example"); // 新的在前
        assert_eq!(rows[0].png, vec![9, 9, 9, 137]);
        assert_eq!(rows[1].site, "https://example.org");

        // 库文件（含 WAL/SHM）里既没有站点明文，也没有明文的 PNG
        let path = store.path().to_path_buf();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        for p in [
            path.clone(),
            path.with_extension("db-wal"),
            path.with_extension("db-shm"),
        ] {
            if let Ok(bytes) = std::fs::read(&p) {
                assert!(
                    !bytes.windows(11).any(|w| w == b"very-secret"),
                    "{} 里出现了站点明文",
                    p.display()
                );
                assert!(
                    !bytes
                        .windows(8)
                        .any(|w| w == &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
                    "{} 里出现了明文 PNG",
                    p.display()
                );
            }
        }
        drop(store);
        // 重新打开仍能读回
        let rows = IconStore::open().unwrap().load_all();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].png, tiny_png());
    }

    #[test]
    fn icon_rows_use_their_own_keys() {
        let _home = crate::paths::test_support::TempHome::new("icons-cipher");
        let data = secure::load_or_create_key().unwrap();
        let icon_key = data.derive(b"litebrowser-site-icons-v1");
        let index_key = data.derive(b"litebrowser-site-icons-index-v1");
        let site = "https://example.com";

        let store = IconStore::open().unwrap();
        store.put(site, &tiny_png(), 1);
        store.put("https://example.org", &tiny_png(), 2);
        let (tags, sites, pngs) = (
            read_all_blobs(&store.db, "SELECT tag FROM icons ORDER BY ts", 0),
            read_all_blobs(&store.db, "SELECT site FROM icons ORDER BY ts", 0),
            read_all_blobs(&store.db, "SELECT png FROM icons ORDER BY ts", 0),
        );
        assert_eq!(tags[0], index_key.mac(site.as_bytes())); // 盲索引可重算，才能等值查找
        assert_eq!(
            icon_key.decrypt(&sites[0]).as_deref(),
            Some(site.as_bytes())
        );
        assert_eq!(
            icon_key.decrypt(&pngs[0]).as_deref(),
            Some(tiny_png().as_slice())
        );
        // 历史用的数据密钥解不开图标行；同一站点再写一次，密文又变（随机 IV）
        assert!(data.decrypt(&sites[0]).is_none());
        store.put(site, &tiny_png(), 3);
        let again = read_all_blobs(&store.db, "SELECT site FROM icons ORDER BY ts LIMIT 1", 0);
        assert_ne!(again[0], sites[0]);
        assert_eq!(store.count(), 2);
    }

    #[test]
    fn icon_ciphertext_never_matches_history_for_the_same_text() {
        let _home = crate::paths::test_support::TempHome::new("icons-vs-history");
        let text = b"https://example.com/";
        let history = crate::history::History::open().unwrap();
        history.add(std::str::from_utf8(text).unwrap(), "t", 1);
        let store = IconStore::open().unwrap();
        store.put(std::str::from_utf8(text).unwrap(), &tiny_png(), 1);
        let history_db = Db::open(&crate::paths::config_dir().join("history.db")).unwrap();
        let hist_cipher = read_all_blobs(&history_db, "SELECT url FROM history", 0).remove(0);
        let icon_cipher = read_all_blobs(&store.db, "SELECT site FROM icons", 0).remove(0);
        // 两边明文完全相同，密文也不同
        assert_ne!(hist_cipher, icon_cipher);
        let keys = secure::load_or_create_key().unwrap();
        assert_eq!(keys.decrypt(&hist_cipher).as_deref(), Some(&text[..]));
        assert!(keys.decrypt(&icon_cipher).is_none());
    }

    #[test]
    fn store_caps_retains_and_clears() {
        let _home = crate::paths::test_support::TempHome::new("icons-cap");
        let store = IconStore::open().unwrap();
        for i in 0..(MAX_ICONS + 5) {
            assert!(store.put(&format!("https://s{i}.example"), &tiny_png(), i as i64));
        }
        assert_eq!(store.count(), MAX_ICONS);
        // 最旧的被淘汰
        assert!(store
            .load_all()
            .iter()
            .all(|r| r.site != "https://s0.example"));
        assert!(!store.put("", &tiny_png(), 1));
        assert!(!store.put("https://x.example", &[], 1));
        assert!(!store.put("https://x.example", &vec![0u8; MAX_PNG_BYTES + 1], 1));

        let last_five = [
            "s1000.example",
            "s1001.example",
            "s1002.example",
            "s1003.example",
            "s1004.example",
        ];
        let removed = store.retain(|site| last_five.iter().any(|s| site.ends_with(s)));
        assert_eq!(removed, MAX_ICONS - 5);
        assert_eq!(store.count(), 5);
        assert_eq!(store.retain(|_| true), 0);
        store.clear();
        assert_eq!(store.count(), 0);
        assert!(store.load_all().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn permission_errors_are_returned() {
        let _home = crate::paths::test_support::TempHome::new("icons-permission-error");
        let missing = crate::paths::config_dir().join("missing-icons.db");
        assert!(set_private_permissions(&missing).is_err());
    }

    #[test]
    fn capacity_cleanup_errors_are_returned() {
        let _home = crate::paths::test_support::TempHome::new("icons-cap-error");
        let store = IconStore::open().unwrap();
        assert!(store.put("https://example.com", &tiny_png(), 1));
        store
            .db
            .exec("CREATE TRIGGER reject_icon_delete BEFORE DELETE ON icons \
                   BEGIN SELECT RAISE(FAIL, 'blocked'); END;")
            .unwrap();
        assert!(store.trim(0).is_err());
        assert_eq!(store.count(), 1);
    }

    #[test]
    fn privacy_cleanup_errors_rollback_and_are_returned() {
        let _home = crate::paths::test_support::TempHome::new("icons-privacy-error");
        let store = IconStore::open().unwrap();
        assert!(store.put("https://a.example", &tiny_png(), 1));
        assert!(store.put("https://b.example", &tiny_png(), 2));
        store
            .db
            .exec("CREATE TRIGGER reject_icon_delete BEFORE DELETE ON icons \
                   BEGIN SELECT RAISE(FAIL, 'blocked'); END;")
            .unwrap();
        assert!(store.try_retain(|_| false).is_err());
        assert_eq!(store.count(), 2, "逐条删除失败必须回滚整批清理");
        assert!(store.try_clear().is_err());
        assert_eq!(store.count(), 2, "清空失败不能报告成功");
    }
}
