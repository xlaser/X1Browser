//! 页面自动化支撑层（平台无关）：清单存储/匹配、trace 环缓、桥接 trait。
//! 引擎本体是页内可移植 JS（automation/engine.js，include_str 注入），分层与生命周期
//! 见 docs/automation-design.md（审定稿 v2）。Rust 侧不做流程编排（§3 决策）。
//!
//! 清单明文存配置目录 `automation/<id>.js`：==Automation== 元数据头
//! （@name/@match/@enabled/@version）+ body（IIFE 包装后 return 清单对象）。
//! 匹配复用白名单域名规则；缺 @match 或规则空的清单拒绝入库（报错路径 §5.1）。

use crate::whitelist;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

/// 页内引擎 bundle（可移植 JS；分层与生命周期见 docs/automation-design.md）
pub const ENGINE_JS: &str = include_str!("automation/engine.js");
/// 引擎版本（与 engine.js 内 ENGINE_VERSION 同步递增）
pub const ENGINE_VERSION: u32 = 1;

/// 每 origin 的 trace 环缓上限（§5.4）
pub const TRACE_CAP: usize = 200;
/// fallback 链上限：主候选 + 3（§5.2）
pub const FALLBACK_MAX: usize = 3;

#[derive(Clone, Debug)]
pub struct Manifest {
    pub id: u64,
    pub name: String,
    pub matches: Vec<String>,
    pub enabled: bool,
    pub version: u32,
    /// 头部之后的 JS body（顶层 return 对象字面量）
    pub body: String,
}

pub struct Automation {
    list: RefCell<Vec<Manifest>>,
}

pub fn automation_dir() -> std::path::PathBuf {
    let dir = crate::paths::config_dir().join("automation");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn file_path(id: u64) -> std::path::PathBuf {
    automation_dir().join(format!("{id}.js"))
}

/// 解析清单文件；头部不合法返回 None（调用方 eprintln 明示）
pub fn parse_manifest(id: u64, text: &str) -> Option<Manifest> {
    let mut name = String::new();
    let mut matches = Vec::new();
    let mut enabled = true;
    let mut version = 1u32;
    let mut in_header = false;
    let mut header_done = false;
    let mut code_start = 0;
    for (i, line) in text.lines().enumerate() {
        let t = line.trim();
        if !header_done && t == "// ==Automation==" {
            in_header = true;
            continue;
        }
        if in_header {
            if t == "// ==/Automation==" {
                in_header = false;
                header_done = true;
                code_start = i + 1;
                continue;
            }
            if let Some(v) = t.strip_prefix("// @name ") {
                name = v.trim().to_string();
            } else if let Some(v) = t.strip_prefix("// @match ") {
                matches.extend(whitelist::parse(v));
            } else if let Some(v) = t.strip_prefix("// @enabled ") {
                enabled = v.trim() != "false";
            } else if let Some(v) = t.strip_prefix("// @version ") {
                version = v.trim().parse().unwrap_or(1);
            }
            continue;
        }
        if !header_done && !t.is_empty() && !t.starts_with("//") {
            break;
        }
    }
    if !header_done || matches.is_empty() {
        return None; // 缺头部/缺匹配规则：拒绝入库
    }
    let mut rest = text;
    for _ in 0..code_start {
        if let Some(pos) = rest.find('\n') {
            rest = &rest[pos + 1..];
        }
    }
    Some(Manifest { id, name, matches, enabled, version, body: rest.to_string() })
}

fn to_file_text(m: &Manifest) -> String {
    let mut out = String::from("// ==Automation==\n");
    out.push_str(&format!("// @name {}\n", m.name.replace('\n', " ")));
    for r in &m.matches {
        out.push_str(&format!("// @match {r}\n"));
    }
    out.push_str(&format!("// @enabled {}\n", m.enabled));
    out.push_str(&format!("// @version {}\n", m.version));
    out.push_str("// ==/Automation==\n");
    out.push_str(&m.body);
    if !m.body.ends_with('\n') {
        out.push('\n');
    }
    out
}

impl Automation {
    pub fn new() -> Rc<Automation> {
        let a = Rc::new(Automation { list: RefCell::new(Vec::new()) });
        a.load();
        a
    }

    pub fn load(&self) {
        let mut v = Vec::new();
        let Ok(rd) = std::fs::read_dir(automation_dir()) else {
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
            match parse_manifest(id, &text) {
                Some(m) => v.push(m),
                None => eprintln!("[auto] 清单 {id}.js 头部不合法（缺 ==Automation== 或 @match），忽略"),
            }
        }
        v.sort_by_key(|m| m.id);
        *self.list.borrow_mut() = v;
    }

    pub fn all(&self) -> Vec<Manifest> {
        self.list.borrow().clone()
    }

    pub fn get(&self, id: u64) -> Option<Manifest> {
        self.list.borrow().iter().find(|m| m.id == id).cloned()
    }

    /// 当前 URL 命中的已启用清单
    pub fn matching(&self, url: &str) -> Vec<Manifest> {
        self.list
            .borrow()
            .iter()
            .filter(|m| m.enabled && whitelist::url_allowed(url, &m.matches))
            .cloned()
            .collect()
    }

    pub fn set_enabled(&self, id: u64, enabled: bool) {
        let updated = {
            let mut list = self.list.borrow_mut();
            let Some(m) = list.iter_mut().find(|m| m.id == id) else { return };
            m.enabled = enabled;
            m.clone()
        };
        let _ = std::fs::write(file_path(id), to_file_text(&updated));
    }
}

// ---- 桥接 trait（唯一平台边界；主线程限定，回调不要求 Send）----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InjectTime {
    DocumentStart,
    DocumentEnd,
}

pub trait AutomationBridge {
    /// 注入源码（bundle+清单装配后的整段 JS）。同 id 重复注入先替换旧份。
    fn inject(&self, id: &str, source: &str, time: InjectTime, main_frame_only: bool);
    fn remove(&self, id: &str);
    fn remove_all(&self);
    /// 求值；结果经回调回传（字符串或 None）。不阻塞调用线程。
    fn eval(&self, js: &str, done: Box<dyn FnOnce(Option<String>)>);
    /// 引擎消息入口：(channel, payload)。native 注册消息 handler 后转发到此。
    fn set_message_sink(&self, sink: Box<dyn Fn(&str, &str)>);
}

// ---- trace 环缓 ----

#[derive(Clone, Debug, Default)]
pub struct TraceEntry {
    pub t_ms: i64,
    pub dur_ms: i64,
    pub origin: String,
    pub manifest: u64,
    pub version: u32,
    pub engine: u32,
    pub step: String,
    pub action: String,
    pub locator_via: i64,
    pub error: String,
    pub note: String,
}

thread_local! {
    static RING: RefCell<std::collections::HashMap<String, VecDeque<TraceEntry>>> =
        RefCell::new(std::collections::HashMap::new());
}

/// 引擎 trace payload 是**扁平 JSON**（字符串/数字/null 值）；无 serde 依赖，
/// 手写最小解析器（只支持本协议形状，畸形 payload 丢弃不 panic）。
pub fn parse_flat_json(s: &str) -> Option<std::collections::HashMap<String, String>> {
    let t = s.trim();
    let t = t.strip_prefix('{')?.strip_suffix('}')?;
    let mut out = std::collections::HashMap::new();
    let mut rest = t;
    while !rest.trim().is_empty() {
        let rest_t = rest.trim_start();
        // key
        let after_key = rest_t.strip_prefix('"')?;
        let end = after_key.find('"')?;
        let key = after_key[..end].to_string();
        let rest_v = after_key[end + 1..].trim_start();
        let rest_v = rest_v.strip_prefix(':')?.trim_start();
        let (val, next) = if let Some(v) = rest_v.strip_prefix('"') {
            // 字符串值：处理转义
            let mut buf = String::new();
            let mut chars = v.char_indices();
            let mut closed = false;
            let mut consumed = 0;
            while let Some((i, c)) = chars.next() {
                if c == '\\' {
                    if let Some((_, c2)) = chars.next() {
                        buf.push(match c2 {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        });
                    }
                    continue;
                }
                if c == '"' {
                    closed = true;
                    consumed = i + 1;
                    break;
                }
                buf.push(c);
            }
            if !closed {
                return None;
            }
            (buf, &v[consumed..])
        } else if rest_v.starts_with("null") {
            (String::new(), &rest_v[4..])
        } else {
            let end = rest_v.find(',').unwrap_or(rest_v.len());
            (rest_v[..end].trim().to_string(), &rest_v[end..])
        };
        out.insert(key, val);
        rest = next.trim_start().strip_prefix(',').unwrap_or(next);
    }
    Some(out)
}

/// 收一条引擎 trace（channel="trace"）；畸形 payload 丢弃
pub fn trace_push(payload: &str) {
    let Some(map) = parse_flat_json(payload) else { return };
    let num = |k: &str| -> i64 { map.get(k).and_then(|v| v.parse().ok()).unwrap_or(0) };
    let e = TraceEntry {
        t_ms: num("tMs"),
        dur_ms: num("durMs"),
        origin: map.get("origin").cloned().unwrap_or_default(),
        manifest: num("manifest") as u64,
        version: num("version") as u32,
        engine: num("engine") as u32,
        step: map.get("step").cloned().unwrap_or_default(),
        action: map.get("action").cloned().unwrap_or_default(),
        locator_via: num("locatorVia"),
        error: map.get("error").cloned().unwrap_or_default(),
        note: map.get("note").cloned().unwrap_or_default(),
    };
    RING.with(|r| {
        let mut r = r.borrow_mut();
        let q = r.entry(e.origin.clone()).or_default();
        q.push_back(e);
        while q.len() > TRACE_CAP {
            q.pop_front();
        }
    });
}

/// 查询 trace（origin 为空=全部，按 origin 分组拼接）
pub fn trace_query(origin: &str) -> Vec<TraceEntry> {
    RING.with(|r| {
        let r = r.borrow();
        if origin.is_empty() {
            r.values().flat_map(|q| q.iter().cloned()).collect()
        } else {
            r.get(origin).map(|q| q.iter().cloned().collect()).unwrap_or_default()
        }
    })
}

#[allow(dead_code)]
pub fn trace_clear() {
    RING.with(|r| r.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "// ==Automation==\n// @name t\n// @match *.a.com\n// @version 2\n// ==/Automation==\nreturn { locators: {}, steps: [] };\n";

    #[test]
    fn manifest_roundtrip_and_match() {
        let _home = crate::paths::test_support::TempHome::new("auto-rt");
        let a = Automation::new();
        std::fs::write(file_path(1), GOOD).unwrap();
        std::fs::write(file_path(2), "// ==Automation==\n// @name off\n// @match *.a.com\n// @enabled false\n// ==/Automation==\nreturn {};\n").unwrap();
        a.load();
        assert_eq!(a.all().len(), 2);
        let m = a.get(1).unwrap();
        assert_eq!(m.version, 2);
        assert!(m.body.starts_with("return {"));
        assert_eq!(a.matching("https://x.a.com/p").len(), 1);
        assert!(a.matching("https://b.com/").is_empty());
        a.set_enabled(2, true);
        assert_eq!(a.matching("https://x.a.com/").len(), 2);
        assert!(Automation::new().get(2).unwrap().enabled);
    }

    #[test]
    fn invalid_header_rejected() {
        let _home = crate::paths::test_support::TempHome::new("auto-bad");
        assert!(parse_manifest(1, "return {};").is_none()); // 无头部
        assert!(parse_manifest(1, "// ==Automation==\n// @name x\n// ==/Automation==\nreturn {};").is_none()); // 缺 @match
        let a = Automation::new();
        std::fs::write(file_path(3), "garbage").unwrap();
        a.load();
        assert!(a.all().is_empty());
    }

    #[test]
    fn flat_json_and_ring_cap() {
        let m = parse_flat_json(r#"{"tMs":12,"step":"loop[0].act","error":null,"note":"a\"b"}"#).unwrap();
        assert_eq!(m.get("tMs").unwrap(), "12");
        assert_eq!(m.get("step").unwrap(), "loop[0].act");
        assert_eq!(m.get("error").unwrap(), "");
        assert_eq!(m.get("note").unwrap(), "a\"b");
        assert!(parse_flat_json("{bad").is_none());
        trace_clear();
        for i in 0..(TRACE_CAP + 50) {
            trace_push(&format!(r#"{{"origin":"http://x","tMs":{i},"step":"s"}}"#));
        }
        let q = trace_query("http://x");
        assert_eq!(q.len(), TRACE_CAP);
        assert_eq!(q[0].t_ms, 50);
        assert!(trace_query("http://none").is_empty());
        trace_clear();
    }
}