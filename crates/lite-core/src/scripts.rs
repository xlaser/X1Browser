//! 用户脚本：按域名匹配注入页面的自动化脚本（Tampermonkey 式，无 GM API）。
//! 明文存放：配置目录下 `scripts/` 文件夹，每个脚本一个 `<id>.js` 文件，
//! 元数据写在文件头部的 ==UserScript== 注释块里（@name / @match / @enabled / @run-at）。
//! 用户可以直接用外部编辑器改这些文件，重新打开脚本抽屉即生效。
//!
//! 匹配规则复用清理白名单那套：`example.com` 只匹配本身，`*.example.com` 含所有子域。
//! 注入时机：文档加载前（覆写 visibilityState 这类要赶在页面脚本之前）/ 文档加载后（默认）。

use crate::whitelist;
use std::cell::RefCell;
use std::rc::Rc;

/// 注入时机
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunAt {
    /// 文档开始加载前（页面自身脚本之前）
    Start,
    /// 文档加载完成后（默认）
    End,
}

#[derive(Clone, Debug)]
pub struct Script {
    pub id: u64,
    pub name: String,
    /// 域名规则（已规范化），空 = 不注入任何站点
    pub matches: Vec<String>,
    pub code: String,
    pub enabled: bool,
    pub run_at: RunAt,
}

pub struct Scripts {
    list: RefCell<Vec<Script>>,
}

/// 脚本文件夹（保证存在）
pub fn scripts_dir() -> std::path::PathBuf {
    let dir = crate::paths::config_dir().join("scripts");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn file_path(id: u64) -> std::path::PathBuf {
    scripts_dir().join(format!("{id}.js"))
}

/// 序列化成带元数据头的 .js 文本
fn to_file_text(s: &Script) -> String {
    let mut out = String::from("// ==UserScript==\n");
    out.push_str(&format!("// @name {}\n", s.name.replace('\n', " ")));
    for m in &s.matches {
        out.push_str(&format!("// @match {m}\n"));
    }
    out.push_str(&format!("// @enabled {}\n", s.enabled));
    out.push_str(&format!(
        "// @run-at {}\n",
        if s.run_at == RunAt::Start { "start" } else { "end" }
    ));
    out.push_str("// ==/UserScript==\n");
    out.push_str(&s.code);
    if !s.code.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// 解析 .js 文本；没有元数据头时按「无名、无规则、启用、文档后」兜底
fn parse_file(id: u64, text: &str) -> Script {
    let mut name = String::new();
    let mut matches = Vec::new();
    let mut enabled = true;
    let mut run_at = RunAt::End;
    let mut code_start = 0;
    let mut in_header = false;
    let mut header_done = false;
    for (i, line) in text.lines().enumerate() {
        let t = line.trim();
        if !header_done && t == "// ==UserScript==" {
            in_header = true;
            continue;
        }
        if in_header {
            if t == "// ==/UserScript==" {
                in_header = false;
                header_done = true;
                // 代码从头部块的下一行开始
                code_start = i + 1;
                continue;
            }
            if let Some(v) = t.strip_prefix("// @name ") {
                name = v.trim().to_string();
            } else if let Some(v) = t.strip_prefix("// @match ") {
                matches.extend(whitelist::parse(v));
            } else if let Some(v) = t.strip_prefix("// @enabled ") {
                enabled = v.trim() != "false";
            } else if let Some(v) = t.strip_prefix("// @run-at ") {
                run_at = if v.trim() == "start" { RunAt::Start } else { RunAt::End };
            }
            continue;
        }
        if !header_done {
            // 头部块之前的普通注释/空行跳过；遇到第一行非注释内容就当无头部文件
            if !t.is_empty() && !t.starts_with("//") {
                break;
            }
        }
    }
    let code = if header_done {
        // 按行号截掉头部块（保留代码原始换行）
        let mut rest = text;
        for _ in 0..code_start {
            if let Some(pos) = rest.find('\n') {
                rest = &rest[pos + 1..];
            }
        }
        rest.to_string()
    } else {
        text.to_string()
    };
    Script { id, name, matches, code, enabled, run_at }
}

impl Scripts {
    pub fn new() -> Rc<Scripts> {
        let s = Rc::new(Scripts { list: RefCell::new(Vec::new()) });
        s.load();
        s
    }

    /// 从文件夹重读（外部编辑器改过文件后调这个）
    pub fn load(&self) {
        let mut v = Vec::new();
        let Ok(rd) = std::fs::read_dir(scripts_dir()) else {
            *self.list.borrow_mut() = v;
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("js") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let Ok(id) = stem.parse::<u64>() else { continue };
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            v.push(parse_file(id, &text));
        }
        v.sort_by_key(|s| s.id);
        *self.list.borrow_mut() = v;
    }

    fn save_one(&self, s: &Script) {
        let _ = std::fs::write(file_path(s.id), to_file_text(s));
    }

    pub fn all(&self) -> Vec<Script> {
        self.list.borrow().clone()
    }

    pub fn get(&self, id: u64) -> Option<Script> {
        self.list.borrow().iter().find(|s| s.id == id).cloned()
    }

    /// 新建（默认启用），返回 id
    pub fn add(&self, name: &str, matches: Vec<String>, code: &str, run_at: RunAt) -> u64 {
        let id = self.list.borrow().iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let s = Script {
            id,
            name: name.to_string(),
            matches,
            code: code.to_string(),
            enabled: true,
            run_at,
        };
        self.save_one(&s);
        self.list.borrow_mut().push(s);
        id
    }

    /// 更新内容（不改启用状态）；id 不存在返回 false
    pub fn update(&self, id: u64, name: &str, matches: Vec<String>, code: &str, run_at: RunAt) -> bool {
        let updated = {
            let mut list = self.list.borrow_mut();
            let Some(s) = list.iter_mut().find(|s| s.id == id) else { return false };
            s.name = name.to_string();
            s.matches = matches;
            s.code = code.to_string();
            s.run_at = run_at;
            s.clone()
        };
        self.save_one(&updated);
        true
    }

    pub fn remove(&self, id: u64) {
        self.list.borrow_mut().retain(|s| s.id != id);
        let _ = std::fs::remove_file(file_path(id));
    }

    pub fn set_enabled(&self, id: u64, enabled: bool) {
        let updated = {
            let mut list = self.list.borrow_mut();
            let Some(s) = list.iter_mut().find(|s| s.id == id) else { return };
            s.enabled = enabled;
            s.clone()
        };
        self.save_one(&updated);
    }

    /// 当前 URL 命中的已启用脚本（按创建顺序）
    pub fn matching(&self, url: &str) -> Vec<Script> {
        self.list
            .borrow()
            .iter()
            .filter(|s| s.enabled && !s.matches.is_empty() && whitelist::url_allowed(url, &s.matches))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_match() {
        let _home = crate::paths::test_support::TempHome::new("scripts-rt");
        let s = Scripts::new();
        let id = s.add(
            "挂机",
            whitelist::parse("*.study.example.com, other.cn"),
            "window.__x = 1;\n// 多行\nlet a = '\t';",
            RunAt::Start,
        );
        let id2 = s.add("停用", whitelist::parse("*.study.example.com"), "x", RunAt::End);
        s.set_enabled(id2, false);

        let m = s.matching("https://a.study.example.com/course?id=1");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].id, id);
        assert_eq!(m[0].run_at, RunAt::Start);
        assert_eq!(s.matching("https://study.example.com/").len(), 1); // *. 含本身
        assert!(s.matching("https://evil.com/").is_empty());
        assert_eq!(s.matching("https://other.cn/x").len(), 1);

        // 重新打开：内容/启用/时机都还原；文件是明文 .js
        let s2 = Scripts::new();
        assert_eq!(s2.all().len(), 2);
        let got = s2.get(id).unwrap();
        assert_eq!(got.name, "挂机");
        assert_eq!(got.code, "window.__x = 1;\n// 多行\nlet a = '\t';\n");
        assert_eq!(got.matches, vec!["*.study.example.com", "other.cn"]);
        assert!(!s2.get(id2).unwrap().enabled);
        let raw = std::fs::read_to_string(file_path(id)).unwrap();
        assert!(raw.contains("// @name 挂机"));
        assert!(raw.contains("window.__x = 1;"));

        // 更新与删除
        assert!(s2.update(id, "改名", whitelist::parse("x.com"), "y", RunAt::End));
        assert!(!s2.update(999, "n", vec![], "c", RunAt::End));
        s2.remove(id);
        assert!(s2.get(id).is_none());
        assert!(!file_path(id).exists());
        assert_eq!(Scripts::new().all().len(), 1);
    }

    #[test]
    fn external_edit_and_plain_file() {
        let _home = crate::paths::test_support::TempHome::new("scripts-ext");
        let s = Scripts::new();
        // 外部直接丢一个没有元数据头的 .js：兜底为启用、文档后、无规则（不注入）
        std::fs::write(file_path(7), "console.log('hi');\n").unwrap();
        // 带标准头的文件
        std::fs::write(
            file_path(9),
            "// ==UserScript==\n// @name 外部写的\n// @match *.a.com\n// @run-at start\n// ==/UserScript==\nvar z = 1;\n",
        )
        .unwrap();
        s.load();
        assert_eq!(s.all().len(), 2);
        let plain = s.get(7).unwrap();
        assert!(plain.enabled);
        assert!(plain.matches.is_empty());
        assert_eq!(plain.code, "console.log('hi');\n");
        let ext = s.get(9).unwrap();
        assert_eq!(ext.name, "外部写的");
        assert_eq!(ext.run_at, RunAt::Start);
        assert_eq!(ext.code, "var z = 1;\n");
        assert_eq!(s.matching("https://x.a.com/").len(), 1);
        // 外部改 @enabled false 后重读即停用
        std::fs::write(
            file_path(9),
            "// ==UserScript==\n// @name 外部写的\n// @match *.a.com\n// @enabled false\n// ==/UserScript==\nvar z = 1;\n",
        )
        .unwrap();
        s.load();
        assert!(s.matching("https://x.a.com/").is_empty());
    }

    #[test]
    fn empty_matches_never_inject() {
        let _home = crate::paths::test_support::TempHome::new("scripts-empty");
        let s = Scripts::new();
        s.add("无规则", vec![], "x", RunAt::End);
        assert!(s.matching("https://a.com/").is_empty());
    }
}