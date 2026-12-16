//! 标签 → 页面进程号（状态面板给页面进程标上标签标题用）。
//!
//! WebView2 只说得出有哪些页面进程，不说哪个属于哪个标签（macOS 的 WebKit 有私有接口，这边没有）。
//! 用页面引擎自己的性能追踪来查：追踪只记页面里的计时标记（blink.user_timing），标签在自己的页面里
//! 打一个带着标签编号的标记（`performance.mark`），追踪数据里这条事件带着发出它的进程号——
//! 那个进程就在渲染这个标签的主文档。
//!
//! 追踪是从某个标签的调试连接上发起的，只记这个标签自己的进程（实测：别的页面进程、引擎主进程
//! 都不在数据里）。所以一个标签一次：发起 → 打标记 → 结束 → 收数据，挨个来，一次探测把所有
//! 标查完。结果缓存着用：抽屉打开时查一次，之后出现了没见过的页面进程再查。查不到的维持原样，
//! 面板照旧按编号列。
//! 探测分几步走，靠 [`pump`]（状态面板的轮询）往下推：调试协议的回话要到消息循环转起来才来。

use crate::shell;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use webview2_com::{
    take_pwstr, CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::core::PCWSTR;

/// 标记名的前缀，后面跟着标签编号
const MARK: &str = "x1b.page.";
/// 只记页面里的计时标记：别的事件一概不收，一次探测的数据量很小
const START: &str = r#"{"transferMode":"ReportEvents","traceConfig":{"includedCategories":["blink.user_timing"]}}"#;
/// 查一个标签的时间上限；过了就跳过它查下一个
const STEP_TIMEOUT: Duration = Duration::from_secs(2);
/// 整次探测的时间上限；过了就放弃，对应关系维持原样
const TIMEOUT: Duration = Duration::from_secs(20);
/// 两次探测至少隔多久
const GAP: Duration = Duration::from_millis(500);
/// 一轮探测没把所有标签都查到（页面还没加载完之类）时，最多再补查几轮
const RETRIES: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// 等追踪开始的回话
    Starting,
    /// 追踪开着、标记打过了；脚本是在页面进程里异步执行的，隔一拍让它跑完再结束
    Marking,
    /// 追踪在收尾，等数据到齐
    Collecting,
}

/// 正在查的那个标签
struct Current {
    id: u64,
    /// 它的页面引擎：追踪从它发起、数据也只回到它
    core: ICoreWebView2,
    step: Step,
    started: Instant,
    /// 这次收到的追踪数据（每回一段 JSON）
    chunks: Vec<String>,
}

struct Probe {
    current: Option<Current>,
    /// 还没轮到的标签
    queue: Vec<(u64, ICoreWebView2)>,
    /// 这轮探测一共查到了几个标签
    found: usize,
    /// 这轮探测没查到的标签数
    missed: usize,
    started: Instant,
}

thread_local! {
    /// 标签编号 → 渲染它主文档的页面进程
    static TAB_PID: RefCell<HashMap<u64, u32>> = RefCell::new(HashMap::new());
    static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
    /// 已经接上追踪事件的引擎（一个引擎只接一次）
    static LISTENING: RefCell<Vec<ICoreWebView2>> = RefCell::new(Vec::new());
    /// 上一次探测收尾的时刻
    static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    /// 还欠着几轮补查
    static RETRY: Cell<u8> = const { Cell::new(0) };
    /// 上一次探测收尾时还认不出来的页面进程；和现在的一样就不必再查
    static UNRESOLVED: RefCell<HashSet<u32>> = RefCell::new(HashSet::new());
    /// 上一次探测里每个标签收到的追踪数据，自检排错用
    static CHUNKS: RefCell<Vec<(u64, String)>> = RefCell::new(Vec::new());
}

/// 活着的标签：编号、标题、它的页面引擎
fn tabs() -> Vec<(u64, String, Option<ICoreWebView2>)> {
    let mut out = Vec::new();
    for sh in shell::all_shells() {
        for tab in sh.tabs.borrow().iter() {
            let webview = tab.webview.borrow();
            out.push((tab.id, tab.title.borrow().clone(), webview.as_ref().map(|wv| wv.core.clone())));
        }
    }
    out
}

/// 活着的页面进程各自的标题：这个进程渲染着哪个标签的主文档，就显示那个标签的标题。
/// 对不上号的（比如网页里跨站内嵌框架自己的进程）不在里面
pub fn page_titles(pages: &[u32]) -> HashMap<u32, String> {
    let map = TAB_PID.with(|slot| slot.borrow().clone());
    let mut out = HashMap::new();
    for (id, title, _) in tabs() {
        if let Some(pid) = map.get(&id).filter(|pid| pages.contains(pid)) {
            out.entry(*pid).or_insert(title);
        }
    }
    out
}

/// 抽屉打开了：查一次
pub fn refresh() {
    request();
}

/// 一次采样之后调用：出现了上次探测时还没有、又认不出来的页面进程，就再查一次
pub fn note_pages(pages: &[u32]) {
    let known = TAB_PID.with(|slot| slot.borrow().values().copied().collect::<HashSet<u32>>());
    let unknown: HashSet<u32> = pages.iter().copied().filter(|pid| !known.contains(pid)).collect();
    if unknown.is_empty() || UNRESOLVED.with(|slot| unknown == *slot.borrow()) {
        return;
    }
    request();
}

/// 由状态面板的轮询带着往前走：给当前的标签补标记、结束追踪；卡住了就跳过
pub fn pump() {
    let Some(mut probe) = PROBE.with(|slot| slot.borrow_mut().take()) else {
        retry();
        return;
    };
    if probe.started.elapsed() > TIMEOUT {
        abort(&mut probe, "整次探测超时");
        return;
    }
    if let Some(current) = probe.current.as_mut() {
        // 查到一半标签被关掉 / 休眠了：它的引擎已经没了，谁也不会回话，别干等超时
        let alive = tabs().into_iter().any(|(id, _, core)| id == current.id && core.is_some());
        if !alive {
            skip(&mut probe, "页面引擎已经没了");
        } else if current.started.elapsed() > STEP_TIMEOUT {
            skip(&mut probe, "这个标签超时");
        } else if current.step == Step::Marking {
            call(&current.core, "Tracing.end", "{}", |_, _| ());
            current.step = Step::Collecting;
        }
    }
    PROBE.with(|slot| *slot.borrow_mut() = Some(probe));
    // 上一个标签是跳过的：它刚关掉的追踪要等一拍才真的收完，现在才轮到下一个
    let idle = PROBE.with(|slot| slot.borrow().as_ref().is_none_or(|probe| probe.current.is_none()));
    if idle {
        next();
    }
}

/// 上一轮没把标签都查到：隔一会儿再补查一轮（页面加载完、进程换了，这回就查得到）
fn retry() {
    if RETRY.with(|left| left.get()) == 0 {
        return;
    }
    if LAST.with(|last| last.get().is_none_or(|last| last.elapsed() >= GAP)) {
        RETRY.with(|left| left.set(left.get() - 1));
        request();
    }
}

fn request() {
    if PROBE.with(|slot| slot.borrow().is_some()) {
        return;
    }
    if LAST.with(|last| last.get().is_some_and(|last| last.elapsed() < GAP)) {
        return;
    }
    let queue: Vec<(u64, ICoreWebView2)> = tabs().into_iter().filter_map(|(id, _, core)| Some((id, core?))).collect();
    if queue.is_empty() {
        return;
    }
    PROBE.with(|slot| {
        *slot.borrow_mut() = Some(Probe {
            current: None,
            queue,
            found: 0,
            missed: 0,
            started: Instant::now(),
        })
    });
    CHUNKS.with(|slot| slot.borrow_mut().clear());
    // 上一轮要是留了追踪没关（比如查到一半引擎被关了），这一轮每个标签都开不了追踪：先关一次。
    // 关是异步的，所以第一个标签等下一拍再查
    end_anywhere();
}

/// 轮到下一个标签：从它的引擎上发起追踪，回话一到就打标记
fn next() {
    let Some(mut probe) = PROBE.with(|slot| slot.borrow_mut().take()) else { return };
    let Some((id, core)) = probe.queue.pop() else {
        finish(&probe);
        return;
    };
    listen(&core);
    probe.current = Some(Current {
        id,
        core: core.clone(),
        step: Step::Starting,
        started: Instant::now(),
        chunks: Vec::new(),
    });
    PROBE.with(|slot| *slot.borrow_mut() = Some(probe));
    call(&core, "Tracing.start", START, move |ok, result| {
        if !ok {
            eprintln!("[stats] 页面进程归属：标签 {id} 的追踪没能开始（{result}）");
        }
        let Some(mut probe) = PROBE.with(|slot| slot.borrow_mut().take()) else { return };
        match probe.current.as_mut() {
            Some(current) if ok && current.id == id => {
                current.step = Step::Marking;
                mark(id, &current.core);
            }
            _ => skip(&mut probe, "追踪没能开始"),
        }
        PROBE.with(|slot| *slot.borrow_mut() = Some(probe));
    });
}

fn mark(id: u64, core: &ICoreWebView2) {
    let script = crate::win::wide(&format!("performance.mark('{MARK}{id}')"));
    if let Err(e) = unsafe { core.ExecuteScript(PCWSTR(script.as_ptr()), None) } {
        eprintln!("[stats] 页面进程归属：标签 {id} 的标记没打成（{e:?}）");
    }
}

/// 这个标签不查了：追踪要是还开着就关掉，换下一个
fn skip(probe: &mut Probe, why: &str) {
    if let Some(current) = probe.current.take() {
        if current.step != Step::Collecting {
            // 追踪是整个页面引擎的，从哪个标签关都一样：它自己的引擎关了就借一个活着的标签关
            if !call(&current.core, "Tracing.end", "{}", |_, _| ()) {
                end_anywhere();
            }
        }
        probe.missed += 1;
        eprintln!("[stats] 页面进程归属：标签 {} 没查到（{why}）", current.id);
    }
    // 下一拍再查下一个：这次刚结束的追踪要等它真的收完
}

/// 随便找一个活着的标签关追踪。追踪没开着时这一下会出错，不用管
fn end_anywhere() {
    if let Some(core) = tabs().into_iter().find_map(|(_, _, core)| core) {
        call(&core, "Tracing.end", "{}", |_, _| ());
    }
}

/// 整次探测放弃：对应关系维持原样
fn abort(probe: &mut Probe, why: &str) {
    skip(probe, why);
    eprintln!("[stats] 页面进程归属：探测放弃（{why}）");
    RETRY.with(|left| left.set(0));
    wrap_up();
}

/// 当前标签的追踪数据到齐：记下标记是哪个进程发的，接着查下一个
fn complete() {
    let Some(mut probe) = PROBE.with(|slot| slot.borrow_mut().take()) else { return };
    let Some(current) = probe.current.take() else {
        PROBE.with(|slot| *slot.borrow_mut() = Some(probe));
        return;
    };
    let data = current.chunks.concat();
    CHUNKS.with(|slot| slot.borrow_mut().push((current.id, data.chars().take(4000).collect())));
    // 只认这个标签自己的标记：上一个标签超时跳过之后，它的数据可能这时候才到
    let own = format!("{MARK}{}", current.id);
    let mut found = Vec::new();
    marks_in(&data, &mut found);
    found.retain(|(_, name)| *name == own);
    // 这次没打上标记的沿用上次的（页面还没加载完之类）；下回有陌生的页面进程时会再查
    if let Some(&(pid, _)) = found.first() {
        probe.found += 1;
        TAB_PID.with(|slot| slot.borrow_mut().insert(current.id, pid));
    } else {
        probe.missed += 1;
    }
    PROBE.with(|slot| *slot.borrow_mut() = Some(probe));
    next();
}

/// 所有标签查完（或者整次放弃）：记下时刻和还认不出的进程，让面板按新的对应关系重采一次
fn wrap_up() {
    LAST.with(|last| last.set(Some(Instant::now())));
    // 关掉的标签不留
    let alive: HashSet<u64> = tabs().into_iter().map(|(id, _, _)| id).collect();
    TAB_PID.with(|slot| slot.borrow_mut().retain(|id, _| alive.contains(id)));
    // 现在还认不出的先记下：别每采一次样就再查一回，等有新的再说
    let known = TAB_PID.with(|slot| slot.borrow().values().copied().collect::<HashSet<u32>>());
    let unknown = super::renderer_pids().into_iter().filter(|pid| !known.contains(pid)).collect();
    UNRESOLVED.with(|slot| *slot.borrow_mut() = unknown);
    // 面板手头那份快照的页面进程行还是按老的对应关系标的：换个标题、重画进程区
    super::relabel();
}

fn finish(probe: &Probe) {
    eprintln!("[stats] 页面进程归属：这一轮对上 {} 个标签、没查到 {} 个", probe.found, probe.missed);
    RETRY.with(|left| left.set(if probe.missed > 0 { RETRIES } else { 0 }));
    wrap_up();
}

/// 接上追踪的事件：数据一段一段地回，最后来一句「到齐了」。一个引擎只接一次
fn listen(core: &ICoreWebView2) {
    let already = LISTENING.with(|slot| slot.borrow().iter().any(|c| c == core));
    if already {
        return;
    }
    let on = |event: &str, f: Box<dyn Fn(&str)>| -> bool {
        let name = crate::win::wide(event);
        let Ok(receiver) = (unsafe { core.GetDevToolsProtocolEventReceiver(PCWSTR(name.as_ptr())) }) else {
            return false;
        };
        let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = &args {
                let mut raw = windows::core::PWSTR::null();
                let got = unsafe { args.ParameterObjectAsJson(&mut raw) }.is_ok();
                if got {
                    f(&take_pwstr(raw));
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &mut token).is_ok() }
    };
    let data = Box::new(|json: &str| {
        PROBE.with(|slot| {
            if let Some(current) = slot.borrow_mut().as_mut().and_then(|probe| probe.current.as_mut()) {
                current.chunks.push(json.to_string());
            }
        })
    });
    let done = Box::new(|_: &str| complete());
    if on("Tracing.dataCollected", data) && on("Tracing.tracingComplete", done) {
        LISTENING.with(|slot| slot.borrow_mut().push(core.clone()));
    }
}

/// 调页面引擎的调试协议，回话时把「成没成、回了什么」交给 `done`
fn call(core: &ICoreWebView2, method: &str, params: &str, done: impl FnOnce(bool, String) + 'static) -> bool {
    let (method, params) = (crate::win::wide(method), crate::win::wide(params));
    let done = RefCell::new(Some(done));
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |code, json| {
        if let Some(done) = done.borrow_mut().take() {
            done(code.is_ok(), json.to_string());
        }
        Ok(())
    }));
    unsafe { core.CallDevToolsProtocolMethod(PCWSTR(method.as_ptr()), PCWSTR(params.as_ptr()), &handler).is_ok() }
}

/// 从一段追踪数据里挑出标记：(发出它的进程号, 标记名)。
/// 每条事件是一个 JSON 对象，键按字母序排、`pid` 排在事件名后面：得先圈出这条事件自己的对象，再在里头找
fn marks_in(json: &str, out: &mut Vec<(u32, String)>) {
    let mut at = 0;
    while let Some(found) = json[at..].find(MARK) {
        let start = at + found;
        let name = json[start..].split('"').next().unwrap_or("");
        if let Some(pid) = enclosing_object(json, start).and_then(object_pid) {
            out.push((pid, name.to_string()));
        }
        at = start + MARK.len();
    }
}

/// `at` 所在的那个最外层对象（数组元素那一层）的文本：从它开头的 `{` 到配对的 `}`。
/// 只数花括号、不看字符串里的，追踪数据里没有带花括号的事件名
fn enclosing_object(json: &str, at: usize) -> Option<&str> {
    let bytes = json.as_bytes();
    let mut depth = 0usize;
    let mut open = None;
    for i in (0..at).rev() {
        match bytes[i] {
            b'}' => depth += 1,
            b'{' => {
                if depth == 0 {
                    open = Some(i);
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    let open = open?;
    let mut depth = 0usize;
    for i in open..bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return json.get(open..=i);
                }
            }
            _ => {}
        }
    }
    None
}

/// 对象自己的 pid（不算 args 里嵌套的）
fn object_pid(object: &str) -> Option<u32> {
    let bytes = object.as_bytes();
    let mut depth = 0usize;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b'"' if depth == 1 && object[i..].starts_with("\"pid\"") => {
                let rest = object[i + 5..].trim_start_matches(|c: char| c == ':' || c == ' ' || c == '\t');
                return rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok();
            }
            _ => {}
        }
    }
    None
}

// ---- 给自检程序用的入口。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 各标签此刻对应的页面进程号（按标签顺序；没查到是 None）
    pub fn tab_pids() -> Vec<Option<u32>> {
        tabs().into_iter().map(|(id, _, _)| TAB_PID.with(|slot| slot.borrow().get(&id).copied())).collect()
    }

    /// 有没有探测在进行中
    pub fn probing() -> bool {
        PROBE.with(|slot| slot.borrow().is_some())
    }

    /// 上一次探测里收到的追踪数据：每个标签一段（标签编号, 原文），排错用
    pub fn trace_data() -> Vec<(u64, String)> {
        CHUNKS.with(|slot| slot.borrow().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_paired_with_the_process_that_made_them() {
        // 追踪数据的真身（实测）：键按字母序排，pid 排在事件名后面，前面还夹着这个进程的元数据事件。
        // 同一个标记打了几轮就有几条，每条都得取到自己的 pid
        let json = r#"{"value":[{"args":{"name":"swapper"},"cat":"__metadata","name":"thread_name","ph":"M","pid":0,"tid":0,"ts":0},{"args":{"name":"CrRendererMain"},"cat":"__metadata","name":"thread_name","ph":"M","pid":2956,"tid":40,"ts":0},{"args":{"name":"Renderer"},"cat":"__metadata","name":"process_name","ph":"M","pid":2956,"tid":0,"ts":0},{"args":{"data":{"callTime":1.0}},"cat":"blink.user_timing","name":"x1b.page.7","ph":"I","pid":2956,"s":"t","tid":40,"ts":1},{"args":{"data":{}},"cat":"blink.user_timing","name":"x1b.page.7","ph":"I","pid":2956,"s":"t","tid":40,"ts":2}]}"#;
        let mut out = Vec::new();
        marks_in(json, &mut out);
        assert_eq!(
            out,
            vec![(2956, "x1b.page.7".to_string()), (2956, "x1b.page.7".to_string())]
        );

        // 冒号后面带空格的写法；页面上别的计时标记、名字只沾一点边的都不算
        let json = r#"{"value":[{"args":{},"cat":"blink.user_timing","name":"mine","ph":"I","pid": 12,"tid":1,"ts":1},{"args":{},"cat":"blink.user_timing","name":"x1b.page.15","ph":"I","pid": 34,"tid":1,"ts":2},{"args":{},"name":"x1b.page","ph":"I","pid":56,"tid":1,"ts":3}]}"#;
        let mut out = Vec::new();
        marks_in(json, &mut out);
        assert_eq!(out, vec![(34, "x1b.page.15".to_string())]);

        // args 里带着标记名的是别的记录（比如 measure 的细节），不是标记本身；args 里有中文、有嵌套
        let json = r#"{"value":[{"args":{"detail":"x1b.page.3","title":"网页标题"},"cat":"blink.user_timing","name":"x1b.measure","ph":"b","pid":5,"tid":1,"ts":1},{"args":{"data":{"x1b.page.3":1}},"cat":"blink.user_timing","name":"x1b.page.3","ph":"I","pid":78,"tid":1,"ts":2}]}"#;
        let mut out = Vec::new();
        marks_in(json, &mut out);
        assert_eq!(out, vec![(78, "x1b.page.3".to_string())]);
    }

    #[test]
    fn the_object_a_position_sits_in_is_found_by_matching_braces() {
        let json = r#"[{"pid":1,"args":{"a":{"b":1}},"name":"x"},{"pid":2}]"#;
        let at = json.find("x\"").unwrap();
        assert_eq!(enclosing_object(json, at), Some(r#"{"pid":1,"args":{"a":{"b":1}},"name":"x"}"#));
        assert_eq!(object_pid(r#"{"pid":1,"args":{"pid":9},"name":"x"}"#), Some(1));
        assert_eq!(object_pid(r#"{"args":{"pid":9},"name":"x"}"#), None);
    }
}
