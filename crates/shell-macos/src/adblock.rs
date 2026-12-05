//! 广告过滤：规则订阅缓存、后台下载/转换、主线程编译 WKContentRuleList 并挂到新标签。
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
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKWebViewConfiguration};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 每个规则列表最多 2 万条（Safari 对单个列表有大小限制；实测全量约 15 万条
/// 按此拆分后 8 块都能编译，总共约 3 秒）
const CHUNK: usize = 20_000;

enum Outcome {
    Rules {
        /// 按块切好的内容拦截器 JSON（每块一个规则列表）
        chunks: Vec<String>,
        count: usize,
        updated: u64,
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
    /// 后台任务结果（线程间交接）
    static PENDING: Arc<Mutex<Option<Outcome>>> = Arc::new(Mutex::new(None));
}

/// 后台任务是否在跑（跨线程）
static RUNNING: AtomicBool = AtomicBool::new(false);

fn enabled() -> bool {
    with_shell(|sh| sh.prefs.borrow().adblock_enabled).unwrap_or(true)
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

/// 启动：有缓存直接编译；没有就用内置规则后台转换
pub fn init() {
    if !enabled() {
        return;
    }
    match read_cache() {
        Some((chunks, count, updated)) => {
            compile_chunks(chunks, count, updated);
        }
        None => spawn_conversion(),
    }
}

/// 读分块缓存（meta.txt：count / updated / chunks，规则在 rules-<i>.json）
fn read_cache() -> Option<(Vec<String>, usize, u64)> {
    let dir = config_dir();
    let meta = std::fs::read_to_string(dir.join("meta.txt")).ok()?;
    let mut lines = meta.lines();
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

fn write_cache(chunks: &[String], count: usize, updated: u64) {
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
        format!("{count}\n{updated}\n{}\n", chunks.len()),
    );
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

/// 后台转换随包分发的完整规则（首次启动、没有用户缓存时）
fn spawn_conversion() {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let pending = PENDING.with(|p| p.clone());
    std::thread::spawn(move || {
        let outcome = match bundled_texts() {
            Some(texts) => {
                let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
                let compiled = adblock::compile(&refs);
                if compiled.rules.is_empty() {
                    Outcome::Failed("内置规则转换结果为空".into())
                } else {
                    let chunks: Vec<String> = compiled
                        .rules
                        .chunks(CHUNK)
                        .map(adblock::rules_to_json)
                        .collect();
                    Outcome::Rules {
                        chunks,
                        count: compiled.rules.len(),
                        updated: now_secs(),
                    }
                }
            }
            None => Outcome::Failed("找不到内置规则文件".into()),
        };
        *pending.lock().unwrap() = Some(outcome);
        RUNNING.store(false, Ordering::SeqCst);
    });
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
        } => {
            write_cache(&chunks, count, updated);
            compile_chunks(chunks, count, updated);
        }
        Outcome::Failed(msg) => {
            STATE.with(|s| s.borrow_mut().error = Some(msg));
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

/// 新建标签时挂规则（必须在创建 webview 之前调用）
pub fn apply_to(config: &WKWebViewConfiguration) {
    if !enabled() {
        return;
    }
    STATE.with(|s| {
        for list in &s.borrow().lists {
            unsafe { config.userContentController().addContentRuleList(list) };
        }
    });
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
            let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
            let compiled = adblock::compile(&refs);
            Outcome::Rules {
                chunks: compiled
                    .rules
                    .chunks(CHUNK)
                    .map(adblock::rules_to_json)
                    .collect(),
                count: compiled.rules.len(),
                updated: now_secs(),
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
