//! 收藏夹：数据模型 + 加密持久化（迁自原 bookmarks.rs，格式不变）。
//! 收藏栏 UI 在各平台壳内（Linux: bookmarks_bar.rs；macOS: shell.rs）。

use crate::crypto::{b64_decode, b64_encode, xor_stream};
use std::cell::RefCell;
use std::rc::Rc;

// ---- 数据模型 ----

#[derive(Clone)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

pub struct Bookmarks {
    list: RefCell<Vec<Bookmark>>,
}

impl Bookmarks {
    pub fn new() -> Rc<Bookmarks> {
        let bs = Rc::new(Bookmarks { list: RefCell::new(Vec::new()) });
        bs.load();
        bs
    }

    fn load(&self) {
        let p = crate::paths::config_dir();
        let file = p.join("bookmarks.dat");
        let Ok(raw) = std::fs::read_to_string(&file) else { return };
        let Some(payload) = raw.strip_prefix("LBMK1:") else { return };
        let Some(plain) = b64_decode(payload).and_then(|d| xor_stream(&d).into_utf8_ok()) else {
            eprintln!("[bm] bookmarks.dat 解密失败，忽略");
            return;
        };
        let mut v = Vec::new();
        for line in plain.lines() {
            // 行格式：url\ttitle（url 无制表符，title 可能有）
            if let Some((url, title)) = line.split_once('\t') {
                if !url.is_empty() {
                    v.push(Bookmark { title: title.to_string(), url: url.to_string() });
                }
            }
        }
        *self.list.borrow_mut() = v;
    }

    fn save(&self) {
        let text: String = self
            .list
            .borrow()
            .iter()
            .map(|b| format!("{}\t{}\n", b.url, b.title))
            .collect();
        let enc = format!("LBMK1:{}", b64_encode(&xor_stream(text.as_bytes())));
        let _ = std::fs::write(crate::paths::config_dir().join("bookmarks.dat"), enc);
    }

    pub fn contains(&self, url: &str) -> bool {
        self.list.borrow().iter().any(|b| b.url == url)
    }

    pub fn all(&self) -> Vec<Bookmark> {
        self.list.borrow().clone()
    }

    /// 切换收藏状态。返回 true=已收藏，false=已取消。
    pub fn toggle(&self, url: &str, title: &str) -> bool {
        let mut l = self.list.borrow_mut();
        if let Some(pos) = l.iter().position(|b| b.url == url) {
            l.remove(pos);
            drop(l);
            self.save();
            false
        } else {
            let t = if title.trim().is_empty() { url.to_string() } else { title.to_string() };
            l.push(Bookmark { title: t, url: url.to_string() });
            drop(l);
            self.save();
            true
        }
    }

    pub fn rename(&self, url: &str, new_title: &str) {
        let mut l = self.list.borrow_mut();
        if let Some(b) = l.iter_mut().find(|b| b.url == url) {
            b.title = new_title.to_string();
        }
        drop(l);
        self.save();
    }

    /// 同时修改网址和标题；返回 Err 说明失败原因（网址与其它收藏重复等）
    pub fn update(&self, old_url: &str, new_url: &str, new_title: &str) -> Result<(), &'static str> {
        let mut l = self.list.borrow_mut();
        let Some(pos) = l.iter().position(|b| b.url == old_url) else {
            return Err("找不到这条收藏");
        };
        let new_url = if new_url.trim().is_empty() { old_url } else { new_url.trim() };
        if new_url != old_url && l.iter().enumerate().any(|(i, b)| i != pos && b.url == new_url) {
            return Err("这个网址已经在收藏里了");
        }
        let title = if new_title.trim().is_empty() { new_url } else { new_title.trim() };
        l[pos] = Bookmark {
            title: title.to_string(),
            url: new_url.to_string(),
        };
        drop(l);
        self.save();
        Ok(())
    }

    pub fn remove(&self, url: &str) {
        self.toggle(url, ""); // toggle 对已存在项即删除
    }

    /// 添加（已存在则不改动）。返回是否新增。
    pub fn add(&self, url: &str, title: &str) -> bool {
        if self.contains(url) {
            return false;
        }
        let t = if title.trim().is_empty() {
            url.to_string()
        } else {
            title.to_string()
        };
        self.list.borrow_mut().push(Bookmark {
            title: t,
            url: url.to_string(),
        });
        self.save();
        true
    }

    /// 上移一位。返回是否移动。
    pub fn move_up(&self, url: &str) -> bool {
        let mut l = self.list.borrow_mut();
        if let Some(pos) = l.iter().position(|b| b.url == url) {
            if pos > 0 {
                l.swap(pos, pos - 1);
                drop(l);
                self.save();
                return true;
            }
        }
        false
    }

    /// 下移一位。返回是否移动。
    pub fn move_down(&self, url: &str) -> bool {
        let mut l = self.list.borrow_mut();
        if let Some(pos) = l.iter().position(|b| b.url == url) {
            if pos + 1 < l.len() {
                l.swap(pos, pos + 1);
                drop(l);
                self.save();
                return true;
            }
        }
        false
    }

    /// 批量删除
    pub fn remove_many(&self, urls: &[String]) {
        let set: std::collections::HashSet<&str> =
            urls.iter().map(|s| s.as_str()).collect();
        self.list.borrow_mut().retain(|b| !set.contains(b.url.as_str()));
        self.save();
    }
}

/// b64/xor 中转：&Vec<u8> → Option<String>
trait IntoUtf8 {
    fn into_utf8_ok(self) -> Option<String>;
}
impl IntoUtf8 for Vec<u8> {
    fn into_utf8_ok(self) -> Option<String> {
        String::from_utf8(self).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_roundtrip_in_temp_dir() {
        // 用临时 HOME 隔离真实用户数据
        let _home = crate::paths::test_support::TempHome::new("bookmarks");
        let bs = Bookmarks::new();
        assert!(!bs.contains("https://a.example/"));
        assert!(bs.toggle("https://a.example/", "A"));
        assert!(bs.contains("https://a.example/"));
        // 重新加载验证持久化
        let bs2 = Bookmarks::new();
        assert!(bs2.contains("https://a.example/"));
        assert!(!bs2.toggle("https://a.example/", ""));
        assert!(bs2.all().is_empty());
    }

    #[test]
    fn add_move_and_bulk_remove() {
        let _home = crate::paths::test_support::TempHome::new("bookmarks-ops");
        let bs = Bookmarks::new();
        assert!(bs.add("https://a.example/", "A"));
        assert!(!bs.add("https://a.example/", "A2")); // 已存在不改
        assert!(bs.add("https://b.example/", "B"));
        assert!(bs.add("https://c.example/", "C"));
        // 下移 A：A B C -> B A C
        assert!(bs.move_down("https://a.example/"));
        let order: Vec<String> = bs.all().into_iter().map(|b| b.title).collect();
        assert_eq!(order, vec!["B", "A", "C"]);
        // 上移 A：B A C -> A B C
        assert!(bs.move_up("https://a.example/"));
        let order: Vec<String> = bs.all().into_iter().map(|b| b.title).collect();
        assert_eq!(order, vec!["A", "B", "C"]);
        // 顶部不能再上移、底部不能再下移
        assert!(!bs.move_up("https://a.example/"));
        assert!(!bs.move_down("https://c.example/"));
        // 批量删除 A、C
        bs.remove_many(&["https://a.example/".into(), "https://c.example/".into()]);
        let order: Vec<String> = bs.all().into_iter().map(|b| b.title).collect();
        assert_eq!(order, vec!["B"]);
        // 持久化：重新加载仍是 B
        let bs2 = Bookmarks::new();
        assert_eq!(bs2.all().len(), 1);
        assert_eq!(bs2.all()[0].title, "B");
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    fn tmp() -> crate::paths::test_support::TempHome {
        crate::paths::test_support::TempHome::new("bookmarks-update")
    }

    #[test]
    fn update_url_and_title() {
        let _h = tmp();
        let b = Bookmarks::new();
        assert!(b.add("https://a.example/", "A"));
        assert!(b.add("https://b.example/", "B"));
        assert!(b.update("https://a.example/", "https://c.example/", "C").is_ok());
        let all = b.all();
        assert_eq!(all[0].url, "https://c.example/");
        assert_eq!(all[0].title, "C");
        // 改成已存在的网址会被拒绝
        assert!(b.update("https://c.example/", "https://b.example/", "X").is_err());
        // 空标题回退为网址
        assert!(b.update("https://c.example/", "https://c.example/", "").is_ok());
        assert_eq!(b.all()[0].title, "https://c.example/");
    }
}
