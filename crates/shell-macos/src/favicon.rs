//! 网站图标：标签页的图标 + 站点图标库（收藏夹 / 收藏栏 / 历史共用）。
//! 网络回调只把字节送进跨线程队列；NSImage 解码与界面更新都在主线程 poll 里完成。
//! 标签页的每个请求带稳定标签 ID + 导航代次，旧导航、已关闭标签的晚到结果直接丢弃。
//!
//! 站点图标按站点（scheme://host[:port]）缓存：内存里一份，磁盘上 icons.db 一份（加密）。
//! 同一站点本次会话只取一次：先 /favicon.ico，不是图片再读触发取图的那条页面里声明的图标。

use crate::shell::{with_shell, Shell, Tab};
use block2::RcBlock;
use lite_core::icons::{declared_icon_hrefs, icon_url, site_key, IconStore, MAX_PNG_BYTES};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send, AnyThread};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSHTTPURLResponse, NSPoint, NSRect, NSSize, NSString, NSURL,
    NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
};
use objc2_web_kit::WKWebView;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;
const REQUEST_TIMEOUT_SECS: f64 = 10.0;
/// 图标统一转存成这个边长的位图：16pt 图标在 Retina 下正好 32px
const CANVAS_PX: f64 = 32.0;
/// 缓存里的图片按这个点尺寸使用（标签栏、列表、收藏栏、菜单都是 16pt）
pub const ICON_PT: f64 = 16.0;
/// 同时取图的站点数
const MAX_SITE_FETCHES: usize = 4;
/// 页面声明的图标最多试前几个
const MAX_DECLARED_TRIES: usize = 3;
/// 内存里最多记多少个站点（磁盘上的上限见 `lite_core::icons::MAX_ICONS`）
const MAX_MEMORY_SITES: usize = 2000;

/// 只返回 URL 字符串，不把图片二进制拖进 WebKit 的 JavaScript 桥。
const ICON_SCRIPT: &str = r#"(() => {
    const links = Array.from(document.querySelectorAll('link[rel]')).filter(link => {
        const tokens = link.rel.toLowerCase().split(/\s+/);
        return tokens.includes('icon') || tokens.includes('apple-touch-icon') ||
            tokens.includes('apple-touch-icon-precomposed');
    });
    const score = link => {
        const rel = link.rel.toLowerCase();
        if (rel.includes('apple-touch-icon')) return 1;
        const sizes = link.sizes.value.toLowerCase().trim();
        if (sizes === 'any') return 5;
        const tokens = sizes.split(/\s+/);
        if (tokens.includes('32x32')) return 4;
        if (tokens.includes('16x16')) return 3;
        return 2;
    };
    links.sort((a, b) => score(b) - score(a));
    return links.length ? links[0].href : '';
})()"#;

/// 一个站点取到的图标：图片给界面直接用，PNG 字节用来落盘和比较
struct Icon {
    image: Retained<NSImage>,
    png: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SiteState {
    Loading,
    Failed,
    Ready,
}

struct Site {
    state: SiteState,
    icon: Option<Rc<Icon>>,
    /// 当前 Loading 任务的代次；Ready / Failed 没有可继续处理的站点任务。
    task_generation: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SiteStep {
    /// 站点根目录的 /favicon.ico
    Root,
    /// 触发取图的那条页面（找它声明的图标）
    Page,
    /// 页面声明的第几个图标
    Declared(usize),
}

/// 一个站点的一次取图任务
#[derive(Clone)]
struct Job {
    site: String,
    page_url: String,
    step: SiteStep,
    /// 只有仍是这个代次的 Loading 任务才能改变站点状态。
    task_generation: u64,
    /// 请求启动时的隐私代次；清理前的晚到结果不能重进内存缓存或落盘。
    privacy_generation: u64,
    /// 页面声明的图标地址（已解析成绝对地址），`Declared` 步骤逐个试
    candidates: Vec<String>,
}

#[derive(Clone)]
enum Target {
    Tab {
        tab_id: u64,
        generation: u64,
        privacy_generation: u64,
        fallback: Option<String>,
        /// 页面所在的站点：取到图标后记进站点图标库
        site: Option<String>,
    },
    Site(Job),
}

struct Outcome {
    target: Target,
    url: String,
    bytes: Option<Vec<u8>>,
}

fn outcomes() -> &'static Mutex<Vec<Outcome>> {
    static OUTCOMES: OnceLock<Mutex<Vec<Outcome>>> = OnceLock::new();
    OUTCOMES.get_or_init(|| Mutex::new(Vec::new()))
}

thread_local! {
    /// ephemeral：缓存和 Cookie 都只留在本会话内存里，不写磁盘，也不借用其它应用的登录态。
    static SESSION: RefCell<Option<Retained<NSURLSession>>> = const { RefCell::new(None) };
    /// 每个站点的图标状态
    static SITES: RefCell<HashMap<String, Site>> = RefCell::new(HashMap::new());
    /// 最近使用顺序：队尾最近使用，超过上限时从队头淘汰
    static ORDER: RefCell<VecDeque<String>> = RefCell::new(VecDeque::new());
    /// 磁盘图标库；None = 还没读（首次导航提交或轮询用到时打开）
    static STORE: RefCell<Option<Result<IconStore, String>>> = const { RefCell::new(None) };
    /// 等着取图的站点
    static QUEUE: RefCell<VecDeque<Job>> = RefCell::new(VecDeque::new());
    static IN_FLIGHT: Cell<usize> = const { Cell::new(0) };
    static NEXT_SITE_GENERATION: Cell<u64> = const { Cell::new(0) };
    /// 清空历史 / 关闭历史记录时递增；请求只认启动时的代次。
    static PRIVACY_GENERATION: Cell<u64> = const { Cell::new(0) };
    /// 自检用：不联网，下载改由它应答
    static OFFLINE: RefCell<Option<Rc<dyn Fn(&str) -> Option<Vec<u8>>>>> = RefCell::new(None);
}

// ============ 标签页 ============

fn current_privacy_generation() -> u64 {
    PRIVACY_GENERATION.with(Cell::get)
}

fn bump_privacy_generation() {
    PRIVACY_GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));
}

/// 导航提交：清掉上一页的图标。这个站点以前取到过图标的话先用着，
/// 页面加载完再按页面声明的更新。
pub fn reset(tab: &Rc<Tab>, webview: &WKWebView) {
    tab.favicon_generation
        .set(tab.favicon_generation.get().wrapping_add(1));
    *tab.favicon.borrow_mut() = None;
    tab.favicon_url.borrow_mut().clear();
    tab.favicon_loading.set(false);
    // 首次导航提交也要能预填：这里同步完成一次读库，之后仍只使用内存缓存。
    ensure_loaded();
    let Some(page_url) = (unsafe { webview.URL() }) else {
        return;
    };
    let Some(site) = page_url.absoluteString().and_then(|s| site_key(&s.to_string())) else {
        return;
    };
    let image = SITES.with(|s| {
        s.borrow()
            .get(&site)
            .and_then(|site| site.icon.as_ref())
            .map(|icon| icon.image.clone())
    });
    if let Some(image) = image {
        *tab.favicon.borrow_mut() = Some(image);
    }
}

pub fn load(tab: &Rc<Tab>, webview: &WKWebView) {
    if tab.favicon_loading.get() {
        return;
    }
    tab.favicon_loading.set(true);
    let generation = tab.favicon_generation.get();
    let privacy_generation = current_privacy_generation();
    let tab_id = tab.id;
    let Some(page_url) = (unsafe { webview.URL() }) else {
        finish(tab_id, generation);
        return;
    };
    let fallback = fallback_url(&page_url);
    let site = page_url
        .absoluteString()
        .and_then(|s| site_key(&s.to_string()));
    let block = RcBlock::new(move |value: *mut AnyObject, _error: *mut NSError| {
        if !is_current(tab_id, generation) {
            return;
        }
        let declared = if value.is_null() {
            String::new()
        } else {
            unsafe { &*(value as *const NSString) }.to_string()
        };
        let declared = declared.trim();
        let declared = if http_url(declared).is_some() {
            Some(declared.to_string())
        } else {
            None
        };
        let (url, fallback) = match declared {
            Some(url) => {
                let next_fallback = fallback
                    .as_ref()
                    .filter(|fallback| *fallback != &url)
                    .cloned();
                (url, next_fallback)
            }
            None => match fallback.clone() {
                Some(url) => (url, None),
                None => {
                    finish(tab_id, generation);
                    return;
                }
            },
        };
        download(
            Target::Tab {
                tab_id,
                generation,
                privacy_generation,
                fallback,
                site: site.clone(),
            },
            url,
        );
    });
    unsafe {
        webview
            .evaluateJavaScript_completionHandler(&NSString::from_str(ICON_SCRIPT), Some(&block));
    }
}

// ============ 主线程轮询 ============

/// 主线程轮询：解码图片、更新标签与站点图标、给排队的站点发请求。
pub fn poll() {
    ensure_loaded();
    let pending = {
        let Ok(mut outcomes) = outcomes().lock() else {
            return;
        };
        std::mem::take(&mut *outcomes)
    };
    let mut changed = false;
    for outcome in pending {
        changed |= match outcome.target {
            Target::Tab {
                tab_id,
                generation,
                privacy_generation,
                fallback,
                site,
            } => handle_tab(
                tab_id,
                generation,
                privacy_generation,
                fallback,
                site,
                outcome.url,
                outcome.bytes,
            ),
            Target::Site(job) => handle_site(job, outcome.bytes),
        };
    }
    start_queued();
    if changed {
        notify_sites_changed();
    }
}

fn handle_tab(
    tab_id: u64,
    generation: u64,
    privacy_generation: u64,
    fallback: Option<String>,
    site: Option<String>,
    url: String,
    bytes: Option<Vec<u8>>,
) -> bool {
    let icon = bytes.as_deref().and_then(normalize);
    let mut retry = None;
    let mut changed = false;
    with_shell(|sh| {
        let Some(tab) = sh
            .tabs
            .borrow()
            .iter()
            .find(|tab| tab.id == tab_id)
            .cloned()
        else {
            return;
        };
        if tab.favicon_generation.get() != generation {
            return;
        }
        if let Some(icon) = icon {
            let icon = Rc::new(icon);
            *tab.favicon.borrow_mut() = Some(icon.image.clone());
            *tab.favicon_url.borrow_mut() = url.clone();
            tab.favicon_loading.set(false);
            sh.tabbar.setNeedsDisplay(true);
            if privacy_generation == current_privacy_generation() {
                if let Some(site) = &site {
                    changed = remember_icon(site, &icon);
                    persist_icon(sh, site, &icon, changed);
                }
            }
        } else if let Some(fallback) = fallback {
            retry = Some(fallback);
        } else {
            tab.favicon_loading.set(false);
        }
    });
    if let Some(fallback) = retry {
        download(
            Target::Tab {
                tab_id,
                generation,
                privacy_generation,
                fallback: None,
                site,
            },
            fallback,
        );
    }
    changed
}

/// 一个站点的一步取图结束：成功就记下，失败就试下一步，都不行本次会话放弃。
fn handle_site(job: Job, bytes: Option<Vec<u8>>) -> bool {
    IN_FLIGHT.with(|n| n.set(n.get().saturating_sub(1)));
    let Job {
        site,
        page_url,
        step,
        task_generation,
        privacy_generation,
        candidates,
    } = job;
    if privacy_generation != current_privacy_generation() {
        return false;
    }
    // 只看仍属于当前 Loading 任务的结果。Tab 成功会把站点置为 Ready，
    // 之后晚到的 Site 成功或失败都不能再覆盖它。
    if !site_job_is_current(&site, task_generation) {
        return false;
    }
    // Page 这一步拿到的是页面本身，不是图标
    if step != SiteStep::Page {
        if let Some(icon) = bytes.as_deref().and_then(normalize) {
            return finish_site(&site, task_generation, Some(Rc::new(icon)));
        }
    }
    let next: Option<(Job, String)> = match step {
        SiteStep::Root => {
            let url = page_url.clone();
            Some((
                Job {
                    site: site.clone(),
                    page_url,
                    step: SiteStep::Page,
                    task_generation,
                    privacy_generation,
                    candidates,
                },
                url,
            ))
        }
        SiteStep::Page => {
            let candidates: Vec<String> = bytes
                .as_deref()
                .filter(|body| looks_like_html(body))
                .map(|body| {
                    let html = String::from_utf8_lossy(body);
                    declared_icon_hrefs(&html)
                        .iter()
                        .filter_map(|href| resolve_url(href, &page_url))
                        .take(MAX_DECLARED_TRIES)
                        .collect()
                })
                .unwrap_or_default();
            let url = candidates.first().cloned();
            url.map(|url| {
                (
                    Job {
                        site: site.clone(),
                        page_url,
                        step: SiteStep::Declared(0),
                        task_generation,
                        privacy_generation,
                        candidates,
                    },
                    url,
                )
            })
        }
        SiteStep::Declared(i) => candidates.get(i + 1).cloned().map(|url| {
            (
                Job {
                    site: site.clone(),
                    page_url,
                    step: SiteStep::Declared(i + 1),
                    task_generation,
                    privacy_generation,
                    candidates,
                },
                url,
            )
        }),
    };
    match next {
        Some((job, url)) => {
            // 接着试下一步，占着的并发名额不动
            IN_FLIGHT.with(|n| n.set(n.get() + 1));
            download(Target::Site(job), url);
            false
        }
        None => finish_site(&site, task_generation, None),
    }
}

fn site_job_is_current(site: &str, task_generation: u64) -> bool {
    SITES.with(|s| {
        s.borrow().get(site).is_some_and(|current| {
            current.state == SiteState::Loading && current.task_generation == task_generation
        })
    })
}

fn finish_site(site: &str, task_generation: u64, icon: Option<Rc<Icon>>) -> bool {
    let Some(icon) = icon else {
        let changed = SITES.with(|s| {
            s.borrow().get(site).is_some_and(|old| {
                old.state != SiteState::Failed || old.icon.is_some()
            })
        });
        remember(
            site.to_string(),
            Site {
                state: SiteState::Failed,
                icon: None,
                task_generation,
            },
        );
        return changed;
    };
    let changed = remember_icon(site, &icon);
    with_shell(|sh| persist_icon(sh, site, &icon, changed));
    changed
}

/// 把取到的图标记进内存。返回图片是否和原来不一样（界面要不要重绘）。
fn remember_icon(site: &str, icon: &Rc<Icon>) -> bool {
    let changed = SITES.with(|s| {
        s.borrow().get(site).map_or(true, |old| {
            old.state != SiteState::Ready
                || old.icon.as_ref().map_or(true, |old_icon| old_icon.png != icon.png)
        })
    });
    remember(
        site.to_string(),
        Site {
            state: SiteState::Ready,
            icon: Some(icon.clone()),
            task_generation: 0,
        },
    );
    changed
}

/// 「记录历史」关着时只给收藏的站点落盘：图标库本身能看出去过哪些站
fn persist_icon(sh: &Shell, site: &str, icon: &Icon, changed: bool) {
    if !changed {
        return;
    }
    let history_on = sh.prefs.borrow().history_enabled;
    if history_on || sh.site_is_bookmarked(site) {
        with_store(|store| {
            if let Err(e) = store.try_put(site, &icon.png, now_ts()) {
                eprintln!("网站图标落盘失败：{e}");
            }
        });
    }
}

fn touch_order(order: &mut VecDeque<String>, site: &str, cap: usize) -> Option<String> {
    if let Some(index) = order.iter().position(|existing| existing == site) {
        order.remove(index);
    }
    order.push_back(site.to_string());
    if order.len() > cap {
        order.pop_front()
    } else {
        None
    }
}

fn remember(site: String, state: Site) {
    let evicted = ORDER.with(|order| {
        touch_order(&mut order.borrow_mut(), &site, MAX_MEMORY_SITES)
    });
    SITES.with(|s| {
        let mut sites = s.borrow_mut();
        if let Some(oldest) = evicted {
            sites.remove(&oldest);
        }
        sites.insert(site, state);
    });
}

/// 第一次用到时读库。之后不再读盘。
fn ensure_loaded() {
    if STORE.with(|s| s.borrow().is_some()) {
        return;
    }
    STORE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return;
        }
        let opened = IconStore::open().map_err(|e| {
            eprintln!("网站图标库打不开，本次会话只放内存：{e}");
            e
        });
        if let Ok(store) = &opened {
            let history_on = with_shell(|sh| sh.prefs.borrow().history_enabled).unwrap_or(true);
            if !history_on {
                // 上次运行时历史是开着的：磁盘上可能还留着非收藏站点，按现在的规则清掉
                if let Err(e) = store.try_retain(|site| {
                    with_shell(|sh| sh.site_is_bookmarked(site)).unwrap_or(false)
                }) {
                    eprintln!("启动时清理网站图标失败：{e}");
                }
            }
            // load_all 新的在前；按相反顺序插入，ORDER 队尾始终是最近使用的站点。
            for icon in store.load_all().into_iter().rev() {
                if let Some(image) = image_from_png(&icon.png) {
                    remember(
                        icon.site,
                        Site {
                            state: SiteState::Ready,
                            icon: Some(Rc::new(Icon {
                                image,
                                png: icon.png,
                            })),
                            task_generation: 0,
                        },
                    );
                }
            }
        }
        *slot = Some(opened);
    });
}

fn with_store(f: impl FnOnce(&IconStore)) {
    STORE.with(|s| {
        if let Some(Ok(store)) = s.borrow().as_ref() {
            f(store);
        }
    });
}

// ============ 站点取图队列 ============

fn enqueue(site: String, page_url: String) {
    let task_generation = NEXT_SITE_GENERATION.with(|next| {
        let generation = next.get().wrapping_add(1);
        next.set(generation);
        generation
    });
    remember(
        site.clone(),
        Site {
            state: SiteState::Loading,
            icon: None,
            task_generation,
        },
    );
    QUEUE.with(|q| {
        q.borrow_mut().push_back(Job {
            site,
            page_url,
            step: SiteStep::Root,
            task_generation,
            privacy_generation: current_privacy_generation(),
            candidates: Vec::new(),
        })
    });
    start_queued();
}

fn start_queued() {
    loop {
        if IN_FLIGHT.with(|n| n.get()) >= MAX_SITE_FETCHES {
            return;
        }
        let Some(job) = QUEUE.with(|q| q.borrow_mut().pop_front()) else {
            return;
        };
        // 排队期间站点被清掉，或另一条通道已经完成：这个任务不再发请求。
        if job.privacy_generation != current_privacy_generation()
            || !site_job_is_current(&job.site, job.task_generation)
        {
            continue;
        }
        let url = match job.step {
            SiteStep::Root => icon_url(&job.site),
            SiteStep::Page => job.page_url.clone(),
            SiteStep::Declared(i) => job.candidates.get(i).cloned().unwrap_or_default(),
        };
        IN_FLIGHT.with(|n| n.set(n.get() + 1));
        download(Target::Site(job), url);
    }
}

// ============ 给界面用的接口 ============

/// 这条网址所在站点的图标。还没有就排队去取，本次返回 None（界面先画地球）。
pub fn site_icon(page_url: &str) -> Option<Retained<NSImage>> {
    let site = site_key(page_url)?;
    ensure_loaded();
    let (known, seen) = SITES.with(|s| {
        s.borrow()
            .get(&site)
            .map(|site| (site.icon.as_ref().map(|icon| icon.image.clone()), true))
            .unwrap_or((None, false))
    });
    match known {
        Some(image) => Some(image),
        // 正在取，或者本次会话已经失败过：不再排队
        None if seen => None,
        None => {
            enqueue(site, page_url.to_string());
            None
        }
    }
}

/// 同 `site_icon`，但没有图标时给地球：收藏栏和菜单要靠它占住位置，
/// 图标到了以后宽度才不会变。
pub fn site_icon_or_globe(page_url: &str) -> Retained<NSImage> {
    site_icon(page_url).unwrap_or_else(crate::tabbar::default_favicon)
}

/// 清空历史 / 关闭历史记录后调用：磁盘与内存里只留下 `keep` 认可的站点。
pub fn retain_sites(keep: impl Fn(&str) -> bool) {
    // 先切代次，再清理：已经进入结果队列的旧请求也不能把记录写回来。
    bump_privacy_generation();
    ensure_loaded();
    SITES.with(|s| {
        let mut sites = s.borrow_mut();
        // 被保留站点的 Ready 图标不动；Loading 没有可用图标，取消旧任务，
        // 下次绘制会按新隐私代次重新排队，不会永远卡在 Loading。
        sites.retain(|site, state| state.state != SiteState::Loading && keep(site));
        ORDER.with(|order| order.borrow_mut().retain(|site| sites.contains_key(site)));
    });
    with_store(|store| {
        if let Err(e) = store.try_retain(|site| keep(site)) {
            eprintln!("网站图标隐私清理失败：{e}");
        }
    });
    notify_sites_changed();
}

fn notify_sites_changed() {
    crate::history_panel::icons_changed();
    crate::bookmarks_panel::icons_changed();
    with_shell(|sh| sh.update_bookmark_bar_icons());
}

// ============ 下载与解码 ============

fn download(target: Target, url: String) {
    let Some(nsurl) = http_url(&url) else {
        deliver(Outcome {
            target,
            url,
            bytes: None,
        });
        return;
    };
    let offline = OFFLINE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|handler| Rc::clone(handler))
    });
    if let Some(handler) = offline {
        let bytes = handler(&url);
        deliver(Outcome { target, url, bytes });
        return;
    }
    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &nsurl,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        REQUEST_TIMEOUT_SECS,
    );
    let outcome_url = url.clone();
    let block = RcBlock::new(
        move |data: *mut NSData, response: *mut NSURLResponse, _error: *mut NSError| {
            let bytes = if data.is_null() || !successful_response(response) {
                None
            } else {
                let data = unsafe { &*data };
                if data.is_empty() || data.len() > MAX_ICON_BYTES {
                    None
                } else {
                    Some(data.to_vec())
                }
            };
            deliver(Outcome {
                target: target.clone(),
                url: outcome_url.clone(),
                bytes,
            });
        },
    );
    let task =
        unsafe { favicon_session().dataTaskWithRequest_completionHandler(&request, &block) };
    task.resume();
}

/// 回调线程只做这一件事：把结果放进队列，等主线程轮询取走
fn deliver(outcome: Outcome) {
    if let Ok(mut outcomes) = outcomes().lock() {
        outcomes.push(outcome);
    }
}

fn favicon_session() -> Retained<NSURLSession> {
    SESSION.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let config =
                objc2_foundation::NSURLSessionConfiguration::ephemeralSessionConfiguration();
            config.setTimeoutIntervalForRequest(REQUEST_TIMEOUT_SECS);
            config.setTimeoutIntervalForResource(REQUEST_TIMEOUT_SECS + 5.0);
            *slot = Some(NSURLSession::sessionWithConfiguration(&config));
        }
        slot.as_ref().unwrap().clone()
    })
}

/// 下载到的图片统一成 32×32 的 PNG（等比缩放、居中）。
/// 这样落盘的每条都很小，界面拿到的也都是 16pt 的图片。
fn normalize(bytes: &[u8]) -> Option<Icon> {
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    let data = NSData::with_bytes(bytes);
    let source = NSImage::initWithData(NSImage::alloc(), &data)?;
    let size = source.size();
    // 超大尺寸的图不碰（解码会占很多内存）
    if !(size.width > 0.0 && size.height > 0.0 && size.width <= 4096.0 && size.height <= 4096.0) {
        return None;
    }
    // 等比缩放后正好填满画布的短边：小图也放大（16×16 的图标不放大只有 8pt），大图缩小
    let scale = CANVAS_PX / size.width.max(size.height);
    let w = (size.width * scale).round().max(1.0);
    let h = (size.height * scale).round().max(1.0);
    let canvas = NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(CANVAS_PX, CANVAS_PX),
        false,
        &RcBlock::new(move |_: NSRect| {
            source.drawInRect(NSRect::new(
                NSPoint::new(((CANVAS_PX - w) / 2.0).floor(), ((CANVAS_PX - h) / 2.0).floor()),
                NSSize::new(w, h),
            ));
            Bool::YES
        }),
    );
    let tiff = canvas.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let props: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
    }?
    .to_vec();
    if png.is_empty() || png.len() > MAX_PNG_BYTES {
        return None;
    }
    Some(Icon {
        image: image_from_png(&png)?,
        png,
    })
}

/// PNG 字节 → 16pt 的图片（位图是 32px，Retina 下清晰）
fn image_from_png(png: &[u8]) -> Option<Retained<NSImage>> {
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png))?;
    image.setSize(NSSize::new(ICON_PT, ICON_PT));
    Some(image)
}

/// 响应体像不像网页（声明图标只可能在网页里）
fn looks_like_html(body: &[u8]) -> bool {
    let head = &body[..body.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    text.starts_with('<')
}

/// 相对地址按页面地址解析成绝对地址；只认 http/https
fn resolve_url(href: &str, page_url: &str) -> Option<String> {
    let page = http_url(page_url)?;
    let absolute = NSURL::URLWithString_relativeToURL(&NSString::from_str(href), Some(&page))?;
    let absolute = absolute.absoluteString()?.to_string();
    http_url(&absolute)?;
    Some(absolute)
}

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_current(tab_id: u64, generation: u64) -> bool {
    with_shell(|sh| {
        sh.tabs
            .borrow()
            .iter()
            .any(|tab| tab.id == tab_id && tab.favicon_generation.get() == generation)
    })
    .unwrap_or(false)
}

fn finish(tab_id: u64, generation: u64) {
    with_shell(|sh| {
        if let Some(tab) = sh.tabs.borrow().iter().find(|tab| tab.id == tab_id) {
            if tab.favicon_generation.get() == generation {
                tab.favicon_loading.set(false);
            }
        }
    });
}

fn http_url(url: &str) -> Option<Retained<NSURL>> {
    if url.is_empty() {
        return None;
    }
    let url = NSURL::URLWithString(&NSString::from_str(url))?;
    let scheme = url.scheme()?.to_string().to_ascii_lowercase();
    if matches!(scheme.as_str(), "http" | "https") && url.host().is_some() {
        Some(url)
    } else {
        None
    }
}

fn fallback_url(page_url: &NSURL) -> Option<String> {
    let scheme = page_url.scheme()?.to_string().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let url =
        NSURL::URLWithString_relativeToURL(&NSString::from_str("/favicon.ico"), Some(page_url))?;
    let url = url.absoluteString()?.to_string();
    http_url(&url)?;
    Some(url)
}

fn successful_response(response: *mut NSURLResponse) -> bool {
    if response.is_null() {
        return false;
    }
    unsafe {
        let object = &*(response as *const AnyObject);
        let is_http: Bool = msg_send![object, isKindOfClass: class!(NSHTTPURLResponse)];
        if !is_http.as_bool() {
            return false;
        }
        let response = &*(response as *const NSHTTPURLResponse);
        (200..300).contains(&response.statusCode())
    }
}

// ============ 自检接口（examples 用） ============

/// 自检用：不联网，下载改由这个函数应答；返回 None 表示请求失败
#[allow(dead_code)]
pub fn debug_set_offline_fetch(handler: Option<Box<dyn Fn(&str) -> Option<Vec<u8>>>>) {
    OFFLINE.with(|slot| *slot.borrow_mut() = handler.map(Rc::from));
}

/// 自检用：让当前标签经正式下载通道取一张图标，不经过网络或 WebView 脚本。
#[allow(dead_code)]
pub fn debug_begin_tab_fetch(page_url: &str, icon_url: &str) -> bool {
    with_shell(|sh| {
        let Some(tab) = sh.current_tab() else {
            return false;
        };
        tab.favicon_loading.set(true);
        download(
            Target::Tab {
                tab_id: tab.id,
                generation: tab.favicon_generation.get(),
                privacy_generation: current_privacy_generation(),
                fallback: None,
                site: site_key(page_url),
            },
            icon_url.to_string(),
        );
        true
    })
    .unwrap_or(false)
}

/// 自检用：删掉磁盘上的图标库并清空内存（每个场景从零开始）
#[allow(dead_code)]
pub fn debug_reset() -> Result<(), String> {
    bump_privacy_generation();
    STORE.with(|s| *s.borrow_mut() = None);
    SITES.with(|s| s.borrow_mut().clear());
    ORDER.with(|o| o.borrow_mut().clear());
    QUEUE.with(|q| q.borrow_mut().clear());
    IN_FLIGHT.with(|n| n.set(0));
    for name in ["icons.db", "icons.db-wal", "icons.db-shm"] {
        let path = lite_core::paths::config_dir().join(name);
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("删除 {} 失败：{e}", path.display()))?;
        }
    }
    Ok(())
}

/// 自检用：清掉内存里的站点与库句柄（磁盘不动），相当于重新启动后的第一次读取
#[allow(dead_code)]
pub fn debug_forget_memory() {
    bump_privacy_generation();
    STORE.with(|s| *s.borrow_mut() = None);
    SITES.with(|s| s.borrow_mut().clear());
    ORDER.with(|o| o.borrow_mut().clear());
    QUEUE.with(|q| q.borrow_mut().clear());
    IN_FLIGHT.with(|n| n.set(0));
}

/// 自检用：某条网址所在站点的状态（loading / failed / ready）；没听说过是 None。不会触发取图
#[allow(dead_code)]
pub fn debug_site_state(page_url: &str) -> Option<&'static str> {
    let site = site_key(page_url)?;
    ensure_loaded();
    SITES.with(|s| {
        s.borrow().get(&site).map(|site| match site.state {
            SiteState::Loading => "loading",
            SiteState::Failed => "failed",
            SiteState::Ready => "ready",
        })
    })
}

/// 自检用：磁盘图标库里现有的站点，最近写入的在前
#[allow(dead_code)]
pub fn debug_stored_sites() -> Vec<String> {
    ensure_loaded();
    let mut out = Vec::new();
    with_store(|store| out = store.load_all().into_iter().map(|icon| icon.site).collect());
    out
}

/// 图标库文件的位置（自检与排错用）
#[allow(dead_code)]
pub fn debug_store_path() -> Option<PathBuf> {
    ensure_loaded();
    let mut out = None;
    with_store(|store| out = Some(store.path().to_path_buf()));
    out
}

/// 自检用：纯色 16×16 RGBA PNG，当「网站图标」用（离屏预览里看得见；透明的测试图会让人误以为没画）
#[allow(dead_code)]
pub fn debug_solid_png(rgb: [u8; 3]) -> Vec<u8> {
    const N: usize = 16;
    let mut raw = Vec::with_capacity(N * (1 + N * 4));
    for _ in 0..N {
        raw.push(0);
        for _ in 0..N {
            raw.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut checked = kind.to_vec();
        checked.extend_from_slice(data);
        out.extend_from_slice(&crc32(&checked).to_be_bytes());
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(N as u32).to_be_bytes());
    ihdr.extend_from_slice(&(N as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib_stored(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// zlib 流，内容用不压缩的存储块（PNG 允许，省得引入压缩实现）
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let count = data.len().div_ceil(65535).max(1);
    for (i, part) in data.chunks(65535).enumerate() {
        out.push(u8::from(i + 1 == count));
        out.extend_from_slice(&(part.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(part.len() as u16)).to_le_bytes());
        out.extend_from_slice(part);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for &byte in bytes {
        c ^= byte as u32;
        for _ in 0..8 {
            c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_order_refreshes_existing_sites_and_evicts_the_oldest() {
        let mut order = VecDeque::new();
        for site in ["a", "b", "c"] {
            assert_eq!(touch_order(&mut order, site, 3), None);
        }
        assert_eq!(touch_order(&mut order, "a", 3), None);
        assert_eq!(order, VecDeque::from(["b".into(), "c".into(), "a".into()]));
        assert_eq!(touch_order(&mut order, "d", 3), Some("b".to_string()));
        assert_eq!(order, VecDeque::from(["c".into(), "a".into(), "d".into()]));
    }

    #[test]
    fn only_html_bodies_are_parsed() {
        assert!(looks_like_html(b"<!doctype html><html>"));
        assert!(looks_like_html(b"\n  <html><head>"));
        assert!(looks_like_html("\u{feff}<HTML>".as_bytes()));
        assert!(!looks_like_html(b"%PDF-1.7 ..."));
        assert!(!looks_like_html(b"{\"json\": true}"));
        assert!(!looks_like_html(b""));
    }
}

/// 离屏预览图（`--ignored` 测试）用：不联网、不碰真实的数据目录，给几个站点配纯色图标
#[cfg(test)]
pub(crate) mod preview_support {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    static HOME_LOCK: Mutex<()> = Mutex::new(());

    /// 预览期间 HOME 指向临时目录：图标库不会建在真实的数据目录里。
    /// 几个预览测试共用一把进程级锁，`--ignored` 一起跑时不会互相改 HOME。
    pub struct TempHome {
        _lock: MutexGuard<'static, ()>,
        orig: Option<String>,
        path: PathBuf,
    }

    impl TempHome {
        pub fn new(tag: &str) -> Self {
            let lock = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let orig = std::env::var("HOME").ok();
            let path = std::env::temp_dir().join(format!("lite-icons-preview-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            std::env::set_var("HOME", &path);
            Self { _lock: lock, orig, path }
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            debug_forget_memory();
            match &self.orig {
                Some(h) => std::env::set_var("HOME", h),
                None => std::env::remove_var("HOME"),
            };
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// 给这些站点配上纯色图标并取进内存；其它站点取不到（界面画地球）
    pub fn load_icons(icons: &[(&str, [u8; 3])]) {
        let sites: Vec<String> = icons.iter().map(|(site, _)| site.to_string()).collect();
        let icons: Vec<(String, Vec<u8>)> =
            icons.iter().map(|(site, rgb)| (site.to_string(), debug_solid_png(*rgb))).collect();
        debug_set_offline_fetch(Some(Box::new(move |url| {
            icons
                .iter()
                .find(|(site, _)| url == &format!("{site}/favicon.ico"))
                .map(|(_, png)| png.clone())
        })));
        for site in &sites {
            site_icon(&format!("{site}/favicon.ico"));
        }
        poll();
    }

    #[test]
    fn checksums_match_reference_vectors() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let wiki = zlib_stored(b"Wikipedia");
        assert_eq!(&wiki[wiki.len() - 4..], &0x11E6_0398u32.to_be_bytes());
    }

    #[test]
    fn solid_png_has_the_png_signature_and_size() {
        let png = debug_solid_png([0x1A, 0x73, 0xE8]);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&png[16..24], &[0, 0, 0, 16, 0, 0, 0, 16]);
        assert!(png.len() < MAX_PNG_BYTES);
    }
}
