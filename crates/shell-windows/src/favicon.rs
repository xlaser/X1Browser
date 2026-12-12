//! 网站图标：标签页的图标 + 站点图标库（收藏夹 / 收藏栏 / 历史共用）。
//! 下载在后台线程（WinHTTP），只把字节送进跨线程队列；解码与界面更新都在主线程 poll 里完成。
//! 标签页的每个请求带稳定标签 ID + 导航代次，旧导航、已关闭标签的晚到结果直接丢弃。
//!
//! 站点图标按站点（scheme://host[:port]）缓存：内存里一份，磁盘上 icons.db 一份（加密）。
//! 同一站点本次会话只取一次：先 /favicon.ico，不是图片再读触发取图的那条页面里声明的图标。
//! 页面的请求不借它的登录态（不带 Cookie），也不走广告过滤——取图标是壳自己的事

use crate::gfx::{self, Image};
use crate::shell::{self, with_shell};
use crate::window;
use lite_core::icons::{declared_icon_hrefs, icon_url, site_key, IconStore, MAX_PNG_BYTES};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 图标统一转存成这个边长的位图：16 逻辑像素的图标在 200% 缩放下正好 32px
const CANVAS_PX: u32 = 32;
/// 同时取图的站点数
const MAX_SITE_FETCHES: usize = 4;
/// 页面声明的图标最多试前几个
const MAX_DECLARED_TRIES: usize = 3;
/// 内存里最多记多少个站点（磁盘上的上限见 `lite_core::icons::MAX_ICONS`）
const MAX_MEMORY_SITES: usize = 2000;
/// 取图标用的用户代理：像个浏览器就行，有的 CDN 拦不认识的客户端
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 X1Browser/0.1";

/// 只返回 URL 字符串，不把图片二进制拖进脚本结果里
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
pub struct Icon {
    image: Rc<Image>,
    png: Vec<u8>,
}

impl Icon {
    pub fn image(&self) -> &Image {
        &self.image
    }

    /// 落盘用的 PNG（32×32）
    pub fn png(&self) -> &[u8] {
        &self.png
    }

    fn from_png(png: Vec<u8>) -> Option<Icon> {
        Some(Icon { image: Rc::new(Image::from_png(&png)?), png })
    }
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
    /// 当前 Loading 任务的代次；Ready / Failed 没有可继续处理的站点任务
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
    /// 只有仍是这个代次的 Loading 任务才能改变站点状态
    task_generation: u64,
    /// 请求启动时的隐私代次；清理前的晚到结果不能重进内存缓存或落盘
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
    /// 清空历史 / 关闭历史记录时递增；请求只认启动时的代次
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
pub fn reset(tab: &Rc<shell::Tab>, page_url: &str) {
    tab.favicon_generation.set(tab.favicon_generation.get().wrapping_add(1));
    *tab.favicon.borrow_mut() = None;
    tab.favicon_url.borrow_mut().clear();
    tab.favicon_loading.set(false);
    // 首次导航提交也要能预填：这里同步完成一次读库，之后仍只使用内存缓存。
    ensure_loaded();
    let Some(site) = site_key(page_url) else {
        return;
    };
    let icon = SITES.with_borrow(|sites| sites.get(&site).and_then(|site| site.icon.clone()));
    if let Some(icon) = icon {
        *tab.favicon.borrow_mut() = Some(icon);
    }
}

/// 页面加载完：读页面声明的图标地址，取一张给这个标签。
/// 声明的取不到再试站点根目录的 /favicon.ico；都没有就保持没有图标
pub fn load(tab: &Rc<shell::Tab>, wv: &crate::webview::WebView) {
    if tab.favicon_loading.replace(true) {
        return;
    }
    let generation = tab.favicon_generation.get();
    let privacy_generation = current_privacy_generation();
    let tab_id = tab.id;
    let page_url = wv.source();
    let fallback = fallback_url(&page_url);
    let site = site_key(&page_url);
    let started = wv.eval_script(ICON_SCRIPT, move |json| {
        if !is_current(tab_id, generation) {
            return;
        }
        let declared = unquote(&json);
        let declared = declared.trim();
        let declared = if is_http_url(declared) { Some(declared.to_string()) } else { None };
        let (url, fallback) = match declared {
            Some(url) => {
                let next_fallback = fallback.filter(|fallback| *fallback != url);
                (url, next_fallback)
            }
            None => match fallback {
                Some(url) => (url, None),
                None => {
                    finish(tab_id, generation);
                    return;
                }
            },
        };
        download(Target::Tab { tab_id, generation, privacy_generation, fallback, site }, url);
    });
    // 页面引擎已经不可用：不留「正在取」的状态
    if !started {
        finish(tab_id, generation);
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
            Target::Tab { tab_id, generation, privacy_generation, fallback, site } => handle_tab(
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
        let Some(tab) = sh.tab_by_id(tab_id) else {
            return;
        };
        if tab.favicon_generation.get() != generation {
            return;
        }
        if let Some(icon) = icon {
            let icon = Rc::new(icon);
            *tab.favicon.borrow_mut() = Some(icon.clone());
            *tab.favicon_url.borrow_mut() = url.clone();
            tab.favicon_loading.set(false);
            // 标签栏要重画；站点记录变没变（同一站点的另一个标签）不影响这一次
            changed = true;
            if privacy_generation == current_privacy_generation() {
                if let Some(site) = &site {
                    let remembered = remember_icon(site, &icon);
                    persist_icon(sh, site, &icon, remembered);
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
            Target::Tab { tab_id, generation, privacy_generation, fallback: None, site },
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
    SITES.with_borrow(|sites| {
        sites
            .get(site)
            .is_some_and(|current| current.state == SiteState::Loading && current.task_generation == task_generation)
    })
}

fn finish_site(site: &str, task_generation: u64, icon: Option<Rc<Icon>>) -> bool {
    let Some(icon) = icon else {
        let changed = SITES.with_borrow(|sites| {
            sites.get(site).is_some_and(|old| old.state != SiteState::Failed || old.icon.is_some())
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
    let changed = SITES.with_borrow(|sites| {
        sites.get(site).map_or(true, |old| {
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
fn persist_icon(sh: &shell::Shell, site: &str, icon: &Icon, changed: bool) {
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
    let evicted = ORDER.with_borrow_mut(|order| touch_order(order, &site, MAX_MEMORY_SITES));
    SITES.with_borrow_mut(|sites| {
        if let Some(oldest) = evicted {
            sites.remove(&oldest);
        }
        sites.insert(site, state);
    });
}

/// 第一次用到时读库。之后不再读盘。
fn ensure_loaded() {
    if STORE.with_borrow(|slot| slot.is_some()) {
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
            for stored in store.load_all().into_iter().rev() {
                if let Some(icon) = Icon::from_png(stored.png) {
                    remember(stored.site, Site { state: SiteState::Ready, icon: Some(Rc::new(icon)), task_generation: 0 });
                }
            }
        }
        *slot = Some(opened);
    });
}

fn with_store(f: impl FnOnce(&IconStore)) {
    STORE.with_borrow(|slot| {
        if let Some(Ok(store)) = slot.as_ref() {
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
    QUEUE.with_borrow_mut(|queue| {
        queue.push_back(Job {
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
        if IN_FLIGHT.with(Cell::get) >= MAX_SITE_FETCHES {
            return;
        }
        let Some(job) = QUEUE.with_borrow_mut(|queue| queue.pop_front()) else {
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
pub fn site_icon(page_url: &str) -> Option<Rc<Icon>> {
    let site = site_key(page_url)?;
    ensure_loaded();
    let (known, seen) = SITES.with_borrow(|sites| {
        sites
            .get(&site)
            .map(|site| (site.icon.clone(), true))
            .unwrap_or((None, false))
    });
    match known {
        Some(icon) => Some(icon),
        // 正在取，或者本次会话已经失败过：不再排队
        None if seen => None,
        None => {
            enqueue(site, page_url.to_string());
            None
        }
    }
}

/// 清空历史 / 关闭历史记录后调用：磁盘与内存里只留下 `keep` 认可的站点。
pub fn retain_sites(keep: impl Fn(&str) -> bool) {
    // 先切代次，再清理：已经进入结果队列的旧请求也不能把记录写回来。
    bump_privacy_generation();
    ensure_loaded();
    SITES.with_borrow_mut(|sites| {
        // 被保留站点的 Ready 图标不动；Loading 没有可用图标，取消旧任务，
        // 下次绘制会按新隐私代次重新排队，不会永远卡在 Loading。
        sites.retain(|site, state| state.state != SiteState::Loading && keep(site));
        ORDER.with_borrow_mut(|order| order.retain(|site| sites.contains_key(site)));
    });
    with_store(|store| {
        if let Err(e) = store.try_retain(|site| keep(site)) {
            eprintln!("网站图标隐私清理失败：{e}");
        }
    });
    notify_sites_changed();
}

fn notify_sites_changed() {
    // 历史和收藏面板开在浮层上：整块重画
    crate::overlay::invalidate();
    // 离屏预览没有窗口
    if !window::window().is_invalid() {
        window::chrome_changed();
    }
}

// ============ 下载与解码 ============

fn download(target: Target, url: String) {
    if !is_http_url(&url) {
        deliver(Outcome { target, url, bytes: None });
        return;
    }
    let offline = OFFLINE.with_borrow(|slot| slot.as_ref().map(Rc::clone));
    if let Some(handler) = offline {
        let bytes = handler(&url);
        deliver(Outcome { target, url, bytes });
        return;
    }
    // 不带 Cookie、不走广告过滤：取图标是壳自己的事，不借页面的登录态
    std::thread::spawn(move || {
        let bytes = crate::http::get(&url, USER_AGENT, REQUEST_TIMEOUT, MAX_ICON_BYTES)
            .ok()
            .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_ICON_BYTES);
        deliver(Outcome { target, url, bytes });
    });
}

/// 后台线程只做这一件事：把结果放进队列，等主线程轮询取走
fn deliver(outcome: Outcome) {
    if let Ok(mut outcomes) = outcomes().lock() {
        outcomes.push(outcome);
    }
}

/// 下载到的图片统一成 32×32 的 PNG（等比缩放、居中；多帧的取最合适的一帧）。
/// 这样落盘的每条都很小，界面拿到的也都是 16 逻辑像素的图片。
fn normalize(bytes: &[u8]) -> Option<Icon> {
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    let png = gfx::normalize_png(bytes, CANVAS_PX)?;
    if png.len() > MAX_PNG_BYTES {
        return None;
    }
    Icon::from_png(png)
}

/// 响应体像不像网页（声明图标只可能在网页里）
fn looks_like_html(body: &[u8]) -> bool {
    let head = &body[..body.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    text.starts_with('<')
}

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_current(tab_id: u64, generation: u64) -> bool {
    with_shell(|sh| sh.tab_by_id(tab_id).is_some_and(|tab| tab.favicon_generation.get() == generation))
        .unwrap_or(false)
}

fn finish(tab_id: u64, generation: u64) {
    with_shell(|sh| {
        if let Some(tab) = sh.tab_by_id(tab_id) {
            if tab.favicon_generation.get() == generation {
                tab.favicon_loading.set(false);
            }
        }
    });
}

// ============ 地址 ============

/// "http://host[:port]/path?query#frag" 的三段：协议、主机段（含端口）、余下的部分
struct Parts {
    scheme: String,
    authority: String,
    rest: String,
}

fn split_http(url: &str) -> Option<Parts> {
    let (scheme, after) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = &after[..end];
    if host_of(authority).is_empty() {
        return None;
    }
    Some(Parts {
        scheme: scheme.to_ascii_lowercase(),
        authority: authority.to_string(),
        rest: after[end..].to_string(),
    })
}

/// 主机段里的主机名：去掉帐号信息和端口（IPv6 地址用方括号包着，里面的冒号不算端口）
fn host_of(authority: &str) -> &str {
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.starts_with('[') {
        host.split_once(']').map(|(host, _)| host).unwrap_or(host)
    } else {
        host.rsplit_once(':').map(|(host, _)| host).unwrap_or(host)
    }
}

fn is_http_url(url: &str) -> bool {
    split_http(url).is_some()
}

/// 站点根目录的 /favicon.ico；不是 http / https 的地址没有
fn fallback_url(page_url: &str) -> Option<String> {
    let page = split_http(page_url)?;
    let url = format!("{}://{}/favicon.ico", page.scheme, page.authority);
    is_http_url(&url).then_some(url)
}

/// 相对地址按页面地址解析成绝对地址；只认 http/https
fn resolve_url(href: &str, page_url: &str) -> Option<String> {
    let page = split_http(page_url)?;
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let path = page.rest.split(['?', '#']).next().unwrap_or("").to_string();
    let absolute = if let Some((scheme, _)) = href.split_once(':').filter(|(scheme, _)| is_scheme(scheme)) {
        // 带协议的只能是 http / https（data: 的图标之类不取）
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        href.to_string()
    } else if href.starts_with("//") {
        format!("{}:{}", page.scheme, href)
    } else if href.starts_with('/') {
        format!("{}://{}{}", page.scheme, page.authority, href)
    } else if href.starts_with('?') {
        // 只换查询串，路径不变
        format!("{}://{}{}", page.scheme, page.authority, path + href)
    } else if href.starts_with('#') {
        // 纯片段：不是一张图
        return None;
    } else {
        // 相对当前目录：路径最后一段换成它
        let dir = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
        format!("{}://{}{}/{}", page.scheme, page.authority, dir, href)
    };
    is_http_url(&absolute).then_some(absolute)
}

fn is_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

// ============ 脚本结果 ============

/// 页面脚本的结果是 JSON 文本：一个字符串就是带引号、带转义的那一段。不是字符串返回空
fn unquote(json: &str) -> String {
    let Some(body) = json.trim().strip_prefix('"').and_then(|body| body.strip_suffix('"')) else {
        return String::new();
    };
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('u') => out.push(unicode_escape(&mut chars)),
            Some(escaped) => out.push(escaped),
            None => out.push('\\'),
        }
    }
    out
}

/// `\uXXXX` 的四个十六进制位；后面还跟着低代理（另一个 `\uXXXX`）时并成一个字符。
/// 写坏了（位数不够、不是十六进制）当替换字符
fn unicode_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> char {
    fn hex4(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<u32> {
        let digits: String = chars.take(4).collect();
        u32::from_str_radix(&digits, 16).ok()
    }
    let bad = '\u{FFFD}';
    let Some(high) = hex4(chars) else {
        return bad;
    };
    if (0xD800..0xDC00).contains(&high) {
        let mut lookahead = chars.clone();
        if lookahead.next() == Some('\\') && lookahead.next() == Some('u') {
            if let Some(low) = hex4(&mut lookahead).filter(|low| (0xDC00..0xE000).contains(low)) {
                *chars = lookahead;
                let pair = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
                return char::from_u32(pair).unwrap_or(bad);
            }
        }
    }
    char::from_u32(high).unwrap_or(bad)
}

// ============ 自检接口（examples 用） ============

pub mod testing {
    use super::*;

    /// 不联网：下载改由这个函数应答；返回 None 表示请求失败
    pub fn set_offline_fetch(handler: Option<Rc<dyn Fn(&str) -> Option<Vec<u8>>>>) {
        OFFLINE.with_borrow_mut(|slot| *slot = handler);
    }

    /// 让当前标签经正式下载通道取一张图标，不经过网络或 WebView 脚本
    pub fn begin_tab_fetch(page_url: &str, icon_url: &str) -> bool {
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

    /// 删掉磁盘上的图标库并清空内存（每个场景从零开始）
    pub fn reset() -> Result<(), String> {
        bump_privacy_generation();
        forget();
        for name in ["icons.db", "icons.db-wal", "icons.db-shm"] {
            let path = lite_core::paths::config_dir().join(name);
            if path.exists() {
                std::fs::remove_file(&path).map_err(|e| format!("删除 {} 失败：{e}", path.display()))?;
            }
        }
        Ok(())
    }

    /// 清掉内存里的站点与库句柄（磁盘不动），相当于重新启动后的第一次读取
    pub fn forget_memory() {
        bump_privacy_generation();
        forget();
    }

    /// 离屏预览用：不建也不读真实的图标库（内存里有什么就用什么）
    pub fn no_disk() {
        bump_privacy_generation();
        forget();
        STORE.with_borrow_mut(|slot| *slot = Some(Err("预览：不读磁盘".to_string())));
    }

    fn forget() {
        // 先放掉库句柄（文件不再被占着），再删文件
        STORE.with_borrow_mut(|slot| *slot = None);
        SITES.with_borrow_mut(|sites| sites.clear());
        ORDER.with_borrow_mut(|order| order.clear());
        QUEUE.with_borrow_mut(|queue| queue.clear());
        IN_FLIGHT.with(|n| n.set(0));
    }

    /// 某条网址所在站点的状态（loading / failed / ready）；没听说过是 None。不会触发取图
    pub fn site_state(page_url: &str) -> Option<&'static str> {
        let site = site_key(page_url)?;
        ensure_loaded();
        SITES.with_borrow(|sites| {
            sites.get(&site).map(|site| match site.state {
                SiteState::Loading => "loading",
                SiteState::Failed => "failed",
                SiteState::Ready => "ready",
            })
        })
    }

    /// 磁盘图标库里现有的站点，最近写入的在前
    pub fn stored_sites() -> Vec<String> {
        ensure_loaded();
        let mut out = Vec::new();
        with_store(|store| out = store.load_all().into_iter().map(|icon| icon.site).collect());
        out
    }

    /// 图标库文件的位置（自检与排错用）；库打不开是 None
    pub fn store_path() -> Option<std::path::PathBuf> {
        ensure_loaded();
        STORE.with_borrow(|slot| {
            slot.as_ref().and_then(|opened| opened.as_ref().ok()).map(|store| store.path().to_path_buf())
        })
    }

    /// 离屏预览图（`--ignored` 测试）用：不联网、不碰真实的数据目录，
    /// 给几个站点配上纯色图标并取进内存；其它站点取不到（界面画地球）。
    /// 返回这些站点的图标，顺序同参数
    pub fn preview_icons(icons: &[(&str, [u8; 3])]) -> Vec<Option<Rc<Icon>>> {
        no_disk();
        let sites: Vec<String> = icons.iter().map(|(site, _)| site.to_string()).collect();
        let icons: Vec<(String, Vec<u8>)> =
            icons.iter().map(|(site, rgb)| (site.to_string(), solid_png(*rgb))).collect();
        set_offline_fetch(Some(Rc::new(move |url| {
            icons
                .iter()
                .find(|(site, _)| url == &format!("{site}/favicon.ico"))
                .map(|(_, png)| png.clone())
        })));
        for site in &sites {
            site_icon(&format!("{site}/favicon.ico"));
        }
        poll();
        sites.iter().map(|site| site_icon(&format!("{site}/favicon.ico"))).collect()
    }

    /// 纯色 16×16 RGBA PNG，当「网站图标」用（离屏预览里看得见；透明的测试图会让人误以为没画）。
    /// 取回的图标会放大成 32×32，所以看得出到底有没有画上
    pub fn solid_png(rgb: [u8; 3]) -> Vec<u8> {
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
    pub(crate) fn zlib_stored(data: &[u8]) -> Vec<u8> {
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

    pub(crate) fn crc32(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for &byte in bytes {
            c ^= byte as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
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

    #[test]
    fn relative_icon_addresses_resolve_against_the_page() {
        let page = "https://example.com/a/b.html?x=1#top";
        assert_eq!(resolve_url("/i.png", page).as_deref(), Some("https://example.com/i.png"));
        assert_eq!(resolve_url("i.png", page).as_deref(), Some("https://example.com/a/i.png"));
        assert_eq!(resolve_url("../i.png", page).as_deref(), Some("https://example.com/a/../i.png"));
        assert_eq!(resolve_url("//cdn.example.com/i.png", page).as_deref(), Some("https://cdn.example.com/i.png"));
        assert_eq!(resolve_url("http://other.example/i.png", page).as_deref(), Some("http://other.example/i.png"));
        assert_eq!(resolve_url("?i.png", page).as_deref(), Some("https://example.com/a/b.html?i.png"));
        assert_eq!(resolve_url("/i.png", "http://127.0.0.1:8080").as_deref(), Some("http://127.0.0.1:8080/i.png"));
        assert_eq!(resolve_url("/i.png", "http://[::1]:9/p").as_deref(), Some("http://[::1]:9/i.png"));
    }

    #[test]
    fn non_web_addresses_are_not_icons() {
        for href in ["", "  ", "data:image/png;base64,AAAA", "javascript:void(0)", "#icon", "ftp://x/i.png", "a:b"] {
            assert_eq!(resolve_url(href, "https://example.com/"), None, "{href}");
        }
        assert_eq!(resolve_url("/i.png", "about:blank"), None);
        assert_eq!(resolve_url("/i.png", "file:///C:/x.html"), None);
        assert_eq!(resolve_url("/i.png", "http:///no-host"), None);
    }

    #[test]
    fn root_icon_keeps_port_and_drops_the_rest() {
        assert_eq!(fallback_url("https://example.com/a/b?x#y").as_deref(), Some("https://example.com/favicon.ico"));
        assert_eq!(fallback_url("http://localhost:8080/").as_deref(), Some("http://localhost:8080/favicon.ico"));
        assert_eq!(fallback_url("about:start"), None);
        assert_eq!(fallback_url(""), None);
    }

    #[test]
    fn script_results_lose_the_json_quotes() {
        assert_eq!(unquote(r#""https://example.com/i.png""#), "https://example.com/i.png");
        assert_eq!(unquote("\"\""), "");
        assert_eq!(unquote("null"), "");
        assert_eq!(unquote(r#""a\"b\\c\/d\n\t""#), "a\"b\\c/d\n\t");
        assert_eq!(unquote(r#""\u0041\u00e9\ud83d\ude00""#), "Aé😀");
        // 写坏的转义当替换字符，后面的字符照常
        assert_eq!(unquote(r#""\u12x4!""#), "\u{FFFD}!");
        assert_eq!(unquote(r#""\ud83d""#), "\u{FFFD}");
        assert_eq!(unquote(r#""\u""#), "\u{FFFD}");
    }

    #[test]
    fn checksums_match_reference_vectors() {
        assert_eq!(testing::crc32(b"123456789"), 0xCBF4_3926);
        let wiki = testing::zlib_stored(b"Wikipedia");
        assert_eq!(&wiki[wiki.len() - 4..], &0x11E6_0398u32.to_be_bytes());
    }

    #[test]
    fn solid_png_has_the_png_signature_and_size() {
        let png = testing::solid_png([0x1A, 0x73, 0xE8]);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&png[16..24], &[0, 0, 0, 16, 0, 0, 0, 16]);
        assert!(png.len() < MAX_PNG_BYTES);
    }
}
