//! 内存模式下 localStorage 的加密持久化（`localstorage.enc`，0600）。
//! WKWebView 没有原生 API 读写 localStorage，所以走「注入恢复 + 原生轮询 dump」：
//! - 导航前按目标 origin 注入文档前脚本，把快照里缺失的键补回去（不覆盖更新值）；
//! - 壳每 3 秒对允许持久化的标签执行 dump 表达式，回调里整份加密写盘。
//! 三档策略（prefs::persist_policy）：黑名单不存不恢复、白名单一律存、常规域跟开关。
//! 磁盘模式不需要本模块（WebKit 自己落盘），由 cookies::enforce_disk_policy 做清除。

use lite_core::secure;
use objc2_foundation::NSString;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

fn path() -> PathBuf {
    lite_core::paths::config_dir().join("localstorage.enc")
}

/// URL → origin（scheme://host[:port]）；内部页/非网络页返回 None
pub fn origin_of(url: &str) -> Option<String> {
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if let Some(r) = url.strip_prefix("http://") {
        r
    } else {
        return None;
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let host = &rest[..end];
    if host.is_empty() {
        return None;
    }
    Some(format!("{}://{}", if url.starts_with("https") { "https" } else { "http" }, host))
}

thread_local! {
    static MAP: RefCell<Option<HashMap<String, String>>> = const { RefCell::new(None) };
}

fn with_map<R>(f: impl FnOnce(&mut HashMap<String, String>) -> R) -> R {
    MAP.with(|m| {
        let mut m = m.borrow_mut();
        let map = m.get_or_insert_with(load_map);
        f(map)
    })
}

fn load_map() -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(bytes) = std::fs::read(path()) else { return out };
    if bytes.len() > 8 * 1024 * 1024 {
        return out;
    }
    let Ok(key) = secure::load_or_create_key() else { return out };
    // 派生标签属于落盘格式（已加密的 localstorage.enc 靠它解密），不能改
    let key = key.derive(b"litebrowser-localstorage-v1");
    let Some(plain) = key.decrypt(&bytes) else {
        eprintln!("[ls] localstorage.enc 解密失败，忽略");
        return out;
    };
    let Ok(text) = String::from_utf8(plain) else { return out };
    for line in text.lines() {
        if let Some((origin, json)) = line.split_once('\t') {
            if !origin.is_empty() {
                out.insert(origin.to_string(), json.to_string());
            }
        }
    }
    out
}

fn write_map(map: &HashMap<String, String>) {
    let text: String = map.iter().map(|(o, j)| format!("{o}\t{j}\n")).collect();
    if text.len() > 4 * 1024 * 1024 {
        return; // 异常大不写盘
    }
    let Ok(key) = secure::load_or_create_key() else { return };
    // 派生标签属于落盘格式，读和写必须是同一个（见 load_map），不能改
    let key = key.derive(b"litebrowser-localstorage-v1");
    let bytes = key.encrypt(text.as_bytes());
    let p = path();
    if std::fs::write(&p, bytes).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    }
}

/// 存一份快照（与现值相同则不写盘，避免轮询空转）
pub fn save_snapshot(origin: &str, json: &str) {
    with_map(|map| {
        if map.get(origin).map(|s| s.as_str()) == Some(json) {
            return;
        }
        map.insert(origin.to_string(), json.to_string());
        write_map(map);
    });
}

pub fn snapshot(origin: &str) -> Option<String> {
    with_map(|map| map.get(origin).cloned())
}

/// 删除命中规则的 origin 快照（黑名单一律不落盘）
pub fn remove_matching(rules: &[String]) {
    if rules.is_empty() {
        return;
    }
    with_map(|map| {
        let before = map.len();
        map.retain(|o, _| {
            let host = o.split("://").nth(1).unwrap_or(o);
            !lite_core::whitelist::host_allowed(host, rules)
        });
        if map.len() != before {
            write_map(map);
        }
    });
}

/// 清理：只保留白名单 origin（白名单不受清理影响）
pub fn clear_except(rules: &[String]) {
    with_map(|map| {
        let before = map.len();
        map.retain(|o, _| {
            let host = o.split("://").nth(1).unwrap_or(o);
            lite_core::whitelist::host_allowed(host, rules)
        });
        if map.len() != before {
            write_map(map);
        }
    });
}

/// 字符串 → JS 字符串字面量（转义引号/反斜杠/换行/行分隔符）
fn js_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 文档前恢复脚本：只补缺失键，不覆盖页面/上次会话更新的值
pub fn restore_script(origin: &str) -> Option<String> {
    let json = snapshot(origin)?;
    Some(format!(
        "try{{var s=JSON.parse({});for(var k in s){{if(localStorage.getItem(k)===null)localStorage.setItem(k,s[k]);}}}}catch(e){{}}",
        js_literal(&json)
    ))
}

/// 原生轮询 dump 表达式：返回 localStorage 全量 JSON
pub const DUMP_EXPR: &str = "(function(){var o={};for(var i=0;i<localStorage.length;i++){var k=localStorage.key(i);o[k]=localStorage.getItem(k);}return JSON.stringify(o);})()";

/// 清空某 origin 的活 localStorage（清理按钮对已开标签即时生效）
pub const CLEAR_EXPR: &str = "try{localStorage.clear();}catch(e){}";

/// 自检用：快照条数
#[allow(dead_code)]
pub fn debug_count() -> usize {
    with_map(|map| map.len())
}

/// 自检用：直接读某 origin 快照
#[allow(dead_code)]
pub fn debug_snapshot(origin: &str) -> Option<String> {
    snapshot(origin)
}

/// 供注入侧使用的 NSString 便捷转换
#[allow(dead_code)]
pub fn ns(s: &str) -> objc2::rc::Retained<NSString> {
    NSString::from_str(s)
}