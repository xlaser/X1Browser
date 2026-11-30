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

    pub fn remove(&self, url: &str) {
        self.toggle(url, ""); // toggle 对已存在项即删除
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