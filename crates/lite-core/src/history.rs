//! 浏览历史：SQLite 存储，网址/标题逐字段加密（AES-256-CBC + HMAC）。
//!
//! 磁盘上只有密文：用字符串扫描工具或 SQLite 查看器打开 `history.db` 看不到
//! 任何网址。时间戳保留明文，用于按日期分组和清理。
//!
//! 条数上限由调用方控制（默认保留最近 5000 条），避免历史库无限增长。

use crate::secure::{self, Key};
use crate::sqlite::{Db, Step};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: i64,
    /// Unix 秒
    pub ts: i64,
    pub url: String,
    pub title: String,
}

pub struct History {
    db: Db,
    key: Key,
    path: PathBuf,
}

fn db_path() -> PathBuf {
    crate::paths::config_dir().join("history.db")
}

impl History {
    pub fn open() -> Result<History, String> {
        let key = secure::load_or_create_key()
            .map_err(|e| format!("生成历史加密密钥失败：{e}"))?;
        let path = db_path();
        let db = Db::open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        db.exec(
            "CREATE TABLE IF NOT EXISTS history (\
                 id INTEGER PRIMARY KEY AUTOINCREMENT,\
                 ts INTEGER NOT NULL,\
                 url BLOB NOT NULL,\
                 title BLOB NOT NULL\
             );\
             CREATE INDEX IF NOT EXISTS idx_history_ts ON history(ts DESC);\
             PRAGMA secure_delete=ON;",
        )?;
        Ok(History { db, key, path })
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// 记录一次访问。同一地址 60 秒内重复访问不重复写（刷新/重定向）。
    pub fn add(&self, url: &str, title: &str, ts: i64) -> bool {
        if url.is_empty() || url == "about:blank" || url.starts_with("data:") {
            return false;
        }
        // 最近一条：去重 + 标题变化时更新标题
        if let Ok(mut st) = self
            .db
            .prepare("SELECT id, ts, url FROM history ORDER BY ts DESC, id DESC LIMIT 1")
        {
            if let Ok(Step::Row) = st.step() {
                let last_ts = st.column_i64(1);
                let last_url = self.decrypt_str(&st.column_blob(2)).unwrap_or_default();
                if last_url == url && (ts - last_ts).abs() < 60 {
                    if !title.is_empty() {
                        let id = st.column_i64(0);
                        drop(st);
                        let enc_title = self.key.encrypt(title.as_bytes());
                        if let Ok(mut up) =
                            self.db.prepare("UPDATE history SET title=? WHERE id=?")
                        {
                            let _ = up.bind_blob(1, &enc_title);
                            let _ = up.bind_i64(2, id);
                            let _ = up.step();
                        }
                    }
                    return false;
                }
            }
        }
        let enc_url = self.key.encrypt(url.as_bytes());
        let enc_title = self.key.encrypt(title.as_bytes());
        let Ok(mut st) = self
            .db
            .prepare("INSERT INTO history(ts, url, title) VALUES(?, ?, ?)")
        else {
            return false;
        };
        let _ = st.bind_i64(1, ts);
        let _ = st.bind_blob(2, &enc_url);
        let _ = st.bind_blob(3, &enc_title);
        let written = matches!(st.step(), Ok(Step::Done));
        if written {
            self.trim(5000);
        }
        written
    }

    /// 最近 `limit` 条（按时间倒序）。时间戳只精确到秒：同一秒里的几条按写入的先后，
    /// 后写的（更新的）排前面
    pub fn recent(&self, limit: usize) -> Vec<Entry> {
        let Ok(mut st) = self.db.prepare(
            "SELECT id, ts, url, title FROM history ORDER BY ts DESC, id DESC LIMIT ?",
        ) else {
            return Vec::new();
        };
        let _ = st.bind_i64(1, limit as i64);
        self.collect(&mut st)
    }

    /// 搜索网址/标题（不区分大小写）。加密存储无法用 SQL LIKE，
    /// 在内存里解密最近 5000 条后过滤（本地历史量级足够快）。
    pub fn search(&self, query: &str, limit: usize) -> Vec<Entry> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.recent(limit);
        }
        let mut out = Vec::new();
        for e in self.recent(5000) {
            if e.url.to_lowercase().contains(&q) || e.title.to_lowercase().contains(&q) {
                out.push(e);
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn remove(&self, id: i64) {
        if let Ok(mut st) = self.db.prepare("DELETE FROM history WHERE id=?") {
            let _ = st.bind_i64(1, id);
            let _ = st.step();
        }
    }

    /// 批量删除（编辑模式多选）。事务提交，避免逐条写盘。
    pub fn remove_many(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let _ = self.db.exec("BEGIN IMMEDIATE;");
        for id in ids {
            if let Ok(mut st) = self.db.prepare("DELETE FROM history WHERE id=?") {
                let _ = st.bind_i64(1, *id);
                let _ = st.step();
            }
        }
        let _ = self.db.exec("COMMIT;");
    }

    /// 删除匹配黑名单规则（域名，*. 含子域）的记录；返回删除条数
    pub fn remove_matching(&self, rules: &[String]) -> usize {
        if rules.is_empty() {
            return 0;
        }
        let all = self.recent(usize::MAX);
        let ids: Vec<i64> = all
            .iter()
            .filter(|e| crate::whitelist::url_allowed(&e.url, rules))
            .map(|e| e.id)
            .collect();
        let n = ids.len();
        self.remove_many(&ids);
        n
    }

    pub fn clear(&self) {
        let _ = self.db.exec("DELETE FROM history; VACUUM;");
    }

    /// 清空历史，但保留白名单域名（`*.example.com` 含子域名）。
    /// 返回 (删除条数, 保留条数)。
    pub fn clear_except(&self, rules: &[String]) -> (usize, usize) {
        if rules.is_empty() {
            let n = self.count();
            self.clear();
            return (n, 0);
        }
        // url 加密存储，无法 SQL 过滤：解密后在内存里按域名筛选
        let all = self.recent(usize::MAX);
        let mut drop_ids = Vec::new();
        let mut kept = 0usize;
        for e in &all {
            if crate::whitelist::url_allowed(&e.url, rules) {
                kept += 1;
            } else {
                drop_ids.push(e.id);
            }
        }
        let removed = drop_ids.len();
        self.remove_many(&drop_ids);
        if removed > 0 {
            let _ = self.db.exec("VACUUM;");
        }
        (removed, kept)
    }

    pub fn count(&self) -> usize {
        let Ok(mut st) = self.db.prepare("SELECT COUNT(*) FROM history") else {
            return 0;
        };
        if let Ok(Step::Row) = st.step() {
            st.column_i64(0).max(0) as usize
        } else {
            0
        }
    }

    fn trim(&self, keep: usize) {
        if let Ok(mut st) = self.db.prepare(
            "DELETE FROM history WHERE id NOT IN (\
                 SELECT id FROM history ORDER BY ts DESC LIMIT ?\
             )",
        ) {
            let _ = st.bind_i64(1, keep as i64);
            let _ = st.step();
        }
    }

    fn collect(&self, st: &mut crate::sqlite::Stmt<'_>) -> Vec<Entry> {
        let mut out = Vec::new();
        while let Ok(Step::Row) = st.step() {
            let id = st.column_i64(0);
            let ts = st.column_i64(1);
            let url = self.decrypt_str(&st.column_blob(2)).unwrap_or_default();
            let title = self.decrypt_str(&st.column_blob(3)).unwrap_or_default();
            out.push(Entry { id, ts, url, title });
        }
        out
    }

    fn decrypt_str(&self, blob: &[u8]) -> Option<String> {
        let plain = self.key.decrypt(blob)?;
        String::from_utf8(plain).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> History {
        History::open().expect("history db")
    }

    #[test]
    fn add_query_search_remove_clear() {
        let _home = crate::paths::test_support::TempHome::new("history");
        let h = open();
        assert!(h.add("https://example.com/a", "Example A", 1_000));
        assert!(h.add("https://rust-lang.org/", "Rust", 2_000));
        assert!(h.add("https://example.com/b", "Example B", 3_000));

        let recent = h.recent(10);
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].url, "https://example.com/b");
        assert_eq!(recent[0].title, "Example B");

        let found = h.search("example", 10);
        assert_eq!(found.len(), 2);
        let found = h.search("rust", 10);
        assert_eq!(found.len(), 1);

        h.remove(found[0].id);
        assert_eq!(h.count(), 2);
        h.clear();
        assert_eq!(h.count(), 0);
        assert!(h.recent(10).is_empty());
    }

    #[test]
    fn remove_many_and_clear_except_whitelist() {
        let _home = crate::paths::test_support::TempHome::new("history-whitelist");
        let h = open();
        h.add("https://www.163.com/a", "网易 A", 1_000);
        h.add("https://163.com/b", "网易根域", 1_100);
        h.add("https://example.com/c", "Example", 1_200);
        h.add("https://www.deepseek.com/d", "DeepSeek", 1_300);

        // 批量删除两条
        let ids: Vec<i64> = h.recent(10).iter().take(2).map(|e| e.id).collect();
        h.remove_many(&ids);
        assert_eq!(h.count(), 2);

        h.add("https://example.com/e", "Example E", 1_400);
        // 白名单 *.163.com：网易两条都保留，其余删除
        let rules = crate::whitelist::parse("*.163.com");
        let (removed, kept) = h.clear_except(&rules);
        // 批量删除已去掉 deepseek/example.c，剩 163 两条 + example.e；白名单保留 163 两条
        assert_eq!(kept, 2);
        let urls: Vec<String> = h.recent(10).iter().map(|e| e.url.clone()).collect();
        assert!(urls.iter().all(|u| u.contains("163.com")));
        assert_eq!(removed, 1);

        // 空白名单 = 全清
        let (r2, k2) = h.clear_except(&[]);
        assert!(k2 == 0 && r2 >= 1);
        assert_eq!(h.count(), 0);
    }

    #[test]
    fn duplicate_within_a_minute_is_ignored() {
        let _home = crate::paths::test_support::TempHome::new("history-dedupe");
        let h = open();
        assert!(h.add("https://example.com/", "t1", 1_000));
        assert!(!h.add("https://example.com/", "t2", 1_030));
        assert!(h.add("https://example.com/", "t3", 1_100));
        assert_eq!(h.count(), 2);
        // 标题更新会反映到最近一条
        assert_eq!(h.recent(1)[0].title, "t3");
    }

    #[test]
    fn database_file_contains_no_plaintext_url() {
        let _home = crate::paths::test_support::TempHome::new("history-cipher");
        let h = open();
        let url = "https://very-secret-site.example/private?token=abc";
        h.add(url, "Secret Page", 1_000);
        let path = h.path().to_path_buf();
        // 主库 + WAL/SHM 都不能出现明文
        for p in [path.clone(), path.with_extension("db-wal"), path.with_extension("db-shm")] {
            if let Ok(bytes) = std::fs::read(&p) {
                assert!(
                    !bytes.windows(url.len()).any(|w| w == url.as_bytes()),
                    "{} 里出现了明文网址",
                    p.display()
                );
                assert!(
                    !bytes.windows(5).any(|w| w == b"Secret"),
                    "{} 里出现了明文标题",
                    p.display()
                );
            }
        }
        // 重新打开仍能正确解密
        drop(h);
        let h2 = open();
        let rows = h2.recent(10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, url);
        assert_eq!(rows[0].title, "Secret Page");
    }
}
