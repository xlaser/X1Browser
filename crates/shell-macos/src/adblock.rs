//! 广告过滤：规则订阅缓存、后台下载/转换、主线程编译 WKContentRuleList，并同步到新建/刷新页面。
//!
//! 规则转换（ABP → 内容拦截器 JSON）在后台线程做（纯 Rust）；`WKContentRuleList`
//! 的编译与挂载在主线程（这些类型是 MainThreadOnly，实测编译回调也在主线程）。
//! 订阅地址与自定义规则来自设置；没有网络时用应用包内置的兜底规则。

use crate::shell::with_shell;
use lite_core::adblock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_foundation::{
    NSBundle, NSData, NSError, NSString, NSURL, NSURLRequest, NSURLResponse, NSURLSession,
};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKWebView, WKWebViewConfiguration};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 每个规则列表最多 2 万条（Safari 对单个列表有大小限制；实测全量约 15 万条
/// 按此拆分后 8 块都能编译，总共约 3 秒）
/// 规则转换/缓存格式版本：转换逻辑变化时递增，旧缓存自动失效重建
const CACHE_VERSION: &str = "v3";
const CHUNK: usize = 20_000;

enum Outcome {
    Rules {
        /// 按块切好的内容拦截器 JSON（每块一个规则列表）
        chunks: Vec<String>,
        count: usize,
        updated: u64,
        /// 类型开关 + 白名单的指纹（缓存按它失效）
        sig: String,
    },
    Failed(String),
}

struct CompileJob {
    remaining: usize,
    error: Option<String>,
    lists: Vec<Option<Retained<WKContentRuleList>>>,
    count: usize,
    updated: u64,
}

/// 启动时先查系统已经编译过的列表；只有缺失时才退回 CompileJob。
struct LookupJob {
    remaining: usize,
    lists: Vec<Option<Retained<WKContentRuleList>>>,
    chunks: Vec<String>,
    count: usize,
    updated: u64,
}

struct State {
    lists: Vec<Retained<WKContentRuleList>>,
    count: usize,
    updated: Option<u64>,
    error: Option<String>,
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State {
        lists: Vec::new(),
        count: 0,
        updated: None,
        error: None,
    }) };
    /// 正在进行的多块编译任务
    static JOB: RefCell<Option<CompileJob>> = const { RefCell::new(None) };
    /// 启动时查询系统已编译列表的任务
    static LOOKUP: RefCell<Option<LookupJob>> = const { RefCell::new(None) };
    /// 后台任务结果（线程间交接）
    static PENDING: Arc<Mutex<Option<Outcome>>> = Arc::new(Mutex::new(None));
}

/// 后台任务是否在跑（跨线程）
static RUNNING: AtomicBool = AtomicBool::new(false);

fn enabled() -> bool {
    with_shell(|sh| sh.prefs.borrow().adblock_enabled).unwrap_or(true)
}

/// 主线程上取一份类型开关和白名单的快照（后台线程读不到设置）
fn controls_snapshot() -> (adblock::FilterTypes, String) {
    with_shell(|sh| {
        let p = sh.prefs.borrow();
        (p.adblock_types, p.adblock_whitelist.clone())
    })
    .unwrap_or((adblock::FilterTypes::all(), String::new()))
}

/// 类型开关和白名单的指纹：放进缓存头，设置变了旧缓存自动作废
fn controls_key(types: adblock::FilterTypes, whitelist: &str) -> String {
    format!("{}|{}", types.to_list(), lite_core::whitelist::parse(whitelist).join(","))
}

/// 启动规则仍在转换/编译，且没有旧规则可用：此时加载页面会漏过广告请求。
/// 有旧规则时更新不阻塞新页面，继续使用旧规则，更新完成后刷新即可切换。
fn load_pending() -> bool {
    if !enabled() {
        return false;
    }
    let empty = STATE.with(|s| s.borrow().lists.is_empty());
    let compiling = JOB.with(|j| j.borrow().is_some())
        || LOOKUP.with(|j| j.borrow().is_some());
    empty && (compiling || RUNNING.load(Ordering::SeqCst))
}

/// 只有网络页面需要等广告规则；about:blank、起始页和 data: 不应被无故延迟。
/// 白名单站点、或者所有过滤类型都关掉了也不用等。
pub fn should_defer(url: &str) -> bool {
    let network = url
        .split_once(':')
        .is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        });
    if !network {
        return false;
    }
    let (types, whitelist) = controls_snapshot();
    if (!types.any_network() && !types.hide) || adblock::whitelisted(url, &whitelist) {
        return false;
    }
    load_pending()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn config_dir() -> PathBuf {
    lite_core::paths::config_dir().join("adblock")
}

/// 随包分发的完整规则（四个订阅）。
/// 打包运行时从 `.app/Contents/Resources/adblock` 读；开发运行（裸二进制）时
/// `NSBundle` 指向 target/debug、没有 adblock 目录，要回退到仓库资源目录。
fn bundled_texts() -> Option<Vec<String>> {
    const FILES: [&str; 4] = [
        "easylist.txt",
        "easyprivacy.txt",
        "ublock-filters.txt",
        "easylist-china.txt",
    ];
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = NSBundle::mainBundle().resourcePath() {
        dirs.push(PathBuf::from(dir.to_string()).join("adblock"));
    }
    if let Some(dir) = option_env!("CARGO_MANIFEST_DIR") {
        dirs.push(PathBuf::from(dir).join("../../platform/macos/resources/adblock"));
    }
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let mut texts = Vec::new();
        for name in FILES {
            if let Ok(t) = std::fs::read_to_string(dir.join(name)) {
                texts.push(t);
            }
        }
        if !texts.is_empty() {
            return Some(texts);
        }
    }
    None
}

/// 当前设置下的规则（编译结果再套上类型开关和白名单）；一并带上内置补充规则
fn build_rules(
    texts: &[String],
    types: adblock::FilterTypes,
    whitelist: &str,
) -> (Vec<String>, usize) {
    let mut refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
    refs.push(adblock::QUICK_FIXES);
    let compiled = adblock::compile(&refs);
    let rules = adblock::apply_controls(&compiled.rules, types, whitelist);
    let chunks: Vec<String> = rules.chunks(CHUNK).map(adblock::rules_to_json).collect();
    (chunks, rules.len())
}

/// 磁盘上上次下载的订阅 + 自定义规则；一份都没有就用随包分发的完整规则
fn source_texts() -> Option<Vec<String>> {
    let dir = config_dir();
    let mut texts = Vec::new();
    for i in 0.. {
        match std::fs::read_to_string(dir.join(format!("sub-{i}.txt"))) {
            Ok(t) => texts.push(t),
            Err(_) => break,
        }
    }
    let custom = std::fs::read_to_string(dir.join("custom.txt")).unwrap_or_default();
    if !texts.iter().all(|t| t.trim().is_empty()) || !custom.trim().is_empty() {
        if !custom.trim().is_empty() {
            texts.push(custom);
        }
        if !texts.is_empty() {
            return Some(texts);
        }
    }
    bundled_texts()
}

/// 启动：有 JSON 缓存先查系统编译列表，缺失才编译；没有缓存就用内置规则后台转换
pub fn init() {
    if !enabled() {
        return;
    }
    let ready = STATE.with(|s| !s.borrow().lists.is_empty());
    let compiling = JOB.with(|j| j.borrow().is_some())
        || LOOKUP.with(|j| j.borrow().is_some());
    if ready || compiling || RUNNING.load(Ordering::SeqCst) {
        return;
    }
    match read_cache() {
        Some((chunks, count, updated)) => {
            lookup_or_compile_chunks(chunks, count, updated);
        }
        None => spawn_conversion(),
    }
}

/// 读分块缓存（meta.txt：version / 开关指纹 / count / updated / chunks，规则在 rules-<i>.json）
fn read_cache() -> Option<(Vec<String>, usize, u64)> {
    let dir = config_dir();
    let meta = std::fs::read_to_string(dir.join("meta.txt")).ok()?;
    let mut lines = meta.lines();
    if lines.next()?.trim() != CACHE_VERSION {
        return None; // 旧版本转换结果，丢弃重建
    }
    let (types, whitelist) = controls_snapshot();
    if lines.next()?.trim() != controls_key(types, &whitelist) {
        return None; // 类型开关 / 白名单改过：按新设置重建
    }
    let count: usize = lines.next()?.trim().parse().ok()?;
    let updated: u64 = lines.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
    let chunks_n: usize = lines.next()?.trim().parse().ok()?;
    if chunks_n == 0 || chunks_n > 100 {
        return None;
    }
    let mut chunks = Vec::with_capacity(chunks_n);
    for i in 0..chunks_n {
        chunks.push(std::fs::read_to_string(dir.join(format!("rules-{i}.json"))).ok()?);
    }
    Some((chunks, count, updated))
}

fn write_cache(chunks: &[String], count: usize, updated: u64, sig: &str) {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if (name.starts_with("rules-") && name.ends_with(".json")) || name == "rules.json" {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    for (i, json) in chunks.iter().enumerate() {
        let _ = std::fs::write(dir.join(format!("rules-{i}.json")), json);
    }
    let _ = std::fs::write(
        dir.join("meta.txt"),
        format!("{CACHE_VERSION}\n{sig}\n{count}\n{updated}\n{}\n", chunks.len()),
    );
}

/// 启动优先读取系统持久化的编译结果。标识符由规则内容哈希决定，更新后自然不会命中旧列表。
fn lookup_or_compile_chunks(chunks: Vec<String>, count: usize, updated: u64) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
        return;
    };
    let n = chunks.len();
    if n == 0 {
        return;
    }
    LOOKUP.with(|job| {
        *job.borrow_mut() = Some(LookupJob {
            remaining: n,
            lists: vec![None; n],
            chunks,
            count,
            updated,
        });
    });
    for idx in 0..n {
        let json = LOOKUP.with(|job| job.borrow().as_ref().unwrap().chunks[idx].clone());
        let identifier = format!("lite-adblock-{:016x}-{idx}", fnv(&json));
        let id_ns = NSString::from_str(&identifier);
        let block = block2::RcBlock::new(move |list: *mut WKContentRuleList, _err: *mut NSError| {
            let retained = if list.is_null() {
                None
            } else {
                unsafe { Retained::retain(list) }
            };
            let finished = LOOKUP.with(|job| {
                let mut guard = job.borrow_mut();
                let Some(job) = guard.as_mut() else {
                    return None;
                };
                job.lists[idx] = retained;
                job.remaining -= 1;
                if job.remaining == 0 {
                    guard.take()
                } else {
                    None
                }
            });
            if let Some(job) = finished {
                let complete = job.lists.iter().all(|list| list.is_some());
                let lists: Vec<Retained<WKContentRuleList>> =
                    job.lists.iter().flatten().cloned().collect();
                if complete && lists.len() == n {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.lists = lists;
                        s.count = job.count;
                        s.updated = Some(job.updated);
                        s.error = None;
                    });
                    with_shell(|sh| sh.load_deferred_tabs());
                } else {
                    // 任一块没有系统编译缓存（首次使用或更新后），退回完整编译
                    compile_chunks(job.chunks, job.count, job.updated);
                }
            }
        });
        unsafe {
            store.lookUpContentRuleListForIdentifier_completionHandler(
                Some(&*id_ns),
                Some(&*block),
            );
        }
    }
}

/// 逐块编译（编译回调在主线程），全部成功后才替换生效的规则
fn compile_chunks(chunks: Vec<String>, count: usize, updated: u64) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
        return;
    };
    let n = chunks.len();
    if n == 0 {
        return;
    }
    JOB.with(|j| {
        *j.borrow_mut() = Some(CompileJob {
            remaining: n,
            error: None,
            lists: vec![None; n],
            count,
            updated,
        })
    });
    for (idx, json) in chunks.into_iter().enumerate() {
        let identifier = format!("lite-adblock-{:016x}-{idx}", fnv(&json));
        let id_ns = NSString::from_str(&identifier);
        let json_ns = NSString::from_str(&json);
        let block = block2::RcBlock::new(move |list: *mut WKContentRuleList, err: *mut NSError| {
            let retained = if list.is_null() {
                None
            } else {
                unsafe { Retained::retain(list) }
            };
            let err_msg = if retained.is_none() {
                Some(if err.is_null() {
                    "规则编译失败".to_string()
                } else {
                    format!(
                        "规则块 {idx} 编译失败: {}",
                        unsafe { (*err).localizedDescription() }
                    )
                })
            } else {
                None
            };
            // 完成时把 job 取出来处理，避免在借用期间再次 borrow_mut
            let finished = JOB.with(|j| {
                let mut guard = j.borrow_mut();
                let Some(job) = guard.as_mut() else {
                    return None;
                };
                if let Some(msg) = err_msg {
                    job.error = Some(msg);
                }
                job.lists[idx] = retained;
                job.remaining -= 1;
                if job.remaining == 0 {
                    guard.take()
                } else {
                    None
                }
            });
            if let Some(job) = finished {
                let ok = job.error.is_none();
                let lists: Vec<Retained<WKContentRuleList>> =
                    job.lists.iter().flatten().cloned().collect();
                if ok && lists.len() == n {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.lists = lists;
                        s.count = job.count;
                        s.updated = Some(job.updated);
                        s.error = None;
                    });
                } else {
                    STATE.with(|s| s.borrow_mut().error = job.error.clone());
                }
                // 首个页面可能一直在等这批规则；成功时装上规则再加载，失败也不能卡住页面
                with_shell(|sh| sh.load_deferred_tabs());
            }
        });
        unsafe {
            store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                Some(&*id_ns),
                Some(&*json_ns),
                Some(&*block),
            );
        }
    }
}

/// 后台转换规则（磁盘上的订阅，没有就用随包分发的完整规则）→ 主线程编译
fn spawn_conversion() {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let pending = PENDING.with(|p| p.clone());
    let (types, whitelist) = controls_snapshot();
    let sig = controls_key(types, &whitelist);
    std::thread::spawn(move || {
        let outcome = match source_texts() {
            Some(texts) => {
                let (chunks, count) = build_rules(&texts, types, &whitelist);
                if count == 0 {
                    Outcome::Failed("规则转换结果为空".into())
                } else {
                    Outcome::Rules {
                        chunks,
                        count,
                        updated: now_secs(),
                        sig,
                    }
                }
            }
            None => Outcome::Failed("找不到内置规则文件".into()),
        };
        *pending.lock().unwrap() = Some(outcome);
        RUNNING.store(false, Ordering::SeqCst);
    });
}

/// 设置里的过滤开关 / 类型 / 白名单变了：丢掉当前规则，按新设置重新编译（新标签 / 刷新后生效）
pub fn reload() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.lists.clear();
        s.count = 0;
        s.error = None;
    });
    LOOKUP.with(|j| *j.borrow_mut() = None);
    JOB.with(|j| *j.borrow_mut() = None);
    PENDING.with(|p| *p.lock().unwrap_or_else(|e| e.into_inner()) = None);
    RUNNING.store(false, Ordering::SeqCst);
    let _ = std::fs::remove_file(config_dir().join("meta.txt"));
    if enabled() {
        spawn_conversion();
    }
}

/// 主线程轮询（`litePoll:` 里调用）：处理后台任务结果 → 写缓存 → 编译
pub fn poll() {
    let Some(outcome) = PENDING.with(|p| p.lock().unwrap().take()) else {
        return;
    };
    match outcome {
        Outcome::Rules {
            chunks,
            count,
            updated,
            sig,
        } => {
            write_cache(&chunks, count, updated, &sig);
            lookup_or_compile_chunks(chunks, count, updated);
        }
        Outcome::Failed(msg) => {
            STATE.with(|s| s.borrow_mut().error = Some(msg));
            with_shell(|sh| sh.load_deferred_tabs());
        }
    }
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// 同步当前规则到配置：先移旧列表再按开关安装；创建 WebView 前或刷新前都可调用
pub fn apply_to(config: &WKWebViewConfiguration) {
    let controller = unsafe { config.userContentController() };
    // 配置也可能来自一个已有页面：先清掉旧列表，否则更新/关闭过滤后旧规则仍在
    unsafe { controller.removeAllContentRuleLists() };
    if !enabled() {
        return;
    }
    STATE.with(|s| {
        for list in &s.borrow().lists {
            unsafe { controller.addContentRuleList(list) };
        }
    });
}

/// 给已经创建的 WebView 同步当前规则；新建、暂缓后首次加载、刷新共用这一条路径。
pub fn apply_to_webview(webview: &WKWebView) {
    let config = unsafe { webview.configuration() };
    apply_to(&config);
}

/// 设置里的「更新规则」：后台下载订阅 → 合并自定义规则 → 转换 → 主线程编译
pub fn update(subscriptions: &str, custom: &str) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let pending = PENDING.with(|p| p.clone());
    let urls: Vec<String> = subscriptions
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();
    let custom = custom.to_string();
    let (types, whitelist) = controls_snapshot();
    let sig = controls_key(types, &whitelist);
    std::thread::spawn(move || {
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        let mut texts = Vec::new();
        let mut errors = Vec::new();
        for (i, url) in urls.iter().enumerate() {
            let path = dir.join(format!("sub-{i}.txt"));
            match download(url) {
                Ok(text) => {
                    let _ = std::fs::write(&path, &text);
                    texts.push(text);
                }
                Err(e) => {
                    errors.push(format!("{url}: {e}"));
                    // 下载失败时沿用上次成功下载的缓存
                    if let Ok(old) = std::fs::read_to_string(&path) {
                        texts.push(old);
                    }
                }
            }
        }
        if !custom.trim().is_empty() {
            texts.push(custom);
        }
        let outcome = if texts.is_empty() {
            Outcome::Failed(if errors.is_empty() {
                "没有可用的规则".to_string()
            } else {
                errors.join("; ")
            })
        } else {
            let (chunks, count) = build_rules(&texts, types, &whitelist);
            if count == 0 {
                Outcome::Failed("规则转换结果为空".to_string())
            } else {
                Outcome::Rules {
                    chunks,
                    count,
                    updated: now_secs(),
                    sig,
                }
            }
        };
        *pending.lock().unwrap() = Some(outcome);
        RUNNING.store(false, Ordering::SeqCst);
    });
}

/// 下载一个订阅（在后台线程用，等 URLSession 的回调）
fn download(url: &str) -> Result<String, String> {
    let nsurl = NSURL::URLWithString(&NSString::from_str(url)).ok_or("无效的订阅地址")?;
    let req = NSURLRequest::requestWithURL(&nsurl);
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let block = block2::RcBlock::new(
        move |data: *mut NSData, _resp: *mut NSURLResponse, err: *mut NSError| {
            let result = if data.is_null() {
                let msg = if err.is_null() {
                    "下载失败".to_string()
                } else {
                    unsafe { (*err).localizedDescription().to_string() }
                };
                Err(msg)
            } else {
                Ok(unsafe { copy_data(&*data) })
            };
            if let Some(tx) = tx.lock().unwrap().take() {
                let _ = tx.send(result);
            }
        },
    );
    let session = NSURLSession::sharedSession();
    let task = unsafe { session.dataTaskWithRequest_completionHandler(&req, &block) };
    task.resume();
    let bytes = rx
        .recv_timeout(Duration::from_secs(60))
        .map_err(|_| "下载超时".to_string())??;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

fn copy_data(data: &NSData) -> Vec<u8> {
    let len = data.length();
    let mut out = vec![0u8; len];
    if len > 0 {
        if let Some(ptr) = std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void) {
            unsafe { data.getBytes_length(ptr, len) };
        }
    }
    out
}

/// 设置界面显示用：规则条数 / 上次更新时间 / 错误 / 是否正在更新
pub fn status() -> (usize, Option<u64>, Option<String>, bool) {
    STATE.with(|s| {
        let s = s.borrow();
        (
            if s.lists.is_empty() { 0 } else { s.count },
            s.updated,
            s.error.clone(),
            RUNNING.load(Ordering::SeqCst),
        )
    })
}
