//! 网站图标的内存缓存与取图（各平台共用这一份）：磁盘上是 [`IconStore`]，这里决定什么时候取、取哪张、
//! 取到了记给谁、什么时候落盘。
//!
//! 站点图标按站点（scheme://host[:port]）缓存：内存里一份，磁盘上一份。同一站点本次会话只取一次。
//! 两条通道往里送图：
//! - 标签页那条：DOM 就绪、页面加载完各一次（[`IconCache::tab_dom_ready`] / [`IconCache::tab_loaded`]），
//!   壳在页面里跑 [`super::ICON_SCRIPT`] 读出声明的图标地址交给 [`IconCache::tab_declared`]；
//!   声明的那张取不到再试站点根目录的 /favicon.ico
//! - 站点那条：界面要某个站点的图标而内存里没有（[`IconCache::site_icon`]）时排队去取——
//!   先 /favicon.ico，不是图片再读触发取图的那条页面，按页面声明的挨个试
//!
//! 下载由壳异步进行（[`Platform::download`]），完成了把字节交回 [`deliver`]，主线程轮询
//! [`IconCache::poll`] 时处理。标签页的每个请求带稳定标签编号 + 导航代次，旧导航的晚到结果直接丢弃。
//!
//! 落盘规则：图标和原来的不一样才写；「记录历史」开着就写，关着只给收藏夹里的站点写
//! （图标库本身能看出去过哪些站）。清空历史、关掉历史记录之后，内存和磁盘上都只留着要保留的站点。

use super::{
    declared_icon_hrefs, fallback_url, icon_url, is_http_url, looks_like_html, now_ts, resolve_url, site_key,
    IconStore,
};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// 下载到的图标最大多少字节
pub const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;
/// 取一个地址最多等多久
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 图标统一转存成这个边长的位图：16pt / 16 逻辑像素的图标在 200% 缩放下正好 32px
pub const CANVAS_PX: u32 = 32;
/// 同时取图的站点数
pub const MAX_SITE_FETCHES: usize = 4;
/// 页面声明的图标最多试前几个
pub const MAX_DECLARED_TRIES: usize = 3;
/// 内存里最多记多少个站点（磁盘上的上限见 [`super::MAX_ICONS`]）
pub const MAX_MEMORY_SITES: usize = 2000;

/// 各壳提供给图标引擎的几样平台自己才做得了的事
pub trait Platform {
    /// 界面直接用的图片（16pt / 16 逻辑像素）
    type Image;

    /// 下载到的图片统一成 [`CANVAS_PX`] 见方的 PNG（等比缩放、居中）。解不开、太大都返回 None
    fn normalize(bytes: &[u8]) -> Option<Vec<u8>>;

    /// PNG 字节 → 界面用的图片
    fn image(png: &[u8]) -> Option<Self::Image>;

    /// 开始下载一个地址，不等它完成：完成了（哪个线程都行）把结果交给 [`deliver`]。
    /// 地址已经是 http / https；不带 Cookie——取图标是壳自己的事，不借页面的登录态。
    /// 状态码不是 2xx、响应体是空的或者超过 [`MAX_ICON_BYTES`]，都按没取到交回 None
    fn download(ticket: Ticket, url: String);

    /// 此刻「记录历史」开着没有
    fn history_enabled() -> bool;

    /// 这个站点在收藏夹里没有
    fn is_bookmarked(site: &str) -> bool;
}

/// 一个站点取到的图标：PNG 是落盘用的那一份（32×32，也用来比较换了没有）；
/// 图片是同一个 PNG 解出来的，给界面直接用
pub struct Icon<T> {
    png: Vec<u8>,
    image: T,
}

impl<T> Icon<T> {
    /// 落盘用的 PNG（32×32）
    pub fn png(&self) -> &[u8] {
        &self.png
    }

    /// 界面用的图片（16pt / 16 逻辑像素）
    pub fn image(&self) -> &T {
        &self.image
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SiteState {
    Loading,
    Failed,
    Ready,
}

struct Site<T> {
    state: SiteState,
    icon: Option<Rc<Icon<T>>>,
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
    /// 请求启动时的隐私代次；清理之前的晚到结果不能重进内存缓存或落盘
    privacy_generation: u64,
    /// 页面声明的图标地址（已解析成绝对地址），`Declared` 步骤逐个试
    candidates: Vec<String>,
}

/// 哪个标签的哪一次导航。导航代次见 [`IconCache::tab_reset`]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TabRef {
    pub id: u64,
    pub generation: u64,
}

#[derive(Clone)]
enum Target {
    Tab {
        tab: TabRef,
        /// 声明的那张取不到时再试的地址（站点根目录的 /favicon.ico）
        fallback: Option<String>,
        /// 页面所在的站点：取到图标后记进站点图标库
        site: Option<String>,
        /// 请求启动时的隐私代次
        privacy_generation: u64,
    },
    Site(Job),
}

/// 一次下载的回执：交给 [`Platform::download`]，下载完了原样交回 [`deliver`]，引擎靠它认这是哪一步
#[derive(Clone)]
pub struct Ticket(Target);

struct Outcome {
    target: Target,
    url: String,
    bytes: Option<Vec<u8>>,
}

fn outcomes() -> &'static Mutex<Vec<Outcome>> {
    static OUTCOMES: OnceLock<Mutex<Vec<Outcome>>> = OnceLock::new();
    OUTCOMES.get_or_init(|| Mutex::new(Vec::new()))
}

/// 下载有了结果就调这个（哪个线程都行）：`bytes` 是响应体；没取到给 None。
/// 结果排着队，等主线程轮询（[`IconCache::poll`]）时处理
pub fn deliver(ticket: Ticket, url: String, bytes: Option<Vec<u8>>) {
    if let Ok(mut outcomes) = outcomes().lock() {
        outcomes.push(Outcome { target: ticket.0, url, bytes });
    }
}

/// 轮询一圈下来要界面跟进的事
pub struct Events<T> {
    /// 有站点的图标变了（有了、换了、没了）：历史、收藏、收藏栏要重画
    pub sites_changed: bool,
    /// 哪些标签取到了图标、哪些这次没取到
    pub tabs: Vec<TabEvent<T>>,
}

pub enum TabEvent<T> {
    /// 标签取到了图标，来源是 `url`
    Icon {
        tab: TabRef,
        icon: Rc<Icon<T>>,
        url: String,
    },
    /// 标签这次没取到图标（声明的和根目录的都试过了）
    Finished {
        tab: TabRef,
    },
}

/// 标签那条通道里正在取图的一次导航
struct Loading {
    generation: u64,
    fallback: Option<String>,
    site: Option<String>,
    privacy_generation: u64,
    /// 「加载完」那一次也来过了：页面没声明图标就去试站点根目录的。
    /// 只来过「DOM 就绪」那一次的不试——留给加载完那一次，页面没图标的站不多下载一遍
    full: bool,
}

/// 站点图标的内存缓存 + 取图状态机。每个壳的主线程上一份
pub struct IconCache<P: Platform> {
    /// 每个站点的图标状态
    sites: HashMap<String, Site<P::Image>>,
    /// 最近使用顺序：队尾最近使用，超过上限时从队头淘汰
    order: VecDeque<String>,
    /// 磁盘图标库；None = 还没读（第一次用到时打开，之后不再读盘）
    store: Option<Result<IconStore, String>>,
    /// 等着取图的站点
    queue: VecDeque<Job>,
    in_flight: usize,
    next_generation: u64,
    /// 清空历史 / 关闭历史记录时递增；请求只认启动时的代次
    privacy_generation: u64,
    /// 标签那条通道：正在取图标的标签（标签编号 → 这一次导航）
    tabs: HashMap<u64, Loading>,
    /// 每个标签最近一次取完图的是哪一次导航。同一次导航里后来的触发靠它知道不用再来
    finished: HashMap<u64, u64>,
}

impl<P: Platform> Default for IconCache<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Platform> IconCache<P> {
    pub fn new() -> Self {
        IconCache {
            sites: HashMap::new(),
            order: Default::default(),
            store: None,
            queue: Default::default(),
            in_flight: 0,
            next_generation: 0,
            privacy_generation: 0,
            tabs: HashMap::new(),
            finished: HashMap::new(),
        }
    }

    // ============ 标签页 ============
    //
    // 一个标签的一次导航最多取两回：
    // - DOM 就绪（[`Self::tab_dom_ready`]）：页面头部的 <link rel=icon> 已经在了，声明了就现在取——
    //   图多、脚本重的站 load 事件来得晚，等它图标要晚好几秒；
    // - 加载完（[`Self::tab_loaded`]）：第一回没取到（页面当时还没声明，或者声明的那张坏了）再来一遍，
    //   这次没声明的也去试站点根目录的。
    // 壳在页面里跑 ICON_SCRIPT，把读到的地址交给 [`Self::tab_declared`]。

    /// 导航提交：这个标签上一次的取图作废（代次换了）。这个站点以前取到过图标的话返回它，
    /// 页面加载完之前先用着
    pub fn tab_reset(&mut self, tab: TabRef, page_url: &str) -> Option<Rc<Icon<P::Image>>> {
        self.tabs.remove(&tab.id);
        self.ensure_loaded();
        let site = site_key(page_url)?;
        self.sites.get(&site).and_then(|site| site.icon.clone())
    }

    /// 页面的 DOM 就绪，要给这个标签取一张图标。返回 true = 请壳在页面里跑 [`super::ICON_SCRIPT`]，
    /// 把读到的地址交给 [`Self::tab_declared`]（这回只认页面声明的）；false = 已经在取了、这次导航
    /// 已经取过了，或者不是网页、没什么可取
    pub fn tab_dom_ready(&mut self, tab: TabRef, page_url: &str) -> bool {
        let Some(fallback) = fallback_url(page_url) else {
            return false;
        };
        self.ensure_loaded();
        if self.already_finished(tab) || self.loading(tab).is_some() {
            return false;
        }
        self.tabs.insert(
            tab.id,
            Loading {
                generation: tab.generation,
                fallback: Some(fallback),
                site: site_key(page_url),
                privacy_generation: self.privacy_generation,
                full: false,
            },
        );
        true
    }

    /// 页面加载完，要给这个标签取一张图标。返回 true = 请壳在页面里跑 [`super::ICON_SCRIPT`]，
    /// 把读到的地址交给 [`Self::tab_declared`]（这回没声明的去试站点根目录的）；
    /// false = 这次导航已经取到、或者已经试过两回了，或者不是网页、没什么可取。
    /// DOM 就绪那回还在取的：让它这一回也认根目录的图标，不另外跑脚本
    pub fn tab_loaded(&mut self, tab: TabRef, page_url: &str) -> bool {
        let Some(fallback) = fallback_url(page_url) else {
            return false;
        };
        self.ensure_loaded();
        if self.already_finished(tab) {
            return false;
        }
        if let Some(loading) = self.tabs.get_mut(&tab.id).filter(|loading| loading.generation == tab.generation) {
            loading.full = true;
            return false;
        }
        self.tabs.insert(
            tab.id,
            Loading {
                generation: tab.generation,
                fallback: Some(fallback),
                site: site_key(page_url),
                privacy_generation: self.privacy_generation,
                full: true,
            },
        );
        true
    }

    /// 页面声明的图标地址（[`super::ICON_SCRIPT`] 的结果；空串 = 没声明）：先取它，取不到再试
    /// 站点根目录的 /favicon.ico。返回 true = 取图正在进行，等 [`TabEvent`]；false = 这个标签这回
    /// 不取了（换过导航，或者只是 DOM 就绪那回、页面又还没声明图标），壳可以把「正在取」去掉
    pub fn tab_declared(&mut self, tab: TabRef, declared: &str) -> bool {
        let Some(loading) = self.loading(tab) else { return false };
        let declared = declared.trim();
        let declared = is_http_url(declared).then(|| declared.to_string());
        let fallback = loading.fallback.clone();
        let site = loading.site.clone();
        let privacy_generation = loading.privacy_generation;
        let (url, fallback) = match declared {
            Some(url) => {
                let fallback = fallback.filter(|fallback| *fallback != url);
                (url, fallback)
            }
            None => match fallback {
                Some(url) if loading.full => (url, None),
                _ => {
                    self.tabs.remove(&tab.id);
                    return false;
                }
            },
        };
        self.start(Target::Tab { tab, fallback, site, privacy_generation }, url);
        true
    }

    /// 这次取图不进行了（页面脚本跑不起来之类）：按没取到收尾。返回这个标签之前是不是正在取
    pub fn tab_cancel(&mut self, tab: TabRef) -> bool {
        if self.loading(tab).is_none() {
            return false;
        }
        self.tabs.remove(&tab.id);
        true
    }

    /// 这个标签这一次导航的取图上下文；换了导航（代次对不上）就没有
    fn loading(&self, tab: TabRef) -> Option<&Loading> {
        self.tabs.get(&tab.id).filter(|loading| loading.generation == tab.generation)
    }

    // ============ 主线程轮询 ============

    /// 主线程轮询：处理下载结果，给排队的站点发请求。返回要界面跟进的事
    pub fn poll(&mut self) -> Events<P::Image> {
        self.ensure_loaded();
        let pending = {
            let mut outcomes = outcomes().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *outcomes)
        };
        let mut events = Events { sites_changed: false, tabs: Vec::new() };
        for outcome in pending {
            events.sites_changed |= match outcome.target {
                Target::Tab { tab, fallback, site, privacy_generation } => {
                    self.handle_tab(tab, privacy_generation, fallback, site, outcome.url, outcome.bytes, &mut events)
                }
                Target::Site(job) => self.handle_site(job, outcome.bytes),
            };
        }
        self.start_queued();
        events
    }

    /// 标签那条通道的一次下载结果。返回有没有站点的图标变了
    fn handle_tab(
        &mut self,
        tab: TabRef,
        privacy_generation: u64,
        fallback: Option<String>,
        site: Option<String>,
        url: String,
        bytes: Option<Vec<u8>>,
        events: &mut Events<P::Image>,
    ) -> bool {
        // 换过页面（导航代次对不上）的标签：晚到的结果不认
        if self.loading(tab).is_none() {
            return false;
        }
        if let Some(icon) = self.decoded(bytes.as_deref()) {
            let icon = Rc::new(icon);
            self.note_finished(tab);
            events.tabs.push(TabEvent::Icon { tab, icon: icon.clone(), url });
            // 清空历史之后才回来的结果，不能再写回站点图标库
            if privacy_generation != self.privacy_generation {
                return false;
            }
            let Some(site) = site else { return false };
            let changed = self.remember_icon(&site, &icon);
            self.persist(&site, &icon, changed);
            return changed;
        }
        match fallback {
            // 声明的那张取不到：再试站点根目录的
            Some(fallback) => {
                self.start(Target::Tab { tab, fallback: None, site, privacy_generation }, fallback)
            }
            None => {
                self.note_finished(tab);
                events.tabs.push(TabEvent::Finished { tab });
            }
        }
        false
    }

    /// 这个标签这次导航已经取完了（取到了，或者两回都试过了）：不用再来
    fn already_finished(&self, tab: TabRef) -> bool {
        self.finished.get(&tab.id) == Some(&tab.generation)
    }

    fn note_finished(&mut self, tab: TabRef) {
        self.tabs.remove(&tab.id);
        // 标签编号只增不减：开过很多标签之后整个表已经没人用得上了
        if self.finished.len() >= 1024 {
            self.finished.clear();
        }
        self.finished.insert(tab.id, tab.generation);
    }

    /// 一个站点的一步取图结束：成功就记下，失败就试下一步，都不行本次会话放弃。
    /// 返回有没有站点的图标变了
    fn handle_site(&mut self, job: Job, bytes: Option<Vec<u8>>) -> bool {
        self.in_flight = self.in_flight.saturating_sub(1);
        let Job {
            site,
            page_url,
            step,
            task_generation,
            privacy_generation,
            candidates,
        } = job;
        if privacy_generation != self.privacy_generation {
            return false;
        }
        // 只看仍属于当前 Loading 任务的结果。标签页那条通道取到了会把站点置为 Ready，
        // 之后晚到的结果不能覆盖它。
        if !self.site_job_is_current(&site, task_generation) {
            return false;
        }
        // Page 这一步拿到的是页面本身，不是图标
        if step != SiteStep::Page {
            if let Some(icon) = self.decoded(bytes.as_deref()) {
                return self.finish_site(&site, task_generation, Some(Rc::new(icon)));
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
                self.in_flight += 1;
                self.start(Target::Site(job), url);
                false
            }
            None => self.finish_site(&site, task_generation, None),
        }
    }

    fn site_job_is_current(&self, site: &str, task_generation: u64) -> bool {
        self.sites.get(site).is_some_and(|current| {
            current.state == SiteState::Loading && current.task_generation == task_generation
        })
    }

    fn finish_site(&mut self, site: &str, task_generation: u64, icon: Option<Rc<Icon<P::Image>>>) -> bool {
        let Some(icon) = icon else {
            let changed = self.sites.get(site).is_some_and(|old| old.state != SiteState::Failed || old.icon.is_some());
            self.remember(
                site.to_string(),
                Site {
                    state: SiteState::Failed,
                    icon: None,
                    task_generation,
                },
            );
            return changed;
        };
        let changed = self.remember_icon(site, &icon);
        self.persist(site, &icon, changed);
        changed
    }

    /// 下载到的图片 → 落盘用的 PNG 和它的图片；解不开、太大都算没取到
    fn decoded(&self, bytes: Option<&[u8]>) -> Option<Icon<P::Image>> {
        let png = P::normalize(bytes?)?;
        Some(Icon { image: P::image(&png)?, png })
    }

    /// 把取到的图标记进内存。返回图片是否和原来不一样（界面要不要重绘、要不要落盘）
    fn remember_icon(&mut self, site: &str, icon: &Rc<Icon<P::Image>>) -> bool {
        let changed = self.sites.get(site).is_none_or(|old| {
            old.state != SiteState::Ready || old.icon.as_ref().is_none_or(|old| old.png != icon.png)
        });
        self.remember(
            site.to_string(),
            Site {
                state: SiteState::Ready,
                icon: Some(icon.clone()),
                task_generation: 0,
            },
        );
        changed
    }

    /// 落盘：图标和原来的不一样才写。「记录历史」关着时只给收藏的站点写——图标库本身能看出去过哪些站
    fn persist(&self, site: &str, icon: &Icon<P::Image>, changed: bool) {
        if !changed {
            return;
        }
        if P::history_enabled() || P::is_bookmarked(site) {
            self.with_store(|store| {
                if let Err(e) = store.try_put(site, icon.png(), now_ts()) {
                    eprintln!("网站图标落盘失败：{e}");
                }
            });
        }
    }

    fn remember(&mut self, site: String, state: Site<P::Image>) {
        let evicted = touch_order(&mut self.order, &site, MAX_MEMORY_SITES);
        if let Some(oldest) = evicted {
            self.sites.remove(&oldest);
        }
        self.sites.insert(site, state);
    }

    /// 第一次用到时读库。之后不再读盘。
    fn ensure_loaded(&mut self) {
        if self.store.is_some() {
            return;
        }
        let opened = IconStore::open().map_err(|e| {
            eprintln!("网站图标库打不开，本次会话只放内存：{e}");
            e
        });
        if let Ok(store) = &opened {
            if !P::history_enabled() {
                // 上次运行时历史是开着的：磁盘上可能还留着非收藏站点，按现在的规则清掉
                if let Err(e) = store.try_retain(|site| P::is_bookmarked(site)) {
                    eprintln!("启动时清理网站图标失败：{e}");
                }
            }
            // load_all 新的在前；按相反顺序插入，ORDER 队尾始终是最近使用的站点。
            for stored in store.load_all().into_iter().rev() {
                if let Some(icon) = self.decoded(Some(&stored.png)) {
                    self.remember(
                        stored.site,
                        Site {
                            state: SiteState::Ready,
                            icon: Some(Rc::new(icon)),
                            task_generation: 0,
                        },
                    );
                }
            }
        }
        self.store = Some(opened);
    }

    fn with_store(&self, f: impl FnOnce(&IconStore)) {
        if let Some(Ok(store)) = self.store.as_ref() {
            f(store);
        }
    }

    // ============ 站点取图队列 ============

    fn enqueue(&mut self, site: String, page_url: String) {
        self.next_generation = self.next_generation.wrapping_add(1);
        let task_generation = self.next_generation;
        self.remember(
            site.clone(),
            Site {
                state: SiteState::Loading,
                icon: None,
                task_generation,
            },
        );
        self.queue.push_back(Job {
            site,
            page_url,
            step: SiteStep::Root,
            task_generation,
            privacy_generation: self.privacy_generation,
            candidates: Vec::new(),
        });
        self.start_queued();
    }

    fn start_queued(&mut self) {
        while self.in_flight < MAX_SITE_FETCHES {
            let Some(job) = self.queue.pop_front() else { return };
            // 排队期间站点被清掉，或另一条通道已经完成：这个任务不再发请求。
            if job.privacy_generation != self.privacy_generation
                || !self.site_job_is_current(&job.site, job.task_generation)
            {
                continue;
            }
            let url = match job.step {
                SiteStep::Root => icon_url(&job.site),
                SiteStep::Page => job.page_url.clone(),
                SiteStep::Declared(i) => job.candidates.get(i).cloned().unwrap_or_default(),
            };
            self.in_flight += 1;
            self.start(Target::Site(job), url);
        }
    }

    /// 开始下载。地址不是 http / https 的不用问壳，直接算没取到
    fn start(&self, target: Target, url: String) {
        if is_http_url(&url) {
            P::download(Ticket(target), url);
        } else {
            deliver(Ticket(target), url, None);
        }
    }

    // ============ 给界面用的接口 ============

    /// 这条网址所在站点的图标。还没有就排队去取，本次返回 None（界面先画地球）。
    /// 正在取、或者本次会话已经失败过的站点不再排队
    pub fn site_icon(&mut self, page_url: &str) -> Option<Rc<Icon<P::Image>>> {
        let site = site_key(page_url)?;
        self.ensure_loaded();
        let (known, seen) = self
            .sites
            .get(&site)
            .map(|site| (site.icon.clone(), true))
            .unwrap_or((None, false));
        match known {
            Some(icon) => Some(icon),
            None if seen => None,
            None => {
                self.enqueue(site, page_url.to_string());
                None
            }
        }
    }

    /// 清空历史 / 关闭历史记录后调用：磁盘与内存里只留下 `keep` 认可的站点。
    /// 清理之前发出去的请求，晚到的结果不会再写回来
    pub fn retain_sites(&mut self, keep: impl Fn(&str) -> bool) {
        // 先切代次，再清理：已经进入结果队列的旧请求也不能把记录写回来。
        self.privacy_generation = self.privacy_generation.wrapping_add(1);
        self.ensure_loaded();
        // 被保留站点的 Ready 图标不动；Loading 没有可用图标，取消旧任务，
        // 下次界面来要会重新排队，不会永远卡在 Loading。
        self.sites.retain(|site, state| state.state != SiteState::Loading && keep(site));
        self.order.retain(|site| self.sites.contains_key(site));
        if let Some(Ok(store)) = self.store.as_ref() {
            if let Err(e) = store.try_retain(|site| keep(site)) {
                eprintln!("网站图标隐私清理失败：{e}");
            }
        }
    }

    // ============ 自检与离屏预览用的入口（examples 用）。正常运行的代码不碰这里 ============

    /// 让一个标签经正式下载通道取一张图标，不经过网络或页面脚本
    pub fn debug_begin_tab_fetch(&mut self, tab: TabRef, page_url: &str, icon_url: &str) -> bool {
        self.ensure_loaded();
        let site = site_key(page_url);
        self.tabs.insert(
            tab.id,
            Loading {
                generation: tab.generation,
                fallback: None,
                site: site.clone(),
                privacy_generation: self.privacy_generation,
                full: true,
            },
        );
        self.start(
            Target::Tab { tab, fallback: None, site, privacy_generation: self.privacy_generation },
            icon_url.to_string(),
        );
        true
    }

    /// 某条网址所在站点的状态；没听说过是 None。不会触发取图
    pub fn debug_site_state(&mut self, page_url: &str) -> Option<SiteState> {
        let site = site_key(page_url)?;
        self.ensure_loaded();
        self.sites.get(&site).map(|site| site.state)
    }

    /// 磁盘图标库里现有的站点，最近写入的在前
    pub fn debug_stored_sites(&mut self) -> Vec<String> {
        self.ensure_loaded();
        let mut out = Vec::new();
        self.with_store(|store| out = store.load_all().into_iter().map(|icon| icon.site).collect());
        out
    }

    /// 图标库文件的位置；库打不开是 None
    pub fn debug_store_path(&mut self) -> Option<PathBuf> {
        self.ensure_loaded();
        self.store.as_ref().and_then(|opened| opened.as_ref().ok()).map(|store| store.path().to_path_buf())
    }

    /// 清掉内存里的站点与库句柄（磁盘不动），相当于重新启动后的第一次读取
    pub fn forget_memory(&mut self) {
        self.privacy_generation = self.privacy_generation.wrapping_add(1);
        self.forget();
    }

    /// 离屏预览用：不建也不读真实的图标库（内存里有什么就用什么）
    pub fn no_disk(&mut self) {
        self.privacy_generation = self.privacy_generation.wrapping_add(1);
        self.forget();
        self.store = Some(Err("预览：不读磁盘".to_string()));
    }

    /// 删掉磁盘上的图标库并清空内存（每个场景从零开始）。
    /// 磁盘上的库文件要是被别的句柄占着会删不掉，那就只清了内存
    pub fn reset_store(&mut self) -> Result<(), String> {
        self.privacy_generation = self.privacy_generation.wrapping_add(1);
        self.forget();
        IconStore::remove_files()
    }

    fn forget(&mut self) {
        // 先放掉库句柄（文件不再被占着），调用方才好删文件
        self.store = None;
        self.sites.clear();
        self.order.clear();
        self.queue.clear();
        self.in_flight = 0;
    }
}

/// 把 `site` 挪到队尾（最近使用）；超过 `cap` 时挤出队头最久没用的那个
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::test_support::TempHome;
    use std::cell::{Cell, RefCell};

    /// 假的平台：下载只记下引擎要了什么地址，由测试决定怎么应答；字节就当 PNG，
    /// 以 `<` 开头的（HTML）当作解不开的图片
    struct Fake;

    thread_local! {
        static ASKED: RefCell<Vec<(Ticket, String)>> = RefCell::new(Vec::new());
        static HISTORY: Cell<bool> = const { Cell::new(true) };
        static BOOKMARKS: RefCell<Vec<&'static str>> = RefCell::new(Vec::new());
    }

    impl Platform for Fake {
        type Image = usize;

        fn normalize(bytes: &[u8]) -> Option<Vec<u8>> {
            (!bytes.starts_with(b"<")).then(|| bytes.to_vec())
        }

        fn image(png: &[u8]) -> Option<usize> {
            Some(png.len())
        }

        fn download(ticket: Ticket, url: String) {
            ASKED.with_borrow_mut(|asked| asked.push((ticket, url)));
        }

        fn history_enabled() -> bool {
            HISTORY.get()
        }

        fn is_bookmarked(site: &str) -> bool {
            BOOKMARKS.with_borrow(|bookmarks| bookmarks.iter().any(|marked| *marked == site))
        }
    }

    const RED: &[u8] = b"red icon png";
    const BLUE: &[u8] = b"blue icon png";
    const PAGE: &str = "https://example.com/a/page.html";

    fn cache() -> IconCache<Fake> {
        HISTORY.with(|on| on.set(true));
        BOOKMARKS.with_borrow_mut(|bookmarks| bookmarks.clear());
        ASKED.with_borrow_mut(|asked| asked.clear());
        IconCache::new()
    }

    /// 引擎排着队还没被应答的下载，先来后到
    fn asked() -> Vec<String> {
        ASKED.with_borrow(|asked| asked.iter().map(|(_, url)| url.clone()).collect())
    }

    fn next_asked() -> Option<(Ticket, String)> {
        ASKED.with_borrow_mut(|asked| if asked.is_empty() { None } else { Some(asked.remove(0)) })
    }

    /// 应答最早的那一个下载，再让引擎轮询一圈
    fn answer(cache: &mut IconCache<Fake>, bytes: Option<&[u8]>) -> Events<usize> {
        let (ticket, url) = next_asked().expect("引擎还没发起下载，没什么可应答的");
        deliver(ticket, url, bytes.map(|bytes| bytes.to_vec()));
        cache.poll()
    }

    #[test]
    fn site_channel_tries_root_then_the_page_then_declared_icons() {
        let _home = TempHome::new("icons-engine-site");
        let mut cache = cache();
        assert!(cache.site_icon(PAGE).is_none(), "第一次来要：先排队，本次没有");
        assert_eq!(asked(), ["https://example.com/favicon.ico"]);
        // 根目录的不是图片（比如回了一页 404 网页）：读触发取图的那条页面
        assert!(!answer(&mut cache, Some(b"<!doctype html><title>404</title>")).sites_changed);
        assert_eq!(asked(), [PAGE.to_string()]);
        // 页面声明了两张：分高的先试，相对地址按页面地址解析
        answer(
            &mut cache,
            Some(b"<head><link rel=\"icon\" href=\"/a/low.png\">\
                <link rel=\"icon\" sizes=\"32x32\" href=\"../hi.png\"></head>"),
        );
        assert_eq!(asked(), ["https://example.com/hi.png"]);
        // 第一张坏了：换下一张
        answer(&mut cache, None);
        assert_eq!(asked(), ["https://example.com/a/low.png"]);
        let events = answer(&mut cache, Some(RED));
        assert!(events.sites_changed && events.tabs.is_empty());
        let icon = cache.site_icon(PAGE).expect("取到了");
        assert_eq!(icon.png(), RED);
        assert_eq!(*icon.image(), RED.len());
        assert_eq!(cache.debug_site_state(PAGE), Some(SiteState::Ready));
        assert_eq!(cache.debug_stored_sites(), ["https://example.com"]);
        // 同一站点本次会话不再取
        assert!(asked().is_empty());
    }

    #[test]
    fn tab_channel_takes_the_declared_icon_and_falls_back_to_the_root_one() {
        let _home = TempHome::new("icons-engine-tab");
        let mut cache = cache();
        let tab = TabRef { id: 7, generation: 3 };
        assert!(cache.tab_loaded(tab, PAGE), "是网页：请壳去读页面声明的地址");
        assert!(!cache.tab_loaded(tab, PAGE), "已经在取了，不重复发起");
        assert!(!cache.tab_loaded(TabRef { id: 8, generation: 1 }, "about:start"), "不是网页：没什么可取");
        assert!(cache.tab_declared(tab, " https://cdn.example/i.png "), "取图进行中");
        assert_eq!(asked(), ["https://cdn.example/i.png"]);
        // 声明的取不到（404）：退到站点根目录；这时候标签和站点都还没定论
        let events = answer(&mut cache, None);
        assert!(events.tabs.is_empty() && !events.sites_changed);
        assert_eq!(asked(), ["https://example.com/favicon.ico"]);
        let events = answer(&mut cache, Some(BLUE));
        assert!(events.sites_changed);
        let [TabEvent::Icon { tab: got, icon, url }] = events.tabs.as_slice() else {
            panic!("应该只有「标签取到了图标」一件事");
        };
        assert_eq!(*got, tab);
        assert_eq!(icon.png(), BLUE);
        assert_eq!(url, "https://example.com/favicon.ico");
        assert_eq!(cache.debug_stored_sites(), ["https://example.com"]);
    }

    #[test]
    fn a_tab_that_gets_nothing_is_finished() {
        let _home = TempHome::new("icons-engine-none");
        let mut cache = cache();
        let tab = TabRef { id: 1, generation: 1 };
        assert!(cache.tab_loaded(tab, PAGE));
        cache.tab_declared(tab, "data:image/png;base64,AAAA");
        assert_eq!(asked(), ["https://example.com/favicon.ico"], "data: 的声明不算，直接试根目录");
        let events = answer(&mut cache, Some(b"<html>404</html>"));
        // 标签这条通道没取到不动站点记录：界面稍后来要这个站点的图标时，站点那条通道自己去试
        assert!(!events.sites_changed);
        let [TabEvent::Finished { tab: got }] = events.tabs.as_slice() else {
            panic!("应该只有「标签没取到」一件事");
        };
        assert_eq!(*got, tab);
        assert_eq!(cache.debug_site_state(PAGE), None);
    }

    #[test]
    fn dom_ready_fetches_only_what_the_page_declares() {
        let _home = TempHome::new("icons-engine-dom");
        let mut cache = cache();
        let tab = TabRef { id: 1, generation: 1 };
        // 页面还没声明图标：这回什么都不下载，壳可以把「正在取」去掉
        assert!(cache.tab_dom_ready(tab, PAGE), "是网页：请壳去读页面声明的地址");
        assert!(!cache.tab_declared(tab, ""), "没声明：不取");
        assert!(asked().is_empty(), "根目录的留给加载完那一次，页面没图标的站不多下载一遍");
        // 加载完再来：这回没声明的也去试根目录
        assert!(cache.tab_loaded(tab, PAGE), "请壳再读一次");
        assert!(cache.tab_declared(tab, "  "));
        assert_eq!(asked(), ["https://example.com/favicon.ico"]);
    }

    #[test]
    fn load_finishing_while_the_early_script_is_out_still_tries_the_root_icon() {
        let _home = TempHome::new("icons-engine-race");
        let mut cache = cache();
        let tab = TabRef { id: 1, generation: 1 };
        assert!(cache.tab_dom_ready(tab, PAGE));
        // 小页面 DOM 就绪和加载完几乎同时到，脚本的回话还在路上：加载完这回不用再跑脚本，
        // 但回话说没声明时得去试根目录的
        assert!(!cache.tab_loaded(tab, PAGE), "脚本已经在跑了");
        assert!(cache.tab_declared(tab, ""));
        assert_eq!(asked(), ["https://example.com/favicon.ico"]);
    }

    #[test]
    fn a_navigation_is_not_fetched_twice() {
        let _home = TempHome::new("icons-engine-twice");
        let mut cache = cache();
        let tab = TabRef { id: 1, generation: 1 };
        // DOM 就绪就取到了：加载完那回不用再来
        assert!(cache.tab_dom_ready(tab, PAGE));
        assert!(cache.tab_declared(tab, "https://cdn.example/i.png"));
        assert_eq!(answer(&mut cache, Some(RED)).tabs.len(), 1);
        assert!(!cache.tab_loaded(tab, PAGE), "这次导航已经取到");
        assert!(asked().is_empty());
        // 两回都试过、都没取到：加载完那回也不用再来
        let next = TabRef { id: 1, generation: 2 };
        assert!(cache.tab_dom_ready(next, PAGE));
        assert!(cache.tab_declared(next, "https://cdn.example/i.png"));
        answer(&mut cache, None);
        answer(&mut cache, Some(b"<html>404</html>"));
        assert!(!cache.tab_loaded(next, PAGE), "两回都试过了");
        assert!(asked().is_empty());
        // 下一次导航照常
        let again = TabRef { id: 1, generation: 3 };
        assert!(cache.tab_dom_ready(again, PAGE));
    }

    #[test]
    fn results_from_an_older_navigation_are_dropped() {
        let _home = TempHome::new("icons-engine-stale");
        let mut cache = cache();
        let (old, new) = (TabRef { id: 1, generation: 1 }, TabRef { id: 1, generation: 2 });
        assert!(cache.tab_loaded(old, PAGE));
        cache.tab_declared(old, "https://example.com/a/icon.png");
        let (ticket, url) = next_asked().expect("先去取页面声明的");
        // 用户又点了别的：导航代次换了
        assert!(cache.tab_reset(new, PAGE).is_none());
        deliver(ticket, url, Some(RED.to_vec()));
        let events = cache.poll();
        assert!(events.tabs.is_empty() && !events.sites_changed);
        assert_eq!(cache.debug_site_state(PAGE), None, "旧导航的图标不进站点图标库");
    }

    #[test]
    fn icons_are_stored_for_every_site_with_history_and_for_bookmarks_without() {
        let _home = TempHome::new("icons-engine-policy");
        let mut cache = cache();
        HISTORY.with(|on| on.set(false));
        BOOKMARKS.with_borrow_mut(|bookmarks| bookmarks.push("https://star.example"));
        let (plain, starred) = ("https://plain.example/x", "https://star.example/y");
        assert!(cache.site_icon(plain).is_none());
        answer(&mut cache, Some(RED));
        assert!(cache.site_icon(starred).is_none());
        answer(&mut cache, Some(BLUE));
        assert_eq!(cache.debug_site_state(plain), Some(SiteState::Ready));
        assert_eq!(cache.debug_stored_sites(), ["https://star.example"], "历史关着：只给收藏的站点落盘");
        // 重新启动（历史还关着）：磁盘上和内存里都只剩收藏的站点，别的按需再取
        cache.forget_memory();
        assert!(cache.site_icon(plain).is_none());
        assert_eq!(cache.debug_stored_sites(), ["https://star.example"]);
        assert_eq!(asked(), ["https://plain.example/favicon.ico"]);
    }

    #[test]
    fn an_unchanged_icon_is_not_reported_as_a_change() {
        let _home = TempHome::new("icons-engine-same");
        let mut cache = cache();
        assert!(cache.site_icon(PAGE).is_none());
        assert!(answer(&mut cache, Some(RED)).sites_changed, "第一次取到：变了");
        // 标签页那条通道每次导航都重新取：同一张图不算站点记录变了，不重写盘
        let tab = TabRef { id: 1, generation: 1 };
        assert!(cache.tab_loaded(tab, PAGE));
        cache.tab_declared(tab, "https://example.com/a/icon.png");
        let events = answer(&mut cache, Some(RED));
        assert!(!events.sites_changed);
        assert_eq!(events.tabs.len(), 1, "标签自己还是拿到了图标");
        let next = TabRef { id: 1, generation: 2 };
        assert!(cache.tab_loaded(next, PAGE));
        cache.tab_declared(next, "https://example.com/a/icon.png");
        assert!(answer(&mut cache, Some(BLUE)).sites_changed, "换了一张：要重画、要落盘");
    }

    #[test]
    fn clearing_history_keeps_only_the_kept_sites() {
        let _home = TempHome::new("icons-engine-retain");
        let mut cache = cache();
        let (keep, drop) = ("https://keep.example/", "https://drop.example/");
        assert!(cache.site_icon(keep).is_none());
        answer(&mut cache, Some(RED));
        assert!(cache.site_icon(drop).is_none());
        answer(&mut cache, Some(BLUE));
        cache.retain_sites(|site| site == "https://keep.example");
        assert_eq!(cache.debug_stored_sites(), ["https://keep.example"]);
        assert!(cache.site_icon(keep).is_some());
        assert!(cache.site_icon(drop).is_none(), "清掉的站点再来要：重新排队");
        assert_eq!(asked(), ["https://drop.example/favicon.ico"]);
    }

    #[test]
    fn results_that_arrive_after_clearing_do_not_write_anything_back() {
        let _home = TempHome::new("icons-engine-privacy");
        let mut cache = cache();
        assert!(cache.site_icon(PAGE).is_none());
        cache.retain_sites(|_| false);
        let events = answer(&mut cache, Some(RED));
        assert!(!events.sites_changed);
        assert_eq!(cache.debug_site_state(PAGE), None);
        assert!(cache.debug_stored_sites().is_empty());
        // 标签页那条通道同理：标签自己的图标照给，但不进站点记录、不落盘
        let tab = TabRef { id: 1, generation: 1 };
        assert!(cache.tab_loaded(tab, PAGE));
        cache.tab_declared(tab, "https://example.com/a/icon.png");
        cache.retain_sites(|_| false);
        let events = answer(&mut cache, Some(RED));
        assert_eq!(events.tabs.len(), 1);
        assert!(!events.sites_changed);
        assert_eq!(cache.debug_site_state(PAGE), None);
        assert!(cache.debug_stored_sites().is_empty());
    }

    #[test]
    fn a_site_that_failed_is_not_tried_again_this_session() {
        let _home = TempHome::new("icons-engine-failed");
        let mut cache = cache();
        assert!(cache.site_icon(PAGE).is_none());
        assert!(!answer(&mut cache, None).sites_changed, "根目录的没有：还在取，下一步读页面");
        answer(&mut cache, Some(b"<html>404</html>"));
        assert_eq!(cache.debug_site_state(PAGE), Some(SiteState::Failed));
        assert!(asked().is_empty(), "页面里没声明图标，没有下一步了");
        assert!(cache.site_icon(PAGE).is_none());
        assert!(asked().is_empty(), "本次会话不再排队");
    }

    #[test]
    fn only_so_many_sites_are_fetched_at_once() {
        let _home = TempHome::new("icons-engine-limit");
        let mut cache = cache();
        for i in 0..(MAX_SITE_FETCHES + 2) {
            assert!(cache.site_icon(&format!("https://s{i}.example/")).is_none());
        }
        let first: Vec<String> = (0..MAX_SITE_FETCHES).map(|i| format!("https://s{i}.example/favicon.ico")).collect();
        assert_eq!(asked(), first, "多出来的排队");
        // 一个站点结束了，排着的才顶上来
        answer(&mut cache, Some(RED));
        assert_eq!(asked().last().map(String::as_str), Some("https://s4.example/favicon.ico"));
    }

    #[test]
    fn a_new_session_reads_the_icons_from_disk() {
        let _home = TempHome::new("icons-engine-disk");
        let store = IconStore::open().expect("icons.db");
        assert!(store.put("https://example.com", RED, 1));
        drop(store);
        let mut cache = cache();
        let icon = cache.site_icon(PAGE).expect("磁盘上读回来");
        assert_eq!(icon.png(), RED);
        assert!(asked().is_empty(), "磁盘上有的不用再取");
    }

    #[test]
    fn preview_mode_never_touches_the_disk() {
        let _home = TempHome::new("icons-engine-nodisk");
        let mut cache = cache();
        cache.no_disk();
        assert!(cache.site_icon(PAGE).is_none());
        answer(&mut cache, Some(RED));
        assert!(cache.site_icon(PAGE).is_some());
        assert!(cache.debug_stored_sites().is_empty());
        assert!(cache.debug_store_path().is_none());
    }

    #[test]
    fn resetting_removes_the_store_and_starts_over() {
        let _home = TempHome::new("icons-engine-reset");
        let mut cache = cache();
        assert!(cache.site_icon(PAGE).is_none());
        answer(&mut cache, Some(RED));
        assert_eq!(cache.debug_stored_sites(), ["https://example.com"]);
        cache.reset_store().expect("删掉图标库");
        assert!(cache.debug_stored_sites().is_empty());
        assert!(cache.site_icon(PAGE).is_none());
        assert_eq!(asked(), ["https://example.com/favicon.ico"]);
    }

    #[test]
    fn memory_order_refreshes_existing_sites_and_evicts_the_oldest() {
        let mut order = VecDeque::new();
        for site in ["a", "b", "c"] {
            assert_eq!(touch_order(&mut order, site, 3), None);
        }
        assert_eq!(touch_order(&mut order, "a", 3), None);
        assert_eq!(order, VecDeque::from(["b".to_string(), "c".into(), "a".into()]));
        assert_eq!(touch_order(&mut order, "d", 3), Some("b".to_string()));
        assert_eq!(order, VecDeque::from(["c".to_string(), "a".into(), "d".into()]));
    }
}
