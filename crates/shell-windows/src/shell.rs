//! 浏览器状态与动作：标签、导航、地址、收藏、历史、浏览器标识。
//! 与 macOS 版的 shell.rs 对应，规则保持一致：about:start 显示成内置起始页、「新标签打开」
//! 开关、新标签是否自动切换、历史只记完成的主框架导航……
//!
//! 窗口、输入与绘制在 window.rs；WebView2 的接线在 webview.rs。它的事件回调只带着标签 ID
//! 找到这里：回调到达时标签可能已经关了，一律按 ID 查找，找不到就忽略。回调里不直接做
//! 关标签这类操作（会重入 WebView2），而是投递一个 Action，由窗口过程在下一次取消息时执行。

use crate::drawer::{self, Drawer};
use crate::webview::{self, WebView};
use crate::window;
use crate::win::Scale;
use lite_core::bookmarks::{Bookmark, Bookmarks};
use lite_core::history::{Entry, History};
use lite_core::prefs::{Prefs, SharedPrefs};
use lite_core::ua::{self, Installed, Preset};
use lite_core::url::{normalize_input, start_page_html, START_URL};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use webview2_com::Microsoft::Web::WebView2::Win32::{COREWEBVIEW2_WEB_RESOURCE_CONTEXT, ICoreWebView2DownloadStartingEventArgs};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
};

/// 投递到窗口过程的动作：WebView2 的回调、地址栏、快捷键都走这里
#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewTab = 1,
    CloseCurrent,
    /// 关指定标签（参数：标签 ID）
    CloseTab,
    /// 循环切换标签（参数：+1 / -1）
    Cycle,
    /// 选中标签（参数：下标，-1 = 最后一个）
    Select,
    Reload,
    Back,
    Forward,
    Stop,
    FocusAddress,
    ToggleBookmark,
    ShowHistory,
    ShowDownloads,
    ShowBookmarks,
    ShowSettings,
    ShowStats,
    ToggleFullscreen,
    /// 缩放（参数：+1 放大 / -1 缩小 / 0 复位）
    Zoom,
    /// 有下载在等用户选保存位置：弹「另存为」（从消息循环里弹，不在 WebView2 的回调里）
    AskDownloadPath,
    /// 标签里没有页面可显示，把起始页放回去（参数：标签 ID）
    ShowStartPage,
    /// 广告过滤的规则换了（编译好、开关切换）：各个标签重新挂上
    RulesChanged,
    /// 弹出窗口的页面引擎建好了，交给浏览器（webview.rs 投递）
    OpenPopup,
    /// localStorage 的恢复脚本挂上了：等着它的加载可以发了（webview.rs 投递，参数：标签 ID）
    RestoreReady,
    /// 退出浏览器（Ctrl+Q，对应 macOS 的 Cmd+Q）
    Quit,
}

const ACTIONS: [Action; 24] = [
    Action::NewTab,
    Action::CloseCurrent,
    Action::CloseTab,
    Action::Cycle,
    Action::Select,
    Action::Reload,
    Action::Back,
    Action::Forward,
    Action::Stop,
    Action::FocusAddress,
    Action::ToggleBookmark,
    Action::ShowHistory,
    Action::ShowDownloads,
    Action::ShowBookmarks,
    Action::ShowSettings,
    Action::ShowStats,
    Action::ToggleFullscreen,
    Action::Zoom,
    Action::AskDownloadPath,
    Action::ShowStartPage,
    Action::RulesChanged,
    Action::OpenPopup,
    Action::RestoreReady,
    Action::Quit,
];

/// 标签页：一个 WebView2 + 显示状态
pub struct Tab {
    /// 稳定 ID：回调靠它找回标签（下标会因拖拽、关闭而变）
    pub id: u64,
    pub webview: RefCell<Option<WebView>>,
    /// 控制器正在异步创建；环境重复就绪时不能再给同一标签接一个
    pub attaching: Cell<bool>,
    pub title: RefCell<String>,
    /// 地址栏里显示的地址（内置起始页显示成 about:start）
    pub url: RefCell<String>,
    pub loading: Cell<bool>,
    pub can_go_back: Cell<bool>,
    pub can_go_forward: Cell<bool>,
    /// 网页处在全屏（Fullscreen API）
    pub fullscreen: Cell<bool>,
    /// 已休眠（webview 为 None，切回时重建）
    pub suspended: Cell<bool>,
    /// 最后一次成为当前标签的时间（决定何时休眠）
    pub last_active: Cell<Instant>,
    /// WebView2 还没建好时排队的加载（建好后补发）
    pub queued_url: RefCell<Option<String>>,
    /// 主框架正在导航去的地址（开始导航时报上来的，导航结束就清）。下载开始时拿它认是哪个标签的导航
    pub pending_url: RefCell<Option<String>>,
    /// 网页自己弹出来的标签（window.open）：它要求关闭时才关
    pub opened_by_page: Cell<bool>,
    /// 第一个文档提交后补注入一次隐藏脚本（网页弹出的标签才有，见 webview::open_popup）
    pub inject_cosmetic: Cell<bool>,
    /// 主文档这次是被广告过滤规则拦下的（随后的「导航失败」不报成加载错误）
    pub blocked_page: Cell<bool>,
    /// 广告过滤的规则还在编译，这个地址等规则就绪再加载（见 [`crate::adblock::should_defer`]）
    pub deferred_url: RefCell<Option<String>>,
    /// 这个标签当前报给网站的浏览器标识；每次导航前按站点核对
    pub user_agent: RefCell<Option<String>>,
    /// 此刻显示的站点图标（见 [`crate::favicon`]）
    pub favicon: RefCell<Option<Rc<crate::favicon::Icon>>>,
    /// 实际显示图标的来源（声明地址或 /favicon.ico），也是异步结果的核对依据
    pub favicon_url: RefCell<String>,
    /// 每次导航提交递增；图标请求带着它，旧导航的晚到结果直接丢弃
    pub favicon_generation: Cell<u64>,
    /// 这个标签的图标请求在途（一次导航只发起一次）
    pub favicon_loading: Cell<bool>,
}

pub struct Shell {
    pub hwnd: HWND,
    pub address: HWND,
    /// 设置：整个进程共用的一份（见 [`SharedPrefs`]），别的窗口改了这里读到的就是新值
    pub prefs: SharedPrefs,
    pub bookmarks: Rc<Bookmarks>,
    pub history: RefCell<Option<History>>,
    pub tabs: RefCell<Vec<Rc<Tab>>>,
    pub current: Cell<usize>,
    /// 上一条写进历史的（地址，标题），用来在标题晚到时补写
    pub last_recorded: RefCell<(String, String)>,
    /// 当前标签的网页处在全屏
    pub page_fullscreen: Cell<bool>,
    /// 页面引擎没建起来（没装 WebView2 运行时等）
    pub engine_failed: Cell<bool>,
    /// 此刻开着的抽屉（同一时间只开一个）
    pub drawer: Cell<Option<Drawer>>,
    /// 图钉：抽屉固定在右侧（页面内容区让出它的宽度），不固定就浮在页面上
    pub drawer_pinned: Cell<bool>,
    /// 右下角的状态提示和它该消失的时刻
    pub status: RefCell<Option<(String, Instant)>>,
    /// 上一次后台标签休眠检查的时刻：每个窗口各记各的（不只比一次），
    /// 不然多窗口时一个窗口刚查过，别的窗口这一轮就被降频挡掉了
    pub last_sleep_check: Cell<Option<Instant>>,
}

thread_local! {
    static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
    /// 同一 UI 线程里的全部窗口；标签回调按 ID 在这张表里找回所属窗口
    static SHELLS: RefCell<HashMap<isize, Rc<Shell>>> = RefCell::new(HashMap::new());
    static NEXT_TAB_ID: Cell<u64> = const { Cell::new(1) };
    /// 最近一次主框架导航结束时的结果（自检用来看下载那次导航报的是什么）
    static LAST_NAVIGATION: Cell<(bool, i32)> = const { Cell::new((true, 0)) };
    /// 页面引擎的启动参数（数据目录、缓存上限）。一个进程只起一次引擎：第一次建它的时候按设置解析一回，
    /// 记在这里；之后开新窗口沿用（环境已经在的话，那次调用只是把排队的标签接上）
    static ENGINE_LAUNCH: RefCell<Option<(PathBuf, Option<String>)>> = const { RefCell::new(None) };
    /// 设置里写的数据目录这次没用上（建不出、写不进…，退回了默认目录）：(设置里写的目录, 原因)
    static DATA_DIR_FALLBACK: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

/// 取用壳。引用先克隆出来再调用 f：f 里可以再次进入（关标签时又要切标签）
pub fn with_shell<R>(f: impl FnOnce(&Shell) -> R) -> Option<R> {
    let sh = SHELL.with_borrow(|slot| slot.clone())?;
    Some(f(&sh))
}

/// 主窗口 / 浮层收到消息时切到所属窗口的 Shell。没有注册过的句柄只是暂时没有壳
pub fn activate_window(hwnd: HWND) {
    let next = SHELLS.with_borrow(|shells| shells.get(&(hwnd.0 as isize)).cloned());
    SHELL.with_borrow_mut(|slot| *slot = next);
}

/// 所有窗口的 Shell（多窗口撕离 / 环境就绪时一起接上）
pub fn all_shells() -> Vec<Rc<Shell>> {
    SHELLS.with_borrow(|shells| shells.values().cloned().collect())
}

/// WebView 回调只带标签 ID：先找回所属窗口，再执行回调，避免一个窗口的导航写到另一个窗口
pub fn with_tab_shell<R>(id: u64, f: impl FnOnce(&Shell) -> R) -> Option<R> {
    let sh = SHELLS.with_borrow(|shells| {
        shells.values().find(|sh| sh.tabs.borrow().iter().any(|tab| tab.id == id)).cloned()
    })?;
    let previous = window::window();
    window::set_context(sh.hwnd);
    let result = f(&sh);
    // 源窗口的界面按这次事件刷新，再把当前上下文还给用户正在看的窗口
    window::chrome_changed();
    window::set_context(previous);
    Some(result)
}

pub fn post(action: Action) {
    post_arg(action, 0);
}

pub fn post_arg(action: Action, arg: i64) {
    window::post_message(window::WM_ACTION, action as u32 as usize, arg as isize);
}

/// 窗口过程收到投递的动作后调用
pub fn run(code: u32, arg: i64) {
    let Some(action) = ACTIONS.into_iter().find(|a| *a as u32 == code) else {
        return;
    };
    with_shell(|sh| sh.perform(action, arg));
    webview::drain_close_queue();
    window::chrome_changed();
}

// ---- 建立 / 退出 ----

/// 建壳：接上进程共用的那份设置、打开历史库。窗口过程在 WM_CREATE 里调用
pub fn create(hwnd: HWND, address: HWND) {
    let prefs = SharedPrefs::shared();
    let history = if prefs.borrow().history_enabled { History::open().ok() } else { None };
    let sh = Rc::new(Shell {
        hwnd,
        address,
        prefs,
        bookmarks: Bookmarks::new(),
        history: RefCell::new(history),
        tabs: RefCell::new(Vec::new()),
        current: Cell::new(0),
        last_recorded: RefCell::new((String::new(), String::new())),
        page_fullscreen: Cell::new(false),
        engine_failed: Cell::new(false),
        drawer: Cell::new(None),
        drawer_pinned: Cell::new(false),
        status: RefCell::new(None),
        last_sleep_check: Cell::new(None),
    });
    SHELLS.with_borrow_mut(|shells| shells.insert(hwnd.0 as isize, sh.clone()));
    activate_window(hwnd);
    // 上次下好的广告过滤规则：状态读出来（设置里那一行要有条数和时间）
    crate::adblock::init();
}

/// 打开第一个标签，开始建页面引擎（WebView2 环境，异步）
pub fn start(initial: Option<String>) {
    let (data_dir, cache_arg) = engine_launch();
    webview::create_environment(&data_dir, cache_arg, on_environment_ready);
    let url = initial.filter(|u| u == START_URL || lite_core::url::looks_like_url(u)).unwrap_or_else(|| START_URL.to_string());
    with_shell(|sh| sh.new_tab(&url, true));
}

/// 页面引擎的启动参数：数据目录，和磁盘模式下的缓存上限。引擎一个进程只起一次，所以改了这两样都要重启
/// 才生效。数据目录按设置走；用不了（那块盘没插着、路径是个文件、写不进去…）就退回默认目录：右下角
/// 说一声，设置里「数据目录」那一行也写明（见 [`data_dir_fallback`]）
fn engine_launch() -> (PathBuf, Option<String>) {
    if let Some(launch) = ENGINE_LAUNCH.with_borrow(|launch| launch.clone()) {
        return launch;
    }
    // 磁盘模式：HTTP 缓存落在数据目录里，上限是设置里的「磁盘缓存大小」。内存模式的缓存在内存里，
    // 由页面引擎自适应，不设上限
    let (cache_arg, custom) = with_shell(|sh| {
        let p = sh.prefs.borrow();
        ((p.cache_backend == "disk").then(|| lite_core::cache::disk_cache_arg(p.cache_quota_mb)), p.engine_data_dir.clone())
    })
    .unwrap_or_default();
    let (data_dir, why) = lite_core::paths::engine_data_dir(&custom);
    DATA_DIR_FALLBACK.with_borrow_mut(|slot| *slot = why.clone().map(|why| (custom, why)));
    if let Some(why) = &why {
        eprintln!("[shell] 设置的数据目录 {why}，这次用默认目录：{}", data_dir.display());
        set_status(format!("⚠ 数据目录 {why}，这次用默认目录"));
    }
    let launch = (data_dir, cache_arg);
    ENGINE_LAUNCH.with_borrow_mut(|slot| *slot = Some(launch.clone()));
    launch
}

/// 设置里写的数据目录这次启动没用上：Some((设置里写的目录, 原因))，这次用的是默认目录。
/// 页面引擎关掉之前不会再变（比如盘后来又插上了，也要重启才换过去）
pub fn data_dir_fallback() -> Option<(String, String)> {
    DATA_DIR_FALLBACK.with_borrow(|fallback| fallback.clone())
}

/// 窗口要没了：把该留的 Cookie、localStorage 写进加密备份，再把页面都关掉、放掉引擎
pub fn shutdown() {
    // Cookie 收尾会跑消息循环，先固定销毁对象，不能让嵌套消息把 teardown 切到别的窗口
    let Some(sh) = SHELL.with_borrow(|slot| slot.clone()) else { return };
    let hwnd = sh.hwnd;
    crate::cookies::flush_blocking();
    crate::localstore::flush_blocking();
    let tabs = std::mem::take(&mut *sh.tabs.borrow_mut());
    for tab in tabs {
        drop(tab.webview.borrow_mut().take());
    }
    webview::drain_close_queue();
    SHELLS.with_borrow_mut(|shells| shells.remove(&(hwnd.0 as isize)));
    // 最后一个窗口关掉才释放共享的页面引擎；还有窗口时只是这个 Shell 没了
    if SHELLS.with_borrow(|shells| shells.is_empty()) {
        webview::shutdown();
        SHELL.with_borrow_mut(|slot| *slot = None);
    } else if let Some(next) = all_shells().first() {
        window::set_context(next.hwnd);
    }
}

// ---- WebView2 环境与标签的接驳 ----

fn on_environment_ready(ok: bool) {
    if !ok {
        eprintln!("[webview] 建不出 WebView2 环境：系统里没有可用的运行时？");
        with_shell(|sh| sh.engine_failed.set(true));
        window::content_changed();
        return;
    }
    // 环境建好之前开的标签都在排队，现在一起接上（每个窗口各自的一份）
    let previous = window::window();
    for sh in all_shells() {
        window::set_context(sh.hwnd);
        let tabs: Vec<Rc<Tab>> = sh.tabs.borrow().clone();
        for tab in tabs {
            sh.attach(&tab);
        }
    }
    window::set_context(previous);
}

/// 标签的 WebView2 建好了
fn on_webview_attached(id: u64, made: Option<WebView>) {
    let Some(wv) = made else {
        with_tab_shell(id, |sh| {
            if let Some(tab) = sh.tab_by_id(id) {
                tab.attaching.set(false);
            }
            let none = sh.tabs.borrow().iter().all(|t| t.webview.borrow().is_none());
            if none {
                sh.engine_failed.set(true);
            }
        });
        window::content_changed();
        return;
    };
    with_tab_shell(id, |sh| {
        let Some(tab) = sh.tab_by_id(id) else {
            webview::close_later(wv);
            return;
        };
        tab.attaching.set(false);
        // 迟到的重复结果不能顶掉正在显示的页面
        if tab.webview.borrow().is_some() {
            webview::close_later(wv);
            return;
        }
        sh.adopt(&tab, wv);
        let queued = tab.queued_url.borrow_mut().take();
        sh.layout_webviews();
        if let Some(url) = queued {
            // 第一个页面开头就要能读到上次的 localStorage：先按这个地址把恢复脚本备好
            sh.target_restore(&tab, &url);
            // 第一个页面引擎：先把磁盘上的 Cookie 备份灌回去，灌完再加载，第一个页面就带着登录态
            if !crate::cookies::hold_load(id, url.clone()) {
                sh.load_when_ready(&tab, &url);
            }
        }
    });
    webview::drain_close_queue();
    window::content_changed();
}

impl Tab {
    fn new(url: String) -> Self {
        let id = NEXT_TAB_ID.with(|next| next.replace(next.get() + 1));
        Tab {
            id,
            webview: RefCell::new(None),
            title: RefCell::new(String::new()),
            url: RefCell::new(url.clone()),
            loading: Cell::new(true),
            can_go_back: Cell::new(false),
            can_go_forward: Cell::new(false),
            fullscreen: Cell::new(false),
            suspended: Cell::new(false),
            attaching: Cell::new(false),
            last_active: Cell::new(Instant::now()),
            queued_url: RefCell::new(Some(url)),
            pending_url: RefCell::new(None),
            opened_by_page: Cell::new(false),
            inject_cosmetic: Cell::new(false),
            blocked_page: Cell::new(false),
            deferred_url: RefCell::new(None),
            user_agent: RefCell::new(None),
            favicon: RefCell::new(None),
            favicon_url: RefCell::new(String::new()),
            favicon_generation: Cell::new(0),
            favicon_loading: Cell::new(false),
        }
    }

    /// 这个标签的主框架正在导航去 `uri`（或者地址栏显示的就是它）
    fn navigating_to(&self, uri: &str) -> bool {
        self.pending_url.borrow().as_deref() == Some(uri) || *self.url.borrow() == uri
    }
}

/// 页面报上来的地址 → 地址栏显示的地址（内置起始页是画在 about:blank 上的，显示回 about:start）
fn shown_url(url: &str) -> String {
    let internal = url.is_empty() || url == START_URL || url == "about:blank" || url.starts_with("data:");
    if internal {
        START_URL.to_string()
    } else {
        url.to_string()
    }
}

/// 地址栏 / 收藏 / 历史里的地址 → (要打开的地址, 是不是内置起始页)
fn target_for(url: &str, search_prefix: &str) -> (String, bool) {
    let url = url.trim();
    if url == START_URL || url.starts_with("data:text/html") {
        return (START_URL.to_string(), true);
    }
    let target = normalize_input(url, search_prefix, env!("CARGO_PKG_VERSION"));
    let start = target == START_URL || target.starts_with("data:text/html");
    (target, start)
}

impl Shell {
    /// 内存模式（默认）：每个标签的页面数据只在内存里，不落盘
    fn in_private(&self) -> bool {
        self.prefs.borrow().cache_backend != "disk"
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        self.tabs.borrow().get(self.current.get()).cloned()
    }

    pub fn tab_by_id(&self, id: u64) -> Option<Rc<Tab>> {
        self.tabs.borrow().iter().find(|t| t.id == id).cloned()
    }

    fn is_current(&self, tab: &Tab) -> bool {
        self.tabs.borrow().get(self.current.get()).is_some_and(|t| t.id == tab.id)
    }

    /// 新建标签并打开 url（START_URL = 主页）。make_current：切到它
    pub fn new_tab(&self, url: &str, make_current: bool) {
        let homepage = self.prefs.borrow().homepage.clone();
        let target = if url == START_URL { homepage } else { url.to_string() };
        let tab = Rc::new(Tab::new(target));
        let idx = {
            let mut tabs = self.tabs.borrow_mut();
            tabs.push(tab.clone());
            tabs.len() - 1
        };
        if make_current || idx == 0 {
            self.switch_tab(idx);
        }
        self.attach(&tab);
        // 新标签是空白的起始页：下一步多半是输地址，焦点放地址栏并全选（和 Chrome 一致）。
        // 启动后地址栏可能一直都有焦点：这时没有 WM_SETFOCUS，全选要由这里保证
        if make_current {
            window::focus_address_all();
        }
        window::chrome_changed();
    }

    /// 给标签建 WebView2（异步，建好后 on_webview_attached 补上排队的那次加载）。
    /// 环境还没建好就先不建：on_environment_ready 会把所有没页面的标签一起接上
    fn attach(&self, tab: &Tab) {
        if webview::environment().is_none()
            || tab.webview.borrow().is_some()
            || tab.attaching.replace(true)
        {
            return;
        }
        let (id, parent, private) = (tab.id, self.hwnd, self.in_private());
        webview::attach(id, parent, private, move |made| on_webview_attached(id, made));
    }

    /// 把建好的 WebView2 交给标签：先定好浏览器标识，页面开始加载就带着它
    fn adopt(&self, tab: &Tab, wv: WebView) {
        let ua = self.user_agent_for(&tab.url.borrow());
        wv.set_user_agent(ua.as_deref());
        *tab.user_agent.borrow_mut() = ua;
        wv.sync_adblock();
        *tab.webview.borrow_mut() = Some(wv);
    }

    /// 被拦下过的一次加载（Cookie 灌回去之后调用）：localStorage 的恢复脚本还没挂上，就再由它拦一次
    pub(crate) fn load_when_ready(&self, tab: &Tab, url: &str) {
        if !crate::localstore::hold_load(tab.id, url.to_string()) {
            self.load_in(tab, url);
        }
    }

    /// 这个标签接下来要打开 `url`，或者快照、策略变了：把它的页面引擎上的 localStorage 恢复脚本对到这个地址上。
    /// 页面还没建好的不办：建好的那一下（on_webview_attached）会按排队的地址办
    pub(crate) fn target_restore(&self, tab: &Tab, url: &str) {
        let want = crate::localstore::restore_for(&self.prefs.borrow(), url);
        if let Some(wv) = tab.webview.borrow().as_ref() {
            wv.sync_restore(want.as_ref().map(|(origin, script)| (origin.as_str(), script.as_str())));
        }
    }

    /// 在标签里打开 url。地址栏、收藏、历史、新标签都走这一道门
    pub(crate) fn load_in(&self, tab: &Tab, url: &str) {
        let (target, start) = target_for(url, self.prefs.borrow().search_prefix());
        if !start && crate::adblock::should_defer(&target) {
            // 广告过滤的规则还在编译：网络页面等一等，不然这一页会漏掉广告。
            // 地址先摆出来，标签不转圈；规则就绪后由 adblock_changed 补上这次加载
            *tab.deferred_url.borrow_mut() = Some(target.clone());
            *tab.pending_url.borrow_mut() = Some(target.clone());
            *tab.url.borrow_mut() = target.clone();
            tab.loading.set(false);
            if let Some(wv) = tab.webview.borrow().as_ref() {
                wv.stop();
            }
            self.sync_address(tab);
            return;
        }
        // 不用等的加载把旧的等待清掉，免得规则就绪时把更早那个地址又加载回来
        *tab.deferred_url.borrow_mut() = None;
        *tab.url.borrow_mut() = target.clone();
        tab.loading.set(true);
        {
            let wv = tab.webview.borrow();
            if let Some(wv) = wv.as_ref() {
                let ua = self.user_agent_for(&target);
                if ua != *tab.user_agent.borrow() {
                    wv.set_user_agent(ua.as_deref());
                    *tab.user_agent.borrow_mut() = ua;
                }
                if start {
                    wv.navigate_html(&start_page_html("Ctrl", env!("CARGO_PKG_VERSION")));
                } else {
                    wv.navigate(&target);
                }
            } else {
                *tab.queued_url.borrow_mut() = Some(target);
            }
        }
        self.sync_address(tab);
    }

    /// 地址栏回车
    pub fn navigate(&self, text: &str) {
        let Some(tab) = self.current_tab() else { return };
        let (target, start) = target_for(text, self.prefs.borrow().search_prefix());
        // 「新标签打开」：保留当前页面；空白的新标签页则直接复用
        let new_tab = self.prefs.borrow().new_tab_links && !start && !self.is_new_page(&tab);
        if new_tab {
            self.new_tab(&target, true);
        } else {
            self.load_in(&tab, text);
        }
        window::focus_page();
    }

    /// 标签是否是刚新建、还没访问过实际网页的空白页
    fn is_new_page(&self, tab: &Tab) -> bool {
        let url = tab.url.borrow();
        url.is_empty()
            || *url == START_URL
            || url.starts_with("about:")
            || url.starts_with("data:")
            // 自定义主页的新标签：当前就是主页，而且没有前进后退
            || (*url == self.prefs.borrow().homepage && !tab.can_go_back.get() && !tab.can_go_forward.get())
    }

    /// 标签的地址写进地址栏（只有当前标签的才写）
    fn sync_address(&self, tab: &Tab) {
        if self.is_current(tab) {
            // 后台导航只在用户没改地址时写回；用户正在输入的那段由提交 / 切换标签结束
            window::set_address(&shown_url(&tab.url.borrow()));
        }
    }

    /// 窗口标题（任务栏 / Alt+Tab 上显示的那个）跟着当前标签走
    fn sync_title(&self, tab: &Tab) {
        if self.is_current(tab) {
            let title = tab.title.borrow();
            window::set_title(if title.is_empty() { "X1 Browser" } else { &title });
        }
    }

    /// 切换标签：换显示的页面，同步地址栏、工具栏。休眠了的标签切回来就重建页面、重新加载
    pub fn switch_tab(&self, idx: usize) {
        let Some(tab) = self.tabs.borrow().get(idx).cloned() else { return };
        // 离开的那个标签从现在起算「多久没看」
        if let Some(old) = self.current_tab().filter(|old| old.id != tab.id) {
            old.last_active.set(Instant::now());
        }
        if tab.suspended.get() {
            self.restore_tab(&tab);
        }
        self.current.set(idx);
        tab.last_active.set(Instant::now());
        // 切换标签结束上一段地址编辑，地址栏换成新标签的地址
        crate::address::end_edit();
        self.sync_address(&tab);
        self.sync_title(&tab);
        window::ensure_tab_visible(idx);
        self.layout_webviews();
        window::chrome_changed();
    }

    /// 把当前标签的页面摆到内容区，其余的藏起来
    pub fn layout_webviews(&self) {
        let Some(tab) = self.current_tab() else { return };
        self.page_fullscreen.set(tab.fullscreen.get());
        let bounds = self.content_rect();
        let tabs: Vec<Rc<Tab>> = self.tabs.borrow().clone();
        for t in &tabs {
            let wv = t.webview.borrow();
            if let Some(wv) = wv.as_ref() {
                let visible = t.id == tab.id;
                unsafe {
                    let _ = wv.controller.SetIsVisible(visible);
                    if visible {
                        let _ = wv.controller.SetBounds(bounds);
                    }
                }
            }
        }
        // 页面的子窗口可能刚换了显示状态，把它上面的浮层再提到最上
        window::raise_overlay();
    }

    /// 页面内容区（设备像素）：抽屉固定时让出右侧的宽度，全屏时占满窗口
    pub fn content_rect(&self) -> RECT {
        let (w, h) = crate::win::client_size(self.hwnd);
        let mut right = w;
        if self.docked() && !window::fullscreen() {
            let scale = Scale::for_window(self.hwnd);
            if let Some(kind) = self.drawer.get() {
                right = (w - scale.px(self.drawer_width(kind))).max(0);
            }
        }
        RECT { left: 0, top: window::content_top(), right, bottom: h }
    }

    /// 拖拽排序：把 from 位置的标签移到 to（当前标签仍是同一个）
    pub fn move_tab(&self, from: usize, to: usize) {
        let len = self.tabs.borrow().len();
        if from >= len || to >= len || from == to {
            return;
        }
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.remove(from);
            tabs.insert(to, tab);
        }
        let cur = self.current.get();
        let cur = if cur == from {
            to
        } else if from < cur && to >= cur {
            cur - 1
        } else if from > cur && to <= cur {
            cur + 1
        } else {
            cur
        };
        self.current.set(cur);
        window::chrome_changed();
    }

    /// 循环切换标签（Ctrl+Tab / Ctrl+Shift+Tab）
    fn cycle_tab(&self, delta: i32) {
        let n = self.tabs.borrow().len() as i32;
        if n < 2 {
            return;
        }
        let next = (self.current.get() as i32 + delta).rem_euclid(n) as usize;
        self.switch_tab(next);
    }

    /// 按下标选中（越界的收到范围内）；-1 = 最后一个
    fn select_tab(&self, arg: i64) {
        let n = self.tabs.borrow().len();
        if n == 0 {
            return;
        }
        let idx = if arg < 0 { n - 1 } else { (arg as usize).min(n - 1) };
        self.switch_tab(idx);
    }

    /// 关闭标签：页面收起来关掉，选中相邻的标签；最后一个关了就退出
    pub fn close_tab(&self, idx: usize) {
        let removed = {
            let mut tabs = self.tabs.borrow_mut();
            if idx >= tabs.len() {
                return;
            }
            tabs.remove(idx)
        };
        self.shutdown_page(&removed);
        let n = self.tabs.borrow().len();
        if n == 0 {
            window::quit();
            return;
        }
        let cur = self.current.get();
        // 关的在当前左边：当前整体左移；关的就是当前：接着用原来位置上的那个
        let next = if idx < cur { cur - 1 } else if idx == cur { idx.min(n - 1) } else { cur };
        window::tab_scroll_clamp();
        self.switch_tab(next);
    }

    pub fn close_tab_by_id(&self, id: u64) {
        let idx = self.tabs.borrow().iter().position(|t| t.id == id);
        if let Some(idx) = idx {
            self.close_tab(idx);
        }
    }

    /// 关掉标签的页面。先藏起来（这次消息处理完之前它还在屏幕上），Close 排到队列里：
    /// WebView2 不允许在自己的事件回调里关自己
    fn shutdown_page(&self, tab: &Tab) {
        if let Some(wv) = tab.webview.borrow_mut().take() {
            unsafe {
                let _ = wv.controller.SetIsVisible(false);
            }
            webview::close_later(wv);
        }
    }

    fn with_current_webview(&self, f: impl FnOnce(&WebView)) {
        let Some(tab) = self.current_tab() else { return };
        let wv = tab.webview.borrow();
        if let Some(wv) = wv.as_ref() {
            f(wv);
        }
    }

    /// 刷新当前标签的页面；内置起始页没有真正的地址，重新画一遍
    pub fn reload(&self) {
        let Some(tab) = self.current_tab() else { return };
        let url = tab.url.borrow().clone();
        if url == START_URL {
            self.load_in(&tab, START_URL);
            return;
        }
        // 规则还在编译：这次刷新等它就绪，而不是再放行一次没有规则的页面
        if crate::adblock::should_defer(&url) {
            let mut deferred = tab.deferred_url.borrow_mut();
            if deferred.is_none() {
                *deferred = Some(url);
            }
            return;
        }
        // 等待期间用户刷新的就是那个等着加载的地址：按现在的规则放行
        if let Some(url) = tab.deferred_url.borrow_mut().take() {
            self.load_in(&tab, &url);
            return;
        }
        self.with_current_webview(WebView::reload);
    }

    /// 收藏 / 取消收藏当前页
    fn toggle_bookmark(&self) {
        let Some(tab) = self.current_tab() else { return };
        let (url, title) = (tab.url.borrow().clone(), tab.title.borrow().clone());
        if url.is_empty() || url == START_URL || url.starts_with("data:") {
            return;
        }
        self.bookmarks.toggle(&url, &title);
        bookmarks_changed();
    }

    /// 缩放：delta = 0 复位，否则在当前倍数上加 delta
    fn zoom_by(&self, delta: f64) {
        self.with_current_webview(|wv| {
            let mut z = 1.0;
            unsafe {
                let _ = wv.controller.ZoomFactor(&mut z);
                let z = if delta == 0.0 { 1.0 } else { (z + delta).clamp(0.25, 5.0) };
                let _ = wv.controller.SetZoomFactor(z);
            }
        });
    }

    /// 执行投递来的动作
    fn perform(&self, action: Action, arg: i64) {
        match action {
            Action::NewTab => self.new_tab(START_URL, true),
            Action::CloseCurrent => self.close_tab(self.current.get()),
            Action::CloseTab => self.close_tab_by_id(arg as u64),
            Action::Cycle => self.cycle_tab(if arg < 0 { -1 } else { 1 }),
            Action::Select => self.select_tab(arg),
            Action::Reload => self.reload(),
            Action::Back => self.with_current_webview(WebView::go_back),
            Action::Forward => self.with_current_webview(WebView::go_forward),
            Action::Stop => self.with_current_webview(WebView::stop),
            // Ctrl+L：地址栏已经有焦点时也整段选中，接着敲的是替换
            Action::FocusAddress => window::focus_address_all(),
            Action::ToggleBookmark => self.toggle_bookmark(),
            Action::ToggleFullscreen => window::toggle_fullscreen(),
            Action::Zoom => self.zoom_by(arg as f64 / 10.0),
            Action::ShowHistory => self.toggle_drawer(Drawer::History),
            Action::ShowDownloads => self.toggle_drawer(Drawer::Downloads),
            Action::ShowBookmarks => self.toggle_drawer(Drawer::Bookmarks),
            Action::ShowSettings => self.toggle_drawer(Drawer::Settings),
            Action::ShowStats => self.toggle_drawer(Drawer::Stats),
            Action::AskDownloadPath => crate::downloads::ask_destination(),
            Action::ShowStartPage => self.show_start_page(arg as u64),
            Action::RulesChanged => self.adblock_changed(),
            Action::OpenPopup => webview::open_popups(),
            Action::RestoreReady => crate::localstore::script_ready(arg as u64),
            Action::Quit => window::quit(),
        }
    }

    /// 广告过滤的规则换了（编译好、下载完、开关切换）：各个标签按现在的设置重新挂上，
    /// 再放行等着规则的那几次加载；设置抽屉开着的话重画（状态行上有条数）
    fn adblock_changed(&self) {
        for tab in self.tabs.borrow().iter() {
            let webview = tab.webview.borrow();
            if let Some(wv) = webview.as_ref() {
                wv.sync_adblock();
            }
        }
        // 规则就绪了，或者等不到规则（编译失败、用户把过滤关了）：按现状放行
        let waiting: Vec<(Rc<Tab>, String)> = self
            .tabs
            .borrow()
            .iter()
            .filter_map(|t| t.deferred_url.borrow_mut().take().map(|url| (t.clone(), url)))
            .collect();
        for (tab, url) in waiting {
            self.load_in(&tab, &url);
        }
        if self.drawer.get() == Some(Drawer::Settings) {
            window::content_changed();
        }
    }
}

// ---- 地址栏 ----

/// 地址栏回车
pub fn submit_address() {
    // 回车提交就是结束这次编辑：随后导航提交 / 重定向都要能把真实地址写回来
    crate::address::end_edit();
    let text = with_shell(|sh| crate::win::window_text(sh.address)).unwrap_or_default();
    with_shell(|sh| sh.navigate(&text));
}

/// 地址栏 Esc：还原成当前页面的地址，焦点交还页面
pub fn cancel_address() {
    restore_address();
    window::focus_page();
}

/// 地址栏失去焦点：用户清空了或者改了一半没回车，还原成当前页面的地址
pub fn address_blur() {
    restore_address();
}

fn restore_address() {
    crate::address::end_edit();
    with_shell(|sh| {
        if let Some(tab) = sh.current_tab() {
            window::replace_address(&shown_url(&tab.url.borrow()));
        }
    });
}

// ---- 浏览器标识 ----

impl Shell {
    /// 某个地址该用的浏览器标识：兼容站点用系统 WebView 自己的（None），其余按设置
    fn user_agent_for(&self, url: &str) -> Option<String> {
        let (preset, sites) = {
            let p = self.prefs.borrow();
            (Preset::from_key(&p.ua_preset, p.ua_custom_major), p.ua_system_sites.clone())
        };
        if ua::url_needs_system_ua(url, &sites) {
            None
        } else {
            ua::resolve_now(preset, &installed_browsers())
        }
    }
    /// 设置里的浏览器标识变了：已开的标签也换上（之后的请求用新标识，页面不重载）
    pub fn apply_user_agent_all(&self) {
        let tabs: Vec<Rc<Tab>> = self.tabs.borrow().clone();
        for tab in tabs {
            let ua = self.user_agent_for(&tab.url.borrow());
            let wv = tab.webview.borrow();
            if let Some(wv) = wv.as_ref() {
                if ua != *tab.user_agent.borrow() {
                    wv.set_user_agent(ua.as_deref());
                    *tab.user_agent.borrow_mut() = ua;
                }
            }
        }
    }

    /// 「记录浏览历史」开关即时生效：打开就把库接上，关掉就断开（已有的记录留着）。
    /// 关掉后，磁盘与内存里的图标只保留收藏夹里的站点（图标库也是一份「去过哪些站」的记录）
    pub fn set_history_enabled(&self, on: bool) {
        let mut slot = self.history.borrow_mut();
        if on && slot.is_none() {
            *slot = Self::open_history();
        } else if !on {
            *slot = None;
            drop(slot);
            crate::favicon::retain_sites(|site| self.site_is_bookmarked(site));
        }
    }

    /// 历史库的接法跟着设置走：开就接上，关就断开。不动图标库——关掉历史时要清的图标库
    /// 由改设置的那个窗口清过一遍了（见 [`Shell::set_history_enabled`]）
    fn sync_history_enabled(&self, on: bool) {
        let mut slot = self.history.borrow_mut();
        if on && slot.is_none() {
            *slot = Self::open_history();
        } else if !on {
            *slot = None;
        }
    }

    /// 接上历史库。接不上（库文件被占着、密钥读不出来…）就说一声：这时设置里是「记历史」，实际没记上
    fn open_history() -> Option<History> {
        History::open().inspect_err(|e| eprintln!("[shell] 历史库没接上：{e}")).ok()
    }

    /// 这个站点是否在收藏夹里（图标库在关闭历史记录时只保留收藏的站点）
    pub fn site_is_bookmarked(&self, site: &str) -> bool {
        self.bookmarks
            .all()
            .iter()
            .any(|b| lite_core::icons::site_key(&b.url).as_deref() == Some(site))
    }
}

/// 本机装了的浏览器主版本（注册表里记的版本号）。导航用缓存，设置界面打开时用 installed_browsers_now 重读
pub fn installed_browsers() -> Installed {
    static CACHED: OnceLock<Installed> = OnceLock::new();
    *CACHED.get_or_init(installed_browsers_now)
}

/// 此刻注册表里实际记的版本：设置界面每次打开都重算标题，进程运行期间升级了浏览器也不会拿到旧标题
pub fn installed_browsers_now() -> Installed {
    Installed {
        chrome: reg_major(HKEY_CURRENT_USER, r"Software\Google\Chrome\BLBeacon"),
        edge: reg_major(HKEY_CURRENT_USER, r"Software\Microsoft\Edge\BLBeacon"),
        firefox: reg_major(HKEY_LOCAL_MACHINE, r"Software\Mozilla\Mozilla Firefox"),
    }
}

/// 注册表里一个字符串值开头的版本号："158.0.8127.38" → 158。
/// Firefox 那个键的默认值形如 "148.0 (x64 zh-CN)"，同样取开头
fn reg_major(root: HKEY, subkey: &str) -> Option<u32> {
    let (subkey, value) = (crate::win::wide(subkey), crate::win::wide(""));
    let mut buf = [0u16; 64];
    let mut len = (buf.len() * 2) as u32;
    let found = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut len),
        )
        .is_ok()
    };
    found.then(|| ua::parse_major(&crate::win::from_wide(&buf))).flatten()
}

// ---- WebView2 的事件（webview.rs 调用，都带着标签 ID）----

/// 主框架开始导航
pub fn on_navigation_starting(tab_id: u64, uri: &str, _cancel: &mut bool) {
    with_tab_shell(tab_id, |sh| {
        let Some(tab) = sh.tab_by_id(tab_id) else { return };
        tab.loading.set(true);
        // 内置起始页是画在 about:blank 上的，不算一次导航
        if uri == "about:blank" || uri.starts_with("data:") {
            return;
        }
        *tab.pending_url.borrow_mut() = Some(uri.to_string());
        // 这个文档一开始就要能读到上次的 localStorage：导航出发前把它的恢复脚本备好
        sh.target_restore(&tab, uri);
        // 链接点进 / 点出兼容站点：换好标识，页面里的资源和之后的导航就用新的。
        // 这一次主文档请求已经带着旧标识出发了；地址栏、收藏、历史打开的不受影响——那些在导航前就设好
        let ua = sh.user_agent_for(uri);
        if ua != *tab.user_agent.borrow() {
            {
                let wv = tab.webview.borrow();
                if let Some(wv) = wv.as_ref() {
                    wv.set_user_agent(ua.as_deref());
                }
            }
            *tab.user_agent.borrow_mut() = ua;
        }
    });
    window::chrome_changed();
}

/// 页面收到了一个响应（webview.rs 的 WebResourceResponseReceived 回调）：响应头可能带了 Set-Cookie
pub fn cookie_response_received() {
    crate::cookies::touch();
}

/// 页面提交到了新地址（点链接、重定向、后退前进）：地址栏立刻显示真实地址。
/// `new_document` = 换了一份文档；同一个文档里脚本改地址（pushState / replaceState）也走这里，但只换地址栏
pub fn on_source_changed(tab_id: u64, new_document: bool) {
    with_tab_shell(tab_id, |sh| {
        let Some(tab) = sh.tab_by_id(tab_id) else { return };
        let wv = tab.webview.borrow();
        let Some(wv) = wv.as_ref() else { return };
        let source = wv.source();
        *tab.url.borrow_mut() = shown_url(&source);
        sh.sync_address(&tab);
        if new_document {
            // 新的一页：上一页的图标清掉，这个站点以前取到过的先用着。
            // 同一个文档里改地址不清：那样会把正取到一半的图标作废，之后也没人再发起一次
            // （有的站加载完就用 replaceState 改地址，比如 YouTube）
            crate::favicon::reset(&tab, &source);
            // 这个文档要的 localStorage 恢复脚本还没挂上（重定向到了别的 origin、注册没赶上这次提交）：当场补一针，
            // 之后才能从这个文档 dump（见 localstore.rs）。用不着恢复的内部页不动已经备好的那份
            if let Some((origin, script)) = crate::localstore::restore_for(&sh.prefs.borrow(), &source) {
                wv.sync_restore(Some((origin.as_str(), script.as_str())));
            }
            wv.restore_committed();
        }
        // 隐藏元素的脚本是在「文档开始时」注入的，有两种文档赶不上它，提交后补一针（样式表对后面
        // 解析出来的元素一样管用）：
        // · 脚本刚注册、WebView2 还没回话，这个文档就提交了（刚挂上规则就导航、本地站点一眨眼就到）；
        // · 网页弹出的标签的第一个文档（见 webview::open_popup）——顺便从现在起正常注册
        let mut injected = false;
        if wv.cosmetic_unconfirmed() {
            if let Some(script) = wv.cosmetic_script() {
                wv.execute_script(&script);
                injected = true;
            }
        }
        if tab.inject_cosmetic.replace(false) {
            if !injected {
                if let Some(script) = crate::adblock::cosmetic_script() {
                    wv.execute_script(&script);
                }
            }
            wv.deliver_doc_scripts();
        }
    });
    window::chrome_changed();
}

pub fn on_history_changed(tab_id: u64) {
    with_tab_shell(tab_id, |sh| {
        let Some(tab) = sh.tab_by_id(tab_id) else { return };
        let wv = tab.webview.borrow();
        if let Some(wv) = wv.as_ref() {
            tab.can_go_back.set(wv.can_go_back());
            tab.can_go_forward.set(wv.can_go_forward());
        }
    });
    window::chrome_changed();
}

pub fn on_title_changed(tab_id: u64) {
    with_tab_shell(tab_id, |sh| {
        let Some(tab) = sh.tab_by_id(tab_id) else { return };
        let title = {
            let wv = tab.webview.borrow();
            wv.as_ref().map(WebView::title).unwrap_or_default()
        };
        *tab.title.borrow_mut() = title;
        sh.sync_title(&tab);
    });
    window::chrome_changed();
}

/// 一次主框架导航结束：成功的记历史（内部页不记）。标题可能晚一步才到，由轮询补写。
/// 失败的不记，也给一句提示；「被取消」的不提示——用户按了停止、被更新的导航打断、
/// 这次导航变成了下载，报上来的都是它
pub fn on_navigation_completed(tab_id: u64, is_success: bool, error_status: i32) {
    // COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
    const OPERATION_CANCELED: i32 = 14;
    LAST_NAVIGATION.with(|last| last.set((is_success, error_status)));
    with_tab_shell(tab_id, |sh| {
        let Some(tab) = sh.tab_by_id(tab_id) else { return };
        tab.loading.set(false);
        *tab.pending_url.borrow_mut() = None;
        if tab.blocked_page.replace(false) {
            // 页面整页是广告、被 $document 规则拦了：是个空页，不是加载出错
            sh.set_status("已按广告过滤规则拦截");
            return;
        }
        if !is_success {
            if error_status != OPERATION_CANCELED {
                sh.set_status(&format!("⚠ 加载失败：{}", load_error_text(error_status)));
            }
            return;
        }
        let (url, title) = (tab.url.borrow().clone(), tab.title.borrow().clone());
        sh.record(&url, &title);
        // 页面加载完：这次导航还没取到图标的话再来一回（DOM 就绪那回见 on_dom_ready；
        // 取没取过由图标引擎记着）
        let wv = tab.webview.borrow();
        if let Some(wv) = wv.as_ref() {
            crate::favicon::load(&tab, wv);
        }
    });
    window::chrome_changed();
}

/// 页面的 DOM 就绪：头部的 <link rel=icon> 已经在了，声明的图标这时候就能取，不用等整页加载完
pub fn on_dom_ready(tab_id: u64) {
    with_tab_shell(tab_id, |sh| {
        let Some(tab) = sh.tab_by_id(tab_id) else { return };
        let wv = tab.webview.borrow();
        if let Some(wv) = wv.as_ref() {
            crate::favicon::load_declared(&tab, wv);
        }
    });
}

/// 导航失败的原因（WebView2 的错误码）→ 一句人话
fn load_error_text(status: i32) -> &'static str {
    match status {
        1 => "证书上的名称不正确",
        2 => "证书已过期",
        3 => "证书有错误",
        4 => "证书已被吊销",
        5 => "证书无效",
        6 => "服务器无法访问",
        7 => "连接超时",
        9 => "连接被中止",
        10 => "连接被重置",
        11 => "网络已断开",
        12 => "连不上服务器",
        13 => "找不到服务器",
        15 => "重定向失败",
        17 => "需要登录",
        18 => "代理要验证",
        _ => "未知错误",
    }
}

/// 新窗口请求（target=_blank、window.open）：先同步留出一个标签。页面引擎由 webview.rs 建，
/// 建好、接好线再交给浏览器去导航，最后由 finish_new_tab 接进这个标签
pub fn reserve_new_tab(uri: &str, _is_user_initiated: bool) -> Option<(u64, bool)> {
    // 新窗口请求发生在哪个窗口，当前上下文就是哪个窗口（由窗口过程先设置）
    with_shell(|sh| {
        let private = sh.in_private();
        let tab = Rc::new(Tab::new(uri.to_string()));
        // 网页自己弹出来的：它有权要求关掉（window.close）
        tab.opened_by_page.set(true);
        tab.inject_cosmetic.set(true);
        // 这个标签由浏览器自己导航，不留排队的加载
        *tab.queued_url.borrow_mut() = None;
        sh.tabs.borrow_mut().push(tab.clone());
        // 这里不另建页面引擎：webview.rs 建好、接好线交给浏览器去导航，finish_new_tab 再把它接进标签
        window::chrome_changed();
        (tab.id, private)
    })
}

/// 新窗口的 WebView2 建好了，窗口交还给浏览器之前：浏览器标识、广告过滤先定好（导航马上开始）
pub fn prepare_new_webview(new_id: Option<u64>, uri: &str, wv: &WebView) {
    wv.sync_adblock();
    let Some(id) = new_id else { return };
    with_tab_shell(id, |sh| {
        let Some(tab) = sh.tab_by_id(id) else { return };
        let ua = sh.user_agent_for(uri);
        wv.set_user_agent(ua.as_deref());
        *tab.user_agent.borrow_mut() = ua;
        // 它的第一个文档赶不上注册（见 webview::open_popup）：先记下要用的恢复脚本，提交后补
        sh.target_restore(&tab, uri);
    });
}

/// 新窗口请求处理完：标签接上建好的页面引擎。建不出来就把预留的标签撤掉
pub fn finish_new_tab(new_id: Option<u64>, made: Option<WebView>) {
    let Some(id) = new_id else { return };
    let Some(wv) = made else {
        with_tab_shell(id, |sh| sh.close_tab_by_id(id));
        return;
    };
    with_tab_shell(id, |sh| {
        let Some(tab) = sh.tab_by_id(id) else {
            webview::close_later(wv);
            return;
        };
        sh.adopt(&tab, wv);
        tab.loading.set(true);
        // 第一个标签，或者设置了自动切换：切过去；否则留在后台
        let idx = sh.tabs.borrow().iter().position(|t| t.id == id).unwrap_or(0);
        let switch = idx == 0 || sh.prefs.borrow().auto_switch_new_tab;
        if switch {
            sh.switch_tab(idx);
        } else {
            sh.layout_webviews();
        }
        window::chrome_changed();
    });
    webview::drain_close_queue();
}

/// 网页进出全屏（Fullscreen API）：当前标签的话，界面收起来让页面占满窗口
pub fn on_fullscreen_changed(tab_id: u64, contains: bool) {
    with_tab_shell(tab_id, |sh| {
        let Some(tab) = sh.tab_by_id(tab_id) else { return };
        tab.fullscreen.set(contains);
        if sh.is_current(&tab) {
            sh.layout_webviews();
            window::content_changed();
        }
    });
}

pub fn on_process_failed(tab_id: u64, kind: i32) {
    const RENDER_PROCESS_EXITED: i32 = 1;
    if kind != RENDER_PROCESS_EXITED {
        eprintln!("[webview] 标签 {tab_id} 的进程失败（类型 {kind}）");
        return;
    }
    // 页面渲染进程退出后 WebView2 不会自己重载：当前标签刷新一次
    with_tab_shell(tab_id, |sh| {
        if sh.tab_by_id(tab_id).is_some_and(|t| sh.is_current(&t)) {
            post(Action::Reload);
        }
    });
}

/// 页面有焦点时的组合键（Ctrl+T/W/L、F5、F11 这些由壳处理，不交给网页）。
/// 按下和抬起都标成已处理：抬起那一下也不该漏进新页面
pub fn on_accelerator(tab_id: u64, kind: i32, vk: u32, handled: &mut bool) {
    const KEY_DOWN: i32 = 0;
    const SYSTEM_KEY_DOWN: i32 = 2;
    with_tab_shell(tab_id, |sh| {
        // 只管这个窗口当前标签的按键
        if !sh.tab_by_id(tab_id).is_some_and(|t| sh.is_current(&t)) {
            return;
        }
        if let Some((action, arg)) = window::shortcut(vk as i32) {
            if kind == KEY_DOWN || kind == SYSTEM_KEY_DOWN {
                post_arg(action, arg);
            }
            *handled = true;
        }
    });
}

/// 在页面里按 Tab 走到头 / 倒退到头：焦点交回地址栏
pub fn on_move_focus_requested(tab_id: u64, _next: bool) {
    with_tab_shell(tab_id, |_| window::focus_address());
}

/// 网页要求关掉自己所在的窗口：页面调用 window.close()，或者一个还没提交过页面的窗口第一次导航就变成了下载。
/// 和浏览器的规矩一样，只有网页自己弹出来的标签才听它的——用户自己建的标签，网页没权关
/// （那种标签下载完把起始页放回去就行，见 [`Shell::on_download_navigation`]）。关标签要投递出去做，不在回调里关
pub fn on_window_close_requested(tab_id: u64) {
    with_tab_shell(tab_id, |sh| {
        if sh.tab_by_id(tab_id).is_some_and(|t| t.opened_by_page.get()) {
            post_arg(Action::CloseTab, tab_id as i64);
        }
    });
}

/// WebView2 要发一个请求：广告过滤拦不拦（过滤器开着才会被问到）。
/// 所在的页面取主框架正在去的那个地址——页面的资源在导航结束前就开始发了；主文档自己那次请求
/// 页面就是它自己（导航开始时记下的正是它），第一方、域名限定都按它算
pub fn on_resource_requested(tab_id: u64, uri: &str, context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> bool {
    with_tab_shell(tab_id, |sh| {
        let kind = crate::adblock::Kind::from_context(context);
        let tab = sh.tab_by_id(tab_id)?;
        let current = tab.url.borrow().starts_with("http").then(|| tab.url.borrow().clone());
        let page = tab.pending_url.borrow().clone().or(current);
        let blocked = crate::adblock::should_block(uri, page.as_deref(), kind);
        // 主文档被 $document 规则拦下：随后的「导航失败」不报成加载错误，报一句是规则拦的
        if blocked && kind == crate::adblock::Kind::Document && page.as_deref() == Some(uri) {
            tab.blocked_page.set(true);
        }
        Some(blocked)
    })
    .flatten()
    .unwrap_or(false)
}

// ---- 轮询 / 历史记录 ----

/// 定时轮询（0.3 秒）：标题、前进后退，补写历史的标题；下载的进度和状态；网站图标的结果；Cookie 备份；
/// localStorage 快照（每 3 秒一轮）；状态面板的采样（可见时 2 秒一次，关着时 10 秒一次）。
/// 下载列表变了要重画工具栏上的下载按钮（有进度环）
pub fn poll() {
    webview::drain_close_queue();
    with_shell(|sh| sh.poll());
    crate::favicon::poll();
    crate::cookies::poll();
    crate::localstore::poll();
    crate::stats::tick();
    if crate::downloads::poll() {
        window::chrome_changed();
    }
}

/// WebView2 要开始一个下载（webview.rs 的 DownloadStarting 回调，带着发起它的标签）。
/// 它自带的下载界面不要：进度和按钮都画在壳的抽屉里
pub fn on_download_starting(tab_id: u64, args: &ICoreWebView2DownloadStartingEventArgs) -> windows::core::Result<()> {
    with_tab_shell(tab_id, |sh| {
        // 先接下来说明自带的界面不弹；之后处理不下去（问不出下载对象之类）就取消这次下载，
        // 不能让它按系统的默认做法悄悄下到「下载」文件夹里
        unsafe { args.SetHandled(true)? };
        let mut raw = PWSTR::null();
        let uri = unsafe { args.DownloadOperation()?.Uri(&mut raw) }
            .map(|_| webview2_com::take_pwstr(raw))
            .unwrap_or_default();
        // 这次下载要是这个标签的主框架导航变来的，那次导航不会再报「结束」（WebView2 就是这样）：标签的状态由这边收
        let navigated = sh.tab_by_id(tab_id).filter(|tab| tab.navigating_to(&uri)).is_some_and(|tab| sh.on_download_navigation(&tab));
        if navigated {
            window::chrome_changed();
        }
        let result = crate::downloads::on_starting(args);
        if result.is_err() {
            unsafe {
                let _ = args.SetCancel(true);
            }
        }
        result
    })
    .unwrap_or(Ok(()))
}

impl Shell {
    /// 这个标签的主框架导航变成了下载：不再转圈，地址栏显示还留着的那一页。
    /// 标签里本来就没有页面（刚建出来第一次导航就是下载）的，把起始页放回去。
    /// WebView2 会为这种标签报一次「请求关闭窗口」（那一帧还没提交过页面）——不理它，见 [`on_window_close_requested`]
    fn on_download_navigation(&self, tab: &Tab) -> bool {
        tab.loading.set(false);
        *tab.pending_url.borrow_mut() = None;
        let source = tab.webview.borrow().as_ref().map(WebView::source).unwrap_or_default();
        let blank = source.is_empty() || source == "about:blank" || source.starts_with("data:");
        *tab.url.borrow_mut() = if blank { START_URL.to_string() } else { shown_url(&source) };
        self.sync_address(tab);
        if blank {
            // 不在 WebView2 的回调里导航：投递出去做
            post_arg(Action::ShowStartPage, tab.id as i64);
        }
        true
    }

    /// 标签里没有页面可显示：把起始页放回去
    fn show_start_page(&self, id: u64) {
        if let Some(tab) = self.tab_by_id(id) {
            self.load_in(&tab, START_URL);
        }
        window::chrome_changed();
    }

    fn poll(&self) {
        // 后台标签的标题也会变（比如后台页面加载完）：所有标签都读
        let tabs: Vec<Rc<Tab>> = self.tabs.borrow().clone();
        for tab in &tabs {
            let wv = tab.webview.borrow();
            let Some(wv) = wv.as_ref() else { continue };
            let title = wv.title();
            if title != *tab.title.borrow() {
                *tab.title.borrow_mut() = title;
                self.sync_title(tab);
                window::chrome_changed();
            }
            let (back, forward) = (wv.can_go_back(), wv.can_go_forward());
            if back != tab.can_go_back.get() || forward != tab.can_go_forward.get() {
                tab.can_go_back.set(back);
                tab.can_go_forward.set(forward);
                window::chrome_changed();
            }
        }
        // 标题晚于导航完成才到：把历史里刚记的那一条的标题补上（History 自带 60 秒去重）
        if let Some(tab) = self.current_tab() {
            if !tab.loading.get() {
                let url = tab.url.borrow().clone();
                if self.last_recorded.borrow().0 == url {
                    let title = tab.title.borrow().clone();
                    self.record(&url, &title);
                }
            }
        }
        // 后台标签休眠（长时间没看、或者内存紧张）
        self.maybe_suspend_inactive();
    }

    /// 后台标签休眠检查（由 0.3 秒轮询调用）：规则和 macOS 版共用（见 `lite_core::tab_sleep::plan`）。
    /// 非当前、超过设定时间（设置里 5 分钟～24 小时，或永不休眠）没看、且不在播放音视频的标签，
    /// 关掉它的页面释放内存；切回时重新加载。内存紧张时不等到时间：系统内存有压力（10 秒），
    /// 或者页面进程的占用超过预算（60 秒），先休眠最久没看的那个
    fn maybe_suspend_inactive(&self) {
        let minutes = self.prefs.borrow().tab_sleep_minutes;
        if minutes <= 0 {
            return;
        }
        // 降频到 5 秒：休眠的粒度是 10 秒 / 60 秒 / 几分钟，没必要每 0.3 秒去问一遍进程内存。
        // 时刻记在这个窗口的壳上：多窗口时各查各的，谁先查过都不会把别人的这一轮挡掉
        let now = Instant::now();
        if let Some(last) = self.last_sleep_check.get() {
            if now.duration_since(last) < lite_core::tab_sleep::CHECK_INTERVAL {
                return;
            }
        }
        self.last_sleep_check.set(Some(now));
        let current = self.current.get();
        let pressure = crate::stats::memory_pressure_level();
        // 页面进程的占用超过物理内存的四分之一就算超预算（下限 512 MB，上限 8 GB）
        let budget = (crate::win::total_memory_mb() * 1_048_576 / 4).clamp(512 * 1024 * 1024, 8 * 1024 * 1024 * 1024);
        let over_budget = crate::stats::page_memory_total() > budget;
        let tabs = self.tabs.borrow();
        let status: Vec<lite_core::tab_sleep::TabStatus> = tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| lite_core::tab_sleep::TabStatus {
                current: i == current,
                suspended: tab.suspended.get(),
                loading: tab.loading.get(),
                idle: now.saturating_duration_since(tab.last_active.get()),
            })
            .collect();
        let plan = lite_core::tab_sleep::plan(minutes, pressure, over_budget, &status, |i| {
            tabs[i].webview.borrow().as_ref().is_some_and(WebView::is_playing_audio)
        });
        for i in plan.defer {
            // 正在播放：顺延，等播放结束再考虑
            tabs[i].last_active.set(now);
        }
        if let Some(i) = plan.suspend {
            let tab = tabs[i].clone();
            drop(tabs);
            self.suspend_tab(&tab);
        }
    }

    /// 休眠标签：关掉它的页面、释放内存（标题和地址留着，切回时重新加载）
    fn suspend_tab(&self, tab: &Tab) {
        let wv = tab.webview.borrow_mut().take();
        let Some(wv) = wv else { return };
        wv.stop();
        drop(wv);
        tab.suspended.set(true);
        tab.loading.set(false);
        *tab.pending_url.borrow_mut() = None;
        window::chrome_changed();
    }

    /// 恢复休眠的标签：重建页面引擎（建好后由 on_webview_attached 按原地址重新加载）
    fn restore_tab(&self, tab: &Rc<Tab>) {
        if !tab.suspended.replace(false) {
            return;
        }
        tab.loading.set(true);
        let url = tab.url.borrow().clone();
        *tab.queued_url.borrow_mut() = Some(if url.is_empty() { START_URL.to_string() } else { url });
        self.attach(tab);
        self.set_status("↻ 标签已从休眠中恢复");
    }

    /// 记进历史（加密存 SQLite）。开关、内部页、历史黑名单由 lite-core 统一判定；
    /// 地址和标题都没变的那条不重复写
    fn record(&self, url: &str, title: &str) {
        if !self.prefs.borrow().should_record_history(url) {
            return;
        }
        {
            let mut last = self.last_recorded.borrow_mut();
            if last.0 == url && last.1 == title {
                return;
            }
            *last = (url.to_string(), title.to_string());
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some(h) = self.history.borrow().as_ref() {
            h.add(url, title, ts);
        }
    }
}

// ---- 给绘制用的快照 ----

/// 画标签栏要的：各标签的标题、当前下标
pub fn tab_titles() -> (Vec<String>, usize) {
    let (titles, _, current) = tab_views();
    (titles, current)
}

/// 各标签的标题、图标和当前标签的下标（画标签栏用）。
/// 图标对象多留一份引用：绘制期间标签换了图标也不影响
pub fn tab_views() -> (Vec<String>, Vec<Option<Rc<crate::favicon::Icon>>>, usize) {
    with_shell(|sh| {
        let tabs = sh.tabs.borrow();
        let views: Vec<_> = tabs
            .iter()
            .map(|tab| (tab.title.borrow().clone(), tab.favicon.borrow().clone()))
            .collect();
        let (titles, icons): (Vec<_>, Vec<_>) = views.into_iter().unzip();
        (titles, icons, sh.current.get())
    })
    .unwrap_or_default()
}

pub fn tab_count() -> usize {
    with_shell(|sh| sh.tabs.borrow().len()).unwrap_or(0)
}

/// 当前标签的网页是否处在全屏（界面要收起来）
pub fn page_fullscreen() -> bool {
    with_shell(|sh| sh.page_fullscreen.get()).unwrap_or(false)
}

/// 画工具栏要的状态
pub struct ToolState {
    pub can_back: bool,
    pub can_forward: bool,
    pub loading: bool,
    pub starred: bool,
}

pub fn tool_state() -> ToolState {
    with_shell(|sh| {
        let Some(tab) = sh.current_tab() else {
            return ToolState { can_back: false, can_forward: false, loading: false, starred: false };
        };
        let starred = sh.bookmarks.contains(&tab.url.borrow());
        ToolState {
            can_back: tab.can_go_back.get(),
            can_forward: tab.can_go_forward.get(),
            loading: tab.loading.get(),
            starred,
        }
    })
    .unwrap_or(ToolState { can_back: false, can_forward: false, loading: false, starred: false })
}

/// 页面还没显示出来时，内容区写点什么：引擎起不来是说明，刚启动是「正在启动」。None = 什么都不写
pub fn content_message() -> Option<String> {
    with_shell(|sh| {
        if sh.engine_failed.get() {
            return Some(
                "页面引擎没能启动。请确认系统里装着 WebView2 运行时（Windows 11 自带；\
                 Windows 10 上可从微软官网安装「Evergreen WebView2 Runtime」）。"
                    .to_string(),
            );
        }
        let tabs = sh.tabs.borrow();
        let waiting = !tabs.is_empty() && tabs.iter().all(|t| t.webview.borrow().is_none());
        waiting.then(|| "正在启动页面引擎…".to_string())
    })
    .flatten()
}

// ---- 右侧抽屉 / 状态提示 ----

impl Shell {
    /// 抽屉开着并且钉住了：页面内容区让出它的宽度
    fn docked(&self) -> bool {
        self.drawer.get().is_some() && self.drawer_pinned.get()
    }

    /// 某个抽屉在设置里存的宽度
    fn saved_drawer_width(&self, kind: Drawer) -> f32 {
        let p = self.prefs.borrow();
        let width = match kind {
            Drawer::Downloads => p.drawer_downloads_w,
            Drawer::Bookmarks => p.drawer_bookmarks_w,
            Drawer::History => p.drawer_history_w,
            Drawer::Settings => p.drawer_settings_w,
            Drawer::Stats => p.drawer_stats_w,
        };
        width as f32
    }

    /// 某个抽屉此刻的宽度（逻辑像素）：窗口比它还窄时收到窗口宽
    pub fn drawer_width(&self, kind: Drawer) -> f32 {
        let (w, _) = crate::win::client_size(self.hwnd);
        self.saved_drawer_width(kind).min(Scale::for_window(self.hwnd).logical(w))
    }

    /// 开 / 关一个抽屉：开着的再点一次是关，换一个开就替换。
    /// 先动浮层再动页面：浮层缩下去的地方由主窗口当场补干净（见 overlay 的 uncover），页面的子窗口随后长过来。
    /// 反过来的话那块地方已经归了页面的子窗口，主窗口补不到，留着一帧抽屉的旧像素
    pub fn toggle_drawer(&self, kind: Drawer) {
        let next = if self.drawer.get() == Some(kind) { None } else { Some(kind) };
        self.drawer.set(next);
        window::overlay_changed();
        self.layout_webviews();
    }

    /// 改抽屉的宽度（内存里，松开鼠标再写盘）并重排浮层。页面不在这里动：抽屉变窄时浮层让出来的地方
    /// 先要补干净、抽屉先要按新宽度画出来，页面才长过来（见 overlay 的拖宽收尾和 toggle_drawer）。
    /// 要页面跟着让位接着调 [`Shell::fit_page_to_drawer`]
    fn set_drawer_width_live(&self, kind: Drawer, width: f32) {
        let (w, _) = crate::win::client_size(self.hwnd);
        let width = clamped_drawer_width(kind, width, Scale::for_window(self.hwnd).logical(w));
        {
            let mut p = self.prefs.borrow_mut();
            match kind {
                Drawer::Downloads => p.drawer_downloads_w = width,
                Drawer::Bookmarks => p.drawer_bookmarks_w = width,
                Drawer::History => p.drawer_history_w = width,
                Drawer::Settings => p.drawer_settings_w = width,
                Drawer::Stats => p.drawer_stats_w = width,
            }
        }
        window::overlay_changed();
    }

    /// 页面内容区按抽屉此刻的宽度让位。固定着才要动（内容区让出抽屉的宽度）；
    /// 浮着的抽屉盖在页面上，全屏时界面上只有页面
    fn fit_page_to_drawer(&self) {
        if self.docked() && !window::fullscreen() {
            self.layout_webviews();
        }
    }

    /// 右下角的状态提示：3 秒后自己消失（窗口过程里有个一次性的定时器负责撤）
    pub fn set_status(&self, msg: &str) {
        let until = Instant::now() + Duration::from_secs(3);
        *self.status.borrow_mut() = Some((msg.to_string(), until));
        window::status_timer();
        window::overlay_changed();
    }

    /// 此刻该显示的提示；过期的不算
    pub fn status_text(&self) -> Option<String> {
        let status = self.status.borrow();
        status.as_ref().filter(|(_, until)| Instant::now() < *until).map(|(msg, _)| msg.clone())
    }

    /// 过了期限的提示撤掉。返回有没有撤掉东西
    pub fn expire_status(&self) -> bool {
        let expired = self.status.borrow().as_ref().is_some_and(|(_, until)| Instant::now() >= *until);
        if expired {
            *self.status.borrow_mut() = None;
        }
        expired
    }
}

/// 此刻开着的抽屉
pub fn visible_drawer() -> Option<Drawer> {
    with_shell(|sh| sh.drawer.get()).flatten()
}

/// 抽屉开着并且钉住了（页面内容区让出右侧）
pub fn drawer_docked() -> bool {
    with_shell(|sh| sh.docked()).unwrap_or(false)
}

pub fn drawer_width(kind: Drawer) -> f32 {
    with_shell(|sh| sh.drawer_width(kind)).unwrap_or(drawer::DEFAULT_W)
}

/// 开 / 关一个抽屉（工具栏按钮、快捷键）
pub fn toggle_drawer(kind: Drawer) {
    with_shell(|sh| sh.toggle_drawer(kind));
    crate::window::chrome_changed();
}

/// 关掉开着的抽屉（抽屉上的 ×）。先动浮层再动页面，道理见 [`Shell::toggle_drawer`]
pub fn hide_drawer() {
    with_shell(|sh| {
        sh.drawer.set(None);
        window::overlay_changed();
        sh.layout_webviews();
    });
}

/// 图钉：固定 / 浮动
pub fn set_drawer_pinned(pinned: bool) {
    with_shell(|sh| {
        sh.drawer_pinned.set(pinned);
        sh.layout_webviews();
    });
    window::overlay_changed();
}

/// 抽屉此刻是否固定着
pub fn drawer_pinned() -> bool {
    with_shell(|sh| sh.drawer_pinned.get()).unwrap_or(false)
}

/// 标题栏上点了「全部清除」：交给开着的那个抽屉的面板
pub fn clear_drawer() {
    with_shell(|sh| {
        if let Some(kind) = sh.drawer.get() {
            kind.panel().clear_all();
        }
    });
}

/// 鼠标按在了页面上：浮着的抽屉收起来，把页面让出来。固定着的不动
pub fn page_clicked() {
    let floating = with_shell(|sh| sh.drawer.get().is_some() && !sh.drawer_pinned.get()).unwrap_or(false);
    if floating {
        hide_drawer();
    }
}

/// 抽屉的宽度收在合理的范围里（逻辑像素，取整）：不窄于这类抽屉的最小宽度，给页面至少留 160。
/// 拖宽时蒙版指到的目标宽度、松手后抽屉多宽，都从这里算
pub fn clamped_drawer_width(kind: Drawer, want: f32, window_width: f32) -> i32 {
    let min = drawer::min_width(kind);
    want.clamp(min, (window_width - 160.0).max(min)).round() as i32
}

/// 开始拖调宽带：记下抽屉和此刻的宽度作为基准
pub fn begin_drawer_resize() -> Option<(Drawer, f32)> {
    with_shell(|sh| sh.drawer.get().map(|kind| (kind, sh.drawer_width(kind)))).flatten()
}

/// 拖宽结束的一步：改抽屉的宽度（内存里），重排浮层，先不动页面。
/// 调用方接着把浮层画出来，再调 [`fit_page_to_drawer`] 让页面长过来——浮层让出来的地方先补干净了，
/// 抽屉也不会露出按旧宽度画的像素。拖动过程中不调这里，只摆蒙版；写盘另见 save_prefs
pub fn resize_drawer_live(kind: Drawer, width: f32) {
    with_shell(|sh| sh.set_drawer_width_live(kind, width));
}

/// 拖宽结束的收尾：页面内容区按抽屉此刻的宽度让位（跟在 resize_drawer_live 和浮层重画之后）
pub fn fit_page_to_drawer() {
    with_shell(|sh| sh.fit_page_to_drawer());
}

/// 改抽屉的宽度并让页面跟着让位，一步做完。不经鼠标的调用用这个（比如自检把抽屉拉宽）
pub fn resize_drawer(kind: Drawer, width: f32) {
    resize_drawer_live(kind, width);
    fit_page_to_drawer();
}

/// 拖完调宽带（或者拖到一半断了）：宽度写进设置
pub fn save_prefs() {
    with_shell(|sh| sh.prefs.borrow().save());
}

/// 右下角的状态提示（3 秒后自己消失）
pub fn set_status(msg: impl Into<String>) {
    let msg = msg.into();
    with_shell(|sh| sh.set_status(&msg));
}

pub fn status() -> Option<String> {
    with_shell(|sh| sh.status_text()).flatten()
}

/// 定时器到点时调用：过了期限的提示撤掉
pub fn expire_status() {
    if with_shell(|sh| sh.expire_status()).unwrap_or(false) {
        window::overlay_changed();
    }
}

// ---- 给窗口用的动作 ----

/// 页面引擎在窗口移动之后要知道（下拉菜单、弹窗才跟得对位置）
pub fn notify_moved() {
    with_shell(|sh| {
        let tabs: Vec<Rc<Tab>> = sh.tabs.borrow().clone();
        for tab in tabs {
            let wv = tab.webview.borrow();
            if let Some(wv) = wv.as_ref() {
                unsafe {
                    let _ = wv.controller.NotifyParentWindowPositionChanged();
                }
            }
        }
    });
}

// ---- 给面板用的动作 ----

impl Shell {
    /// 打开一个外部地址（历史 / 收藏用）：new_tab = false 时在当前标签打开
    pub fn open_url(&self, url: &str, new_tab: bool) {
        // 从收藏 / 历史打开是明确的新导航：上一段没提交的地址不再挡地址同步
        crate::address::end_edit();
        if new_tab {
            self.new_tab(url, true);
        } else if let Some(tab) = self.current_tab() {
            self.load_in(&tab, url);
        }
    }

    /// 清空历史；返回白名单保留的条数（0 = 全清了，或者没有白名单）。
    /// 图标库也是一份「去过哪些站」的记录：不在收藏夹、也不在白名单里的站点一并清掉
    pub fn clear_history(&self) -> usize {
        let rules = lite_core::whitelist::parse(&self.prefs.borrow().clear_whitelist);
        let kept = {
            let slot = self.history.borrow();
            slot.as_ref().map_or(0, |h| h.clear_except(&rules).1)
        };
        crate::favicon::retain_sites(|site| {
            lite_core::whitelist::url_allowed(site, &rules) || self.site_is_bookmarked(site)
        });
        kept
    }

    /// 清空网页数据（「清缓存/Cookie」）：Cookie 按清理白名单逐条留（见 [`crate::cookies::clear_all`]），
    /// `include_cache` 时连磁盘缓存一起清。内存模式下页面缓存本来就只在内存里。
    /// localStorage 的快照和已开标签里的活数据也一起清：清理白名单里的域名不动（见 [`crate::localstore`]）。
    /// 所有页面共用一份配置，找哪个页面的引擎去清都一样
    pub fn clear_site_data(&self, include_cache: bool) {
        crate::cookies::clear_all(|| {});
        if include_cache {
            self.with_current_webview(|wv| wv.clear_cache());
        }
        let rules = lite_core::whitelist::parse(&self.prefs.borrow().clear_whitelist);
        crate::localstore::clear_except(&rules);
        for sh in all_shells() {
            let tabs: Vec<Rc<Tab>> = sh.tabs.borrow().clone();
            for tab in tabs {
                if lite_core::whitelist::url_allowed(&tab.url.borrow(), &rules) {
                    continue;
                }
                if let Some(wv) = tab.webview.borrow().as_ref() {
                    wv.execute_script(crate::localstore::CLEAR_EXPR);
                }
            }
        }
    }
}

/// 从 chevron 的隐藏标签菜单选中：按 macOS 的规则移到最左并切过去，保证它立即可见
pub fn select_overflow_tab(index: usize) {
    with_shell(|sh| {
        sh.move_tab(index, 0);
        sh.switch_tab(0);
    });
}

/// 标签撕离到新窗口：COM 的 WebView 不跨窗口搬，按原地址在新窗口重新加载；标题和图标先带过去
pub fn tear_off_tab(index: usize) -> bool {
    tear_off_tab_impl(index, true)
}

fn tear_off_tab_impl(index: usize, show: bool) -> bool {
    let Some((source, url, title, icon)) = with_shell(|sh| {
        let tabs = sh.tabs.borrow();
        // 单标签拖走只会留下一个空壳；合并到已有窗口是另一动作，不受此限
        if tabs.len() < 2 {
            return None;
        }
        tabs.get(index).map(|tab| (sh.hwnd, tab.url.borrow().clone(), tab.title.borrow().clone(), tab.favicon.borrow().clone()))
    }).flatten() else {
        return false;
    };
    if !window::create(Some(if url.is_empty() { START_URL.to_string() } else { url }), show) {
        return false;
    }
    if let Some(tab) = with_shell(|sh| sh.current_tab()).flatten() {
        *tab.title.borrow_mut() = title;
        *tab.favicon.borrow_mut() = icon;
    }
    window::set_context(source);
    with_shell(|sh| sh.close_tab(index));
    true
}

/// 把一个标签合并到已经存在的另一个窗口：目标窗口按原地址新建并加载，源窗口关闭这个标签
pub fn merge_tab_into(index: usize, target: HWND) -> bool {
    if target.is_invalid() {
        return false;
    }
    let Some((source, url, title, icon)) = with_shell(|sh| {
        sh.tabs.borrow().get(index).map(|tab| (sh.hwnd, tab.url.borrow().clone(), tab.title.borrow().clone(), tab.favicon.borrow().clone()))
    }).flatten() else {
        return false;
    };
    if source == target {
        with_shell(|sh| sh.move_tab(index, 0));
        return true;
    }
    // 拖动期间目标窗可能已关闭；没有目标 Shell 时绝不能关掉源标签
    if !all_shells().iter().any(|sh| sh.hwnd == target) {
        return false;
    }
    window::set_context(target);
    let created = with_shell(|sh| {
        if sh.hwnd != target {
            return false;
        }
        let before = sh.tabs.borrow().len();
        sh.new_tab(&url, true);
        sh.tabs.borrow().len() == before + 1
    }).unwrap_or(false);
    if !created {
        window::set_context(source);
        return false;
    }
    if let Some(tab) = with_shell(|sh| sh.current_tab()).flatten() {
        *tab.title.borrow_mut() = title;
        *tab.favicon.borrow_mut() = icon;
    }
    window::set_context(source);
    with_shell(|sh| sh.close_tab(index));
    true
}

/// 打开一个外部地址（历史 / 收藏用）：new_tab = false 时在当前标签打开
pub fn open_url(url: &str, new_tab: bool) {
    with_shell(|sh| sh.open_url(url, new_tab));
}

/// 缓存模式是不是「磁盘」
pub fn cache_is_disk() -> bool {
    with_shell(|sh| sh.prefs.borrow().cache_backend == "disk").unwrap_or(false)
}

/// 历史抽屉的「合并相同网站」开关：设置里记着的那个
pub fn history_merge_sites() -> bool {
    with_shell(|sh| sh.prefs.borrow().history_merge_sites).unwrap_or(false)
}

/// 改「合并相同网站」开关：记进设置、马上落盘。它不在设置抽屉里，没有「保存」那一步
pub fn set_history_merge_sites(on: bool) {
    with_shell(|sh| sh.prefs.borrow_mut().history_merge_sites = on);
    save_prefs();
}

/// 设置改了、也存了盘（设置抽屉里点了保存，或者拖完了抽屉的宽度）：别的窗口里跟着设置走的东西也换过来。
/// 内存里的设置是所有窗口共用的一份，别的窗口读到的已经是新值；这里补上不会自己变的那几样——
/// 已开标签的浏览器标识、历史库的接法、收藏栏、页面排版。改设置的那个窗口由调用它的那一处自己应用
pub fn prefs_saved() {
    let current = window::window();
    let others: Vec<(HWND, bool)> = all_shells()
        .iter()
        .map(|sh| (sh.hwnd, sh.prefs.borrow().history_enabled))
        .collect();
    for (hwnd, history_on) in others {
        if hwnd == current {
            continue;
        }
        window::set_context(hwnd);
        with_shell(|sh| {
            sh.apply_user_agent_all();
            sh.sync_history_enabled(history_on);
            crate::bookmark_bar::refresh();
            window::content_changed();
        });
    }
    window::set_context(current);
}

/// 设置里的清理白名单（一行，空格隔开的域名）
pub fn clear_whitelist() -> String {
    with_shell(|sh| sh.prefs.borrow().clear_whitelist.clone()).unwrap_or_default()
}

/// 最近的记录（搜索词为空）或搜出来的记录，新的在前。
/// 历史记录关着（或者还没打开库）时是 None
pub fn history_entries(query: &str) -> Option<Vec<Entry>> {
    with_shell(|sh| {
        let slot = sh.history.borrow();
        slot.as_ref().map(|h| if query.trim().is_empty() { h.recent(5000) } else { h.search(query, 5000) })
    })
    .flatten()
}

pub fn remove_history(ids: &[i64]) {
    with_shell(|sh| {
        if let Some(h) = sh.history.borrow().as_ref() {
            h.remove_many(ids);
        }
    });
}

/// 清空历史；返回白名单保留的条数（0 = 全清了，或者没有白名单）
pub fn clear_history() -> usize {
    with_shell(|sh| sh.clear_history()).unwrap_or(0)
}

/// 清空网页数据（见 [`Shell::clear_site_data`]）
pub fn clear_site_data(include_cache: bool) {
    with_shell(|sh| sh.clear_site_data(include_cache));
}

// ---- 收藏夹 ----

impl Shell {
    /// 把当前页加入收藏（已收藏则不动）。返回有没有新增；起始页、内部页收不了
    pub fn add_bookmark_current(&self) -> bool {
        let Some(tab) = self.current_tab() else { return false };
        let (url, title) = (tab.url.borrow().clone(), tab.title.borrow().clone());
        if url.is_empty() || url == START_URL || url.starts_with("data:") {
            return false;
        }
        self.bookmarks.add(&url, &title)
    }

    /// 当前标签是不是刚新建、还没访问过实际网页的空白页
    pub fn current_tab_is_new_page(&self) -> bool {
        self.current_tab().is_some_and(|t| self.is_new_page(&t))
    }

    /// 打开第 idx 条收藏
    pub fn open_bookmark(&self, idx: usize, new_tab: bool) {
        let items = self.bookmarks.all();
        if let Some(b) = items.get(idx) {
            self.open_url(&b.url, new_tab);
        }
    }

    /// 按收藏设置打开：空白新标签优先复用当前标签；其它情况看「新标签打开」开关
    pub fn open_bookmark_by_pref(&self, idx: usize) {
        let new_tab = self.prefs.borrow().new_tab_links && !self.current_tab_is_new_page();
        self.open_bookmark(idx, new_tab);
    }

    /// 「编辑收藏」对话框：改标题和网址。保存不了（网址和别的收藏重复）时提示一句
    pub fn rename_bookmark_dialog(&self, idx: usize) {
        let items = self.bookmarks.all();
        let Some(b) = items.get(idx) else { return };
        let form = crate::dialog::Form {
            title: "编辑收藏",
            text: "可以修改标题和网址",
            fields: vec![("标题", b.title.clone()), ("网址", b.url.clone())],
            ok: "确定",
            cancel: "取消",
        };
        let Some(values) = crate::dialog::form(self.hwnd, &form) else { return };
        let mut url = values.get(1).map_or("", String::as_str).trim().to_string();
        if url.is_empty() {
            url = b.url.clone();
        } else if !url.contains("://") && ["about:", "file:", "data:"].iter().all(|p| !url.starts_with(p)) {
            url = format!("https://{url}");
        }
        let title = values.first().cloned().unwrap_or_default();
        match self.bookmarks.update(&b.url, &url, &title) {
            Ok(()) => bookmarks_changed(),
            Err(msg) => window::alert("编辑收藏", msg),
        }
    }
}

/// 收藏变了（增、删、改、排序）：工具栏的星标和收藏栏跟着更新
pub fn bookmarks_changed() {
    window::chrome_changed();
    crate::bookmark_bar::refresh();
}

/// 所有收藏，按顺序
pub fn bookmarks() -> Vec<Bookmark> {
    with_shell(|sh| sh.bookmarks.all()).unwrap_or_default()
}

/// 把当前页加入收藏。返回有没有新增
pub fn add_bookmark_current() -> bool {
    with_shell(|sh| {
        let added = sh.add_bookmark_current();
        if added {
            bookmarks_changed();
        }
        added
    })
    .unwrap_or(false)
}

/// 打开第 idx 条收藏（new_tab = false 时在当前标签打开）
pub fn open_bookmark(idx: usize, new_tab: bool) {
    with_shell(|sh| sh.open_bookmark(idx, new_tab));
}

/// 按收藏设置打开第 idx 条收藏（见 [`Shell::open_bookmark_by_pref`]）
pub fn open_bookmark_by_pref(idx: usize) {
    with_shell(|sh| sh.open_bookmark_by_pref(idx));
}

/// 「编辑收藏」对话框（见 [`Shell::rename_bookmark_dialog`]）
pub fn rename_bookmark_dialog(idx: usize) {
    with_shell(|sh| sh.rename_bookmark_dialog(idx));
}

pub fn remove_bookmark(url: &str) {
    with_shell(|sh| {
        if sh.bookmarks.contains(url) {
            sh.bookmarks.remove(url);
            bookmarks_changed();
        }
    });
}

/// 上移 / 下移一位
pub fn move_bookmark(url: &str, up: bool) {
    with_shell(|sh| {
        let moved = if up { sh.bookmarks.move_up(url) } else { sh.bookmarks.move_down(url) };
        if moved {
            bookmarks_changed();
        }
    });
}

pub fn remove_bookmarks(urls: &[String]) {
    with_shell(|sh| {
        sh.bookmarks.remove_many(urls);
        bookmarks_changed();
    });
}

// ---- 给自检程序用的入口（examples/ui_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 当前标签：(地址, 标题, 在加载, 能后退, 能前进, 页面引擎建好了)
    #[derive(Debug, PartialEq)]
    pub struct Current {
        pub url: String,
        pub title: String,
        pub loading: bool,
        pub can_back: bool,
        pub can_forward: bool,
        pub has_webview: bool,
    }

    pub fn current() -> Option<Current> {
        let tab = with_shell(|sh| sh.current_tab())??;
        let current = Current {
            url: tab.url.borrow().clone(),
            title: tab.title.borrow().clone(),
            loading: tab.loading.get(),
            can_back: tab.can_go_back.get(),
            can_forward: tab.can_go_forward.get(),
            has_webview: tab.webview.borrow().is_some(),
        };
        Some(current)
    }

    /// 所有标签的地址，按显示顺序
    pub fn tab_urls() -> Vec<String> {
        with_shell(|sh| sh.tabs.borrow().iter().map(|t| t.url.borrow().clone()).collect()).unwrap_or_default()
    }

    pub fn tab_count() -> usize {
        super::tab_count()
    }

    /// 当前标签的下标
    pub fn current_index() -> usize {
        with_shell(|sh| sh.current.get()).unwrap_or(0)
    }

    /// 在当前标签的页面里跑一段脚本
    pub fn execute(script: &str) {
        with_shell(|sh| sh.with_current_webview(|wv| wv.execute_script(script)));
    }

    /// 广告过滤的请求过滤器挂在当前标签上
    pub fn adblock_on() -> bool {
        with_shell(|sh| sh.current_tab())
            .flatten()
            .and_then(|tab| tab.webview.borrow().as_ref().map(WebView::adblock_on))
            .unwrap_or(false)
    }

    /// 此刻开着的抽屉
    pub fn drawer() -> Option<Drawer> {
        visible_drawer()
    }

    /// 抽屉固定着（页面内容区让出右侧）
    pub fn drawer_pinned() -> bool {
        with_shell(|sh| sh.drawer_pinned.get()).unwrap_or(false)
    }

    /// 抽屉此刻的宽度（逻辑像素）
    pub fn drawer_width(kind: Drawer) -> f32 {
        with_shell(|sh| sh.drawer_width(kind)).unwrap_or(0.0)
    }

    /// 页面内容区的右边缘（设备像素，相对窗口客户区）：抽屉固定时让出抽屉的宽度
    pub fn content_right() -> i32 {
        with_shell(|sh| sh.content_rect().right).unwrap_or(0)
    }

    /// 当前标签的页面在窗口里的位置和大小（设备像素）：没有页面时是 None
    pub fn webview_bounds() -> Option<RECT> {
        let tab = with_shell(|sh| sh.current_tab()).flatten()?;
        let wv = tab.webview.borrow();
        let wv = wv.as_ref()?;
        let mut bounds = RECT::default();
        unsafe {
            wv.controller.Bounds(&mut bounds).ok()?;
        }
        Some(bounds)
    }

    /// 此刻的设置的拷贝
    pub fn prefs() -> Prefs {
        with_shell(|sh| sh.prefs.borrow().clone()).unwrap_or_default()
    }

    /// 改一项设置（测试用）
    pub fn set_pref(f: impl FnOnce(&mut Prefs)) {
        with_shell(|sh| f(&mut sh.prefs.borrow_mut()));
    }

    /// 这次启动交给页面引擎的数据目录（还没起引擎是空的）
    pub fn engine_data_dir() -> PathBuf {
        ENGINE_LAUNCH.with_borrow(|launch| launch.as_ref().map(|(dir, _)| dir.clone())).unwrap_or_default()
    }

    /// 直接往历史库里写一条（测试用）
    pub fn add_history(url: &str, title: &str, ts: i64) {
        with_shell(|sh| {
            if let Some(h) = sh.history.borrow().as_ref() {
                h.add(url, title, ts);
            }
        });
    }

    /// 历史库里的条数
    pub fn history_count() -> usize {
        with_shell(|sh| sh.history.borrow().as_ref().map_or(0, |h| h.count())).unwrap_or(0)
    }

    /// 多窗口自检：不上屏地撕离 / 合并（生产入口 tear_off_tab / merge_tab_into 的同一实现）
    pub fn tear_off_tab(index: usize) -> bool {
        tear_off_tab_impl(index, false)
    }

    pub fn merge_tab_into(index: usize, target: HWND) -> bool {
        crate::shell::merge_tab_into(index, target)
    }

    pub fn window_count() -> usize {
        all_shells().len()
    }

    /// 最近一次主框架导航结束时的结果：(成功没有, WebView2 的错误码)
    pub fn last_navigation() -> (bool, i32) {
        LAST_NAVIGATION.with(Cell::get)
    }

    /// 直接加一条收藏（测试用）。返回有没有新增
    pub fn add_bookmark(url: &str, title: &str) -> bool {
        let added = with_shell(|sh| sh.bookmarks.add(url, title)).unwrap_or(false);
        if added {
            super::bookmarks_changed();
        }
        added
    }

    /// 清空收藏（测试用）
    pub fn clear_bookmarks() {
        with_shell(|sh| {
            let urls: Vec<String> = sh.bookmarks.all().into_iter().map(|b| b.url).collect();
            sh.bookmarks.remove_many(&urls);
        });
        super::bookmarks_changed();
    }

    /// 当前标签图标的来源（声明地址或 /favicon.ico）；还没有图标是空串
    pub fn tab_icon_url() -> String {
        with_shell(|sh| sh.current_tab().map(|tab| tab.favicon_url.borrow().clone()))
            .flatten()
            .unwrap_or_default()
    }

    /// 当前标签的图标（32×32 的 PNG 字节）；还没有是 None
    pub fn tab_icon_png() -> Option<Vec<u8>> {
        with_shell(|sh| sh.current_tab()?.favicon.borrow().as_ref().map(|icon| icon.png().to_vec())).flatten()
    }

    /// (当前标签有没有图标, 它的图标请求是否在途)
    pub fn tab_icon() -> (bool, bool) {
        with_shell(|sh| {
            sh.current_tab()
                .map(|tab| (tab.favicon.borrow().is_some(), tab.favicon_loading.get()))
        })
        .flatten()
        .unwrap_or((false, false))
    }

    /// 开关「记录浏览历史」：和设置里那一项走同一条路（关掉时顺带清理图标库）
    pub fn set_history_enabled(on: bool) {
        with_shell(|sh| {
            sh.prefs.borrow_mut().history_enabled = on;
            sh.set_history_enabled(on);
        });
    }

    /// 把某个标签「最后一次被看到」的时刻拨到过去（试后台标签休眠用）
    pub fn age_tab(index: usize, secs: u64) {
        let when = Instant::now().checked_sub(Duration::from_secs(secs));
        with_shell(|sh| {
            if let (Some(tab), Some(when)) = (sh.tabs.borrow().get(index).cloned(), when) {
                tab.last_active.set(when);
            }
        });
    }

    /// 让第 `index` 个标签立刻休眠，当前标签也行（正常运行时只有后台标签会被自动休眠）。
    /// 返回它之前是不是醒着的
    pub fn suspend_tab(index: usize) -> bool {
        with_shell(|sh| {
            let Some(tab) = sh.tabs.borrow().get(index).cloned() else { return false };
            if tab.suspended.get() {
                return false;
            }
            sh.suspend_tab(&tab);
            true
        })
        .unwrap_or(false)
    }

    /// 某个标签：(休眠了没有, 有没有页面引擎, 在加载, 地址, 标题)。没有这个标签是 None
    pub fn tab_state(index: usize) -> Option<(bool, bool, bool, String, String)> {
        let tab = with_shell(|sh| sh.tabs.borrow().get(index).cloned())??;
        let state = (
            tab.suspended.get(),
            tab.webview.borrow().is_some(),
            tab.loading.get(),
            tab.url.borrow().clone(),
            tab.title.borrow().clone(),
        );
        Some(state)
    }

    /// 当前标签下拉到第几个（切标签用）
    pub fn switch_tab(index: usize) {
        with_shell(|sh| sh.switch_tab(index));
    }

    /// 某个标签的页面此刻在不在出声（休眠判断的依据之一）。没有页面引擎是 false
    pub fn playing_audio(index: usize) -> bool {
        let tab = with_shell(|sh| sh.tabs.borrow().get(index).cloned()).flatten();
        tab.and_then(|tab| tab.webview.borrow().as_ref().map(WebView::is_playing_audio)).unwrap_or(false)
    }

    /// 把所有标签的页面引擎静音 / 取消静音（自检里试「正在出声的标签不休眠」时不发出声音）
    pub fn mute_all(muted: bool) {
        for sh in all_shells() {
            for tab in sh.tabs.borrow().iter() {
                if let Some(wv) = tab.webview.borrow().as_ref() {
                    wv.set_muted(muted);
                }
            }
        }
    }

    /// 在当前标签的页面里 (x, y) 处点一下左键（CSS 像素）：走调试协议，页面认这是用户点的
    pub fn click_page(x: f32, y: f32) {
        with_shell(|sh| {
            sh.with_current_webview(|wv| {
                for kind in ["mousePressed", "mouseReleased"] {
                    let params = format!(
                        r#"{{"type":"{kind}","x":{x},"y":{y},"button":"left","clickCount":1}}"#
                    );
                    wv.cdp("Input.dispatchMouseEvent", &params);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawer_width_stays_between_its_minimum_and_room_for_the_page() {
        // 一般情况：照给的来，取整
        assert_eq!(clamped_drawer_width(Drawer::History, 512.4, 1200.0), 512);
        assert_eq!(clamped_drawer_width(Drawer::History, 512.6, 1200.0), 513);
        // 比最小宽度还窄：停在最小宽度（设置抽屉的最小宽度比别的大）
        assert_eq!(clamped_drawer_width(Drawer::History, 100.0, 1200.0), 320);
        assert_eq!(clamped_drawer_width(Drawer::Settings, 100.0, 1200.0), 440);
        // 太宽：给页面留 160
        assert_eq!(clamped_drawer_width(Drawer::History, 5000.0, 1200.0), 1040);
        // 窗口自己都没多宽（窄到留不出 160）：最小宽度优先，不然两个界会颠倒
        assert_eq!(clamped_drawer_width(Drawer::History, 5000.0, 400.0), 320);
    }
}
