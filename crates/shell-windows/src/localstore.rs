//! 内存模式下 localStorage 的加密持久化（`localstorage.enc`）。文件格式和三档策略与 macOS 版的 localstore.rs 相同：
//! 一行一个站点，「origin<TAB>JSON」，整份用数据密钥派生的一把钥匙加密。
//!
//! WebView2 和 WKWebView 一样没有读写 localStorage 的 API，走的也是「文档开始时注入恢复 + 定时 dump」：
//! - 恢复脚本只针对一个 origin，只补页面里缺的键（不覆盖更新过的值）、只管主框架；
//! - 壳每 3 秒对允许持久化的标签执行一次 dump 表达式，回来就整份加密写盘。
//! 三档策略见 `prefs::persist_policy`：黑名单不存不恢复、白名单一律存、常规域跟开关。
//! 磁盘模式用不着本模块（WebView2 自己落盘）。
//!
//! 和 macOS 版只差注入的时机。WKUserScript 可以在导航前同步加上；WebView2 注册「文档开始时注入的脚本」是异步的，
//! 回话带了 ID 才算挂上，刚注册完就导航，这个文档可能赶不上。所以：
//! - 标签要打开一个地址之前，先按它的 origin 注册（[`crate::webview::WebView::sync_restore`]）；
//! - 页面引擎刚建好、马上要加载第一个地址时先等回话（[`hold_load`]），等不到就算了；
//! - 文档提交时那份脚本还没挂上，就当场补一针（[`crate::webview::WebView::restore_committed`]）。
//!   补之前这个文档的 localStorage 还是空的，不从中 dump：存下来会把上次的快照冲掉。

use crate::shell::{self, Shell, Tab};
use lite_core::prefs::Prefs;
use lite_core::secure;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// 盘上的文件超过这个大小就不读了（异常大）
const MAX_READ_BYTES: usize = 8 * 1024 * 1024;
/// 明文超过这个大小就不写了（异常大）
const MAX_WRITE_BYTES: usize = 4 * 1024 * 1024;
/// 隔多久 dump 一轮
const PERIOD: Duration = Duration::from_secs(3);
/// 等恢复脚本挂上最多这么久：到点就不再等，该加载的照常加载（提交之后还有补的一针）
const WAIT: Duration = Duration::from_secs(2);

fn path() -> PathBuf {
    lite_core::paths::config_dir().join("localstorage.enc")
}

/// URL → origin（`scheme://host[:port]`，主机名小写，和页面里的 `location.origin` 一个写法）；内部页、非网络页是 None
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = url.strip_prefix("http://") {
        ("http", r)
    } else {
        return None;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{}", host.to_ascii_lowercase()))
}

thread_local! {
    static MAP: RefCell<Option<HashMap<String, String>>> = const { RefCell::new(None) };
    /// 上一轮 dump 的时刻
    static LAST_DUMP: Cell<Option<Instant>> = const { Cell::new(None) };
    /// 还没回来的 dump 有几个（退出前等它们）
    static IN_FLIGHT: Cell<usize> = const { Cell::new(0) };
    /// 页面引擎刚建好、恢复脚本还没挂上的标签：(标签 ID, 要加载的地址, 开始等的时刻)
    static WAITERS: RefCell<Vec<(u64, String, Instant)>> = const { RefCell::new(Vec::new()) };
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
    if bytes.len() > MAX_READ_BYTES {
        return out;
    }
    let Ok(key) = secure::load_or_create_key() else { return out };
    // 派生标签属于落盘格式（和 macOS 版是同一个文件格式），不能改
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
    if text.len() > MAX_WRITE_BYTES {
        return; // 异常大不写盘
    }
    let Ok(key) = secure::load_or_create_key() else { return };
    // 派生标签属于落盘格式，读和写必须是同一个（见 load_map），不能改
    let key = key.derive(b"litebrowser-localstorage-v1");
    // 先写临时文件再改名：写到一半断电也不会留下半份
    let (file, temp) = (path(), path().with_extension("enc.tmp"));
    if std::fs::write(&temp, key.encrypt(text.as_bytes())).is_ok() {
        let _ = std::fs::rename(&temp, &file);
    }
}

/// 改动快照。返回内容变没变；变了，已开的标签要对到新的一份上
fn mutate(f: impl FnOnce(&mut HashMap<String, String>) -> bool) -> bool {
    let changed = with_map(f);
    if changed {
        refresh_all();
    }
    changed
}

/// 存一份快照（和现值相同则不写盘，避免轮询空转）。返回内容变没变
pub fn save_snapshot(origin: &str, json: &str) -> bool {
    mutate(|map| {
        if map.get(origin).map(String::as_str) == Some(json) {
            return false;
        }
        map.insert(origin.to_string(), json.to_string());
        write_map(map);
        true
    })
}

pub fn snapshot(origin: &str) -> Option<String> {
    with_map(|map| map.get(origin).cloned())
}

/// 删除命中规则的 origin 快照（黑名单一律不落盘）
pub fn remove_matching(rules: &[String]) {
    if rules.is_empty() {
        return;
    }
    mutate(|map| {
        let before = map.len();
        map.retain(|o, _| {
            let host = o.split("://").nth(1).unwrap_or(o);
            !lite_core::whitelist::host_allowed(host, rules)
        });
        if map.len() != before {
            write_map(map);
            true
        } else {
            false
        }
    });
}

/// 清理：只保留白名单 origin（白名单不受清理影响）
pub fn clear_except(rules: &[String]) {
    mutate(|map| {
        let before = map.len();
        map.retain(|o, _| {
            let host = o.split("://").nth(1).unwrap_or(o);
            lite_core::whitelist::host_allowed(host, rules)
        });
        if map.len() != before {
            write_map(map);
            true
        } else {
            false
        }
    });
}

/// 字符串 → JS 字符串字面量（转义引号 / 反斜杠 / 换行 / 行分隔符 / 控制字符）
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
            // 其余控制字符：宽字符串里带上 NUL 会被截断，一律写成转义
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 文档开始时的恢复脚本：只补缺的键，不覆盖页面 / 上次会话更新过的值。
/// WebView2 上注册的脚本每个框架都会跑，所以自己认 origin、只管主框架（跨域 iframe 的 localStorage 是它自己 origin 的，
/// 不能灌父页的快照）
fn restore_script(origin: &str, json: &str) -> String {
    format!(
        "(function(){{try{{if(window.top!==window)return;if(location.origin!=={})return;\
         var s=JSON.parse({});for(var k in s){{if(localStorage.getItem(k)===null)localStorage.setItem(k,s[k]);}}}}catch(e){{}}}})()",
        js_literal(origin),
        js_literal(json)
    )
}

/// 这个地址的文档开始前要不要注入恢复脚本：返回 (origin, 脚本)。磁盘模式、策略不许、没有快照都是 None
pub fn restore_for(prefs: &Prefs, url: &str) -> Option<(String, String)> {
    let origin = dump_origin(prefs, url)?;
    let script = restore_script(&origin, &snapshot(&origin)?);
    Some((origin, script))
}

/// 定时执行的表达式：返回 { origin, data }，data 是 localStorage 的全量（键 → 值）。
/// 带 origin 是为了核对：回话之前标签又去了别的站点，dump 出来的就是那个站点的
pub const DUMP_EXPR: &str = "(function(){try{var d={};for(var i=0;i<localStorage.length;i++){var k=localStorage.key(i);d[k]=localStorage.getItem(k);}\
                            return {origin:location.origin,data:d};}catch(e){return null;}})()";

/// 清空当前 origin 的活 localStorage（清理按钮对已开标签即时生效）
pub const CLEAR_EXPR: &str = "try{localStorage.clear();}catch(e){}";

// ---- dump 的结果 ----

/// dump 表达式的结果 `{"origin":"…","data":{…}}` → (origin, data 的 JSON 原文)。
/// null（页面不让用 localStorage）、认不出的写法都是 None
fn split_dump(json: &str) -> Option<(String, String)> {
    let mut origin = None;
    let mut data = None;
    for (key, value) in members(json)? {
        match key.as_str() {
            "origin" => origin = Some(scan_string(value.as_bytes(), &mut 0)?),
            "data" if value.starts_with('{') => data = Some(value.to_string()),
            _ => {}
        }
    }
    Some((origin?, data?))
}

/// 一层 JSON 对象的成员：(键, 值的原文)。值不解码：字符串连引号一起给，对象、数组到配对的括号为止。
/// 结果是页面引擎自己序列化的，只认这一种写法
fn members(json: &str) -> Option<Vec<(String, &str)>> {
    let b = json.as_bytes();
    let mut i = 0;
    let skip = |i: &mut usize| {
        while matches!(b.get(*i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            *i += 1;
        }
    };
    skip(&mut i);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut out = Vec::new();
    loop {
        skip(&mut i);
        if b.get(i) == Some(&b'}') {
            return Some(out);
        }
        if !out.is_empty() {
            if b.get(i) != Some(&b',') {
                return None;
            }
            i += 1;
            skip(&mut i);
        }
        let key = scan_string(b, &mut i)?;
        skip(&mut i);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        skip(&mut i);
        let start = i;
        scan_value(b, &mut i)?;
        out.push((key, json.get(start..i)?));
    }
}

/// 扫过一个值，`i` 停在它后面
fn scan_value(b: &[u8], i: &mut usize) -> Option<()> {
    match b.get(*i)? {
        b'"' => scan_string(b, i).map(|_| ()),
        b'{' | b'[' => {
            let mut depth = 0usize;
            loop {
                match b.get(*i)? {
                    b'"' => {
                        scan_string(b, i)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            *i += 1;
                            return Some(());
                        }
                    }
                    _ => {}
                }
                *i += 1;
            }
        }
        _ => {
            while !matches!(b.get(*i), None | Some(b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r')) {
                *i += 1;
            }
            Some(())
        }
    }
}

/// JSON 字符串（连引号）→ 解码后的文字。认不出的转义、落单的代理项是 None
fn scan_string(b: &[u8], i: &mut usize) -> Option<String> {
    if b.get(*i) != Some(&b'"') {
        return None;
    }
    *i += 1;
    let mut out: Vec<u8> = Vec::new();
    loop {
        let c = *b.get(*i)?;
        *i += 1;
        match c {
            b'"' => break,
            b'\\' => {
                let escape = *b.get(*i)?;
                *i += 1;
                match escape {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        let unit = hex4(b, i)?;
                        let point = if (0xD800..0xDC00).contains(&unit) {
                            // 代理对：后面必须紧跟低半边
                            if b.get(*i) != Some(&b'\\') || b.get(*i + 1) != Some(&b'u') {
                                return None;
                            }
                            *i += 2;
                            let low = hex4(b, i)?;
                            if !(0xDC00..0xE000).contains(&low) {
                                return None;
                            }
                            0x10000 + (u32::from(unit - 0xD800) << 10) + u32::from(low - 0xDC00)
                        } else if (0xDC00..0xE000).contains(&unit) {
                            return None;
                        } else {
                            u32::from(unit)
                        };
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(char::from_u32(point)?.encode_utf8(&mut buf).as_bytes());
                    }
                    _ => return None,
                }
            }
            _ => out.push(c),
        }
    }
    String::from_utf8(out).ok()
}

fn hex4(b: &[u8], i: &mut usize) -> Option<u16> {
    let mut n = 0u16;
    for _ in 0..4 {
        n = n * 16 + (*b.get(*i)? as char).to_digit(16)? as u16;
        *i += 1;
    }
    Some(n)
}

// ---- 所有窗口的标签 ----

/// 所有窗口里建好了页面引擎的标签
fn live_tabs() -> Vec<(Rc<Shell>, Rc<Tab>)> {
    let mut out = Vec::new();
    for sh in shell::all_shells() {
        for tab in sh.tabs.borrow().iter().cloned() {
            if tab.webview.borrow().is_some() {
                out.push((sh.clone(), tab));
            }
        }
    }
    out
}

/// 这个标签的地址此刻能不能 dump、记在哪个 origin 下：内存模式、策略允许持久化、地址是一个站点
fn dump_origin(prefs: &Prefs, url: &str) -> Option<String> {
    if prefs.cache_backend == "disk" || !prefs.persist_policy(url).1 {
        return None;
    }
    origin_of(url)
}

/// 某个标签的恢复脚本还没挂上（标签已经关了、页面还没建好，都算挂上了）
fn tab_pending(tab_id: u64) -> bool {
    live_tabs()
        .iter()
        .find(|(_, tab)| tab.id == tab_id)
        .is_some_and(|(_, tab)| tab.webview.borrow().as_ref().is_some_and(crate::webview::WebView::restore_pending))
}

/// 把等到了的加载发出去：`only` 指定只看某个标签。挂上了、或者等了太久，都算等到
fn release_ready(only: Option<u64>) {
    let now = Instant::now();
    let due: Vec<(u64, String)> = WAITERS.with_borrow_mut(|waiters| {
        let mut due = Vec::new();
        waiters.retain(|(id, url, since)| {
            if only.is_some_and(|only| only != *id) {
                return true;
            }
            if tab_pending(*id) && now.duration_since(*since) < WAIT {
                return true;
            }
            due.push((*id, url.clone()));
            false
        });
        due
    });
    for (id, url) in due {
        shell::with_tab_shell(id, |sh| {
            if let Some(tab) = sh.tab_by_id(id) {
                sh.load_in(&tab, &url);
            }
        });
    }
}

// ---- 接口 ----

/// 页面引擎刚建好，马上要加载 `url`：恢复脚本还没挂上就先记着（见模块说明）。返回 true = 这次加载由这边发出去
pub fn hold_load(tab_id: u64, url: String) -> bool {
    if !tab_pending(tab_id) {
        return false;
    }
    WAITERS.with_borrow_mut(|waiters| waiters.push((tab_id, url, Instant::now())));
    true
}

/// 恢复脚本的回话到了（页面引擎投给窗口过程的动作）：这个标签等着的加载发出去
pub fn script_ready(tab_id: u64) {
    release_ready(Some(tab_id));
}

/// 快照或策略变了：每个标签按它此刻的地址把恢复脚本重新对一遍（用不着的撤掉，内容旧了的换新）
pub fn refresh_all() {
    for (sh, tab) in live_tabs() {
        let url = tab.url.borrow().clone();
        sh.target_restore(&tab, &url);
    }
}

/// dump 一轮：每个允许持久化的标签执行一次 dump 表达式（见 [`crate::webview::WebView::dump`]）
fn dump_all() {
    for (sh, tab) in live_tabs() {
        let Some(origin) = dump_origin(&sh.prefs.borrow(), &tab.url.borrow()) else { continue };
        let sent = match tab.webview.borrow().as_ref() {
            Some(wv) => wv.dump(&origin, |json| {
                IN_FLIGHT.with(|n| n.set(n.get() - 1));
                if let Some((origin, data)) = split_dump(&json) {
                    save_snapshot(&origin, &data);
                }
            }),
            None => false,
        };
        if sent {
            IN_FLIGHT.with(|n| n.set(n.get() + 1));
        }
    }
}

/// 主线程轮询：等够了 3 秒 dump 一轮；等着恢复脚本的加载，挂上了（或者等不下去了）就发出去
pub fn poll() {
    release_ready(None);
    let due = LAST_DUMP.with(|last| last.get().is_none_or(|at| at.elapsed() >= PERIOD));
    if due {
        LAST_DUMP.with(|last| last.set(Some(Instant::now())));
        dump_all();
    }
}

/// 退出前把每一份允许持久化的 localStorage 再 dump 一遍（最多等 1 秒），最后这几秒的改动不丢。页面引擎还活着的时候调用
pub fn flush_blocking() {
    dump_all();
    crate::cookies::pump_until(Instant::now() + Duration::from_secs(1), || IN_FLIGHT.with(Cell::get) == 0);
}

// ---- 给自检程序用的入口（examples/persist_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 快照条数
    pub fn count() -> usize {
        with_map(|map| map.len())
    }

    /// 某个 origin 的快照
    pub fn snapshot(origin: &str) -> Option<String> {
        super::snapshot(origin)
    }

    /// 快照文件的位置
    pub fn path() -> PathBuf {
        super::path()
    }

    /// 盘上的原始字节（核对里面只有密文）；文件不在是 None
    pub fn file() -> Option<Vec<u8>> {
        std::fs::read(path()).ok()
    }

    /// 忘掉内存里的那一份，下次用到时从盘上重读
    pub fn forget_memory() {
        MAP.with_borrow_mut(|slot| *slot = None);
    }

    /// 马上 dump 一轮，等回话（最多 `timeout_ms`）
    pub fn dump_now(timeout_ms: u64) {
        dump_all();
        crate::cookies::pump_until(Instant::now() + Duration::from_millis(timeout_ms), || IN_FLIGHT.with(Cell::get) == 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_follow_the_page_side_spelling() {
        assert_eq!(origin_of("https://Example.COM/a/b?x=1#top").as_deref(), Some("https://example.com"));
        assert_eq!(origin_of("http://127.0.0.1:8080/set").as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(origin_of("http://[::1]:9000/").as_deref(), Some("http://[::1]:9000"));
        // 没有路径、只有查询串：主机名不带上问号后面的
        assert_eq!(origin_of("http://a.example?x=1").as_deref(), Some("http://a.example"));
        for internal in ["about:blank", "data:text/html,x", "about:start", "", "file:///C:/x", "http://"] {
            assert_eq!(origin_of(internal), None, "{internal}");
        }
    }

    #[test]
    fn dump_results_split_into_origin_and_data() {
        let (origin, data) = split_dump(r#"{"origin":"http://127.0.0.1:8080","data":{"token":"T1","code":"C1"}}"#).unwrap();
        assert_eq!(origin, "http://127.0.0.1:8080");
        assert_eq!(data, r#"{"token":"T1","code":"C1"}"#);
        // 顺序反过来、空的、值里有花括号和转义的引号：都按原样切出来
        let (origin, data) = split_dump(r#"{"data":{"k":"a}b\"c\\d","主题":"值 😀"},"origin":"https://example.com"}"#).unwrap();
        assert_eq!(origin, "https://example.com");
        assert_eq!(data, r#"{"k":"a}b\"c\\d","主题":"值 😀"}"#);
        let (_, data) = split_dump(r#"{"origin":"https://a.example","data":{}}"#).unwrap();
        assert_eq!(data, "{}");
        // 页面不让用 localStorage 时是 null；别的东西不认
        assert_eq!(split_dump("null"), None);
        assert_eq!(split_dump(""), None);
        assert_eq!(split_dump(r#"{"origin":"https://a.example"}"#), None);
        assert_eq!(split_dump(r#"{"origin":"https://a.example","data":"x"}"#), None);
        assert_eq!(split_dump(r#"{"data":{"a":1},"origin":7}"#), None);
    }

    #[test]
    fn json_strings_are_decoded_like_the_page_would() {
        let mut i = 0;
        let lit = "\"a\\\"b\\\\c\\/d\\n\\té 😀\"";
        assert_eq!(scan_string(lit.as_bytes(), &mut i).as_deref(), Some("a\"b\\c/d\n\té 😀"));
        // 转义序列后面紧跟的字不能被吃掉
        let lit = "\"\\u00e9b\\ud83d\\ude00c\"";
        let mut i = 0;
        assert_eq!(scan_string(lit.as_bytes(), &mut i).as_deref(), Some("éb😀c"));
        assert_eq!(i, lit.len());
        // 落单的代理项、认不出的转义、没闭合：都不是
        assert_eq!(scan_string(b"\"\\ud83d\"", &mut 0), None);
        assert_eq!(scan_string(b"\"\\q\"", &mut 0), None);
        assert_eq!(scan_string(b"\"abc", &mut 0), None);
    }

    #[test]
    fn script_literals_never_carry_a_raw_control_character() {
        assert_eq!(js_literal("a\"b\\c\n\u{1}"), "\"a\\\"b\\\\c\\n\\u0001\"");
        assert_eq!(js_literal("\u{2028}\u{2029}"), "\"\\u2028\\u2029\"");
    }
}
