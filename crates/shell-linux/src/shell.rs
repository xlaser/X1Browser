//! GTK 壳：Chrome 式布局——标签头（最上）→ 该标签的工具栏（← → ⟳ 地址栏 ⚙）
//! → 页面内容。渲染采用 OSR 离屏模式（CEF on_paint 给帧，cairo 绘制），
//! 鼠标/键盘/滚轮事件由 GTK 转发给 CEF。

use crate::bridge;
use crate::SHELL;
use cef::*;
use gtk::cairo;
use gtk::gdk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// 内置起始页（零网络请求的本地提示页）
pub const START_URL: &str = "about:start";

const SEARCH_BING: &str = "https://cn.bing.com/search?q=";
const SEARCH_BAIDU: &str = "https://www.baidu.com/s?wd=";

/// 用户设置（settings.ini，内容整体加密存储——homepage 也是网址，
/// 不落明文；加密为 XOR+base64 防扫描，非密码学强度）
#[derive(Clone)]
pub struct Prefs {
    /// 打开新标签后是否自动切换过去
    pub auto_switch_new_tab: bool,
    /// 搜索引擎：bing / baidu
    pub search_engine: String,
    /// 主页（新标签打开的页面）
    pub homepage: String,
    /// 标签头最窄宽度（px）
    pub tab_min_width: i32,
    /// 标签头最宽宽度（px）
    pub tab_max_width: i32,
    /// 缓存后端：memory（/dev/shm，隐私模式，重启清空） / disk（保留登录态）
    pub cache_backend: String,
    /// 内存缓存配额（MB），超限触发按站点 LRU 驱逐
    pub cache_quota_mb: u32,
    /// 每次下载前询问保存位置（false = 直接存默认目录）
    pub ask_download_path: bool,
    /// 默认下载目录（未开启询问时使用）
    pub download_dir: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            auto_switch_new_tab: true,
            search_engine: "bing".into(),
            homepage: START_URL.into(),
            tab_min_width: 110,
            tab_max_width: 450,
            cache_backend: "memory".into(),
            cache_quota_mb: 1024,
            ask_download_path: true,
            download_dir: {
                let h = std::env::var("HOME").unwrap_or_else(|_| ".".into());
                let d = format!("{h}/Downloads");
                if std::path::Path::new(&d).is_dir() { d } else { h }
            },
        }
    }
}

impl Prefs {
    fn path() -> std::path::PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let dir = format!("{home}/.config/X1Browser");
        // 旧版目录自动迁移
        let old = format!("{home}/.config/x1-browser");
        if !std::path::Path::new(&dir).exists() && std::path::Path::new(&old).exists() {
            let _ = std::fs::rename(&old, &dir);
        }
        let _ = std::fs::create_dir_all(&dir);
        format!("{dir}/settings.ini").into()
    }
    pub fn load() -> Self {
        let mut p = Prefs::default();
        let Ok(raw) = std::fs::read_to_string(Prefs::path()) else { return p };
        // 新格式 LSET1: 加密体；无前缀 = 旧明文（兼容读取，立即转存加密）
        let plain = if let Some(body) = raw.strip_prefix("LSET1:") {
            crate::bookmarks::decrypt_ini(body).unwrap_or_default()
        } else {
            p.save(); // 明文 → 加密迁移（旧文件含 homepage URL 明文）
            raw
        };
        for line in plain.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "auto_switch_new_tab" => p.auto_switch_new_tab = v.trim() == "true",
                    "search_engine" => p.search_engine = v.trim().to_string(),
                    "homepage" => p.homepage = v.trim().to_string(),
                    "tab_min_width" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if n >= 60 { p.tab_min_width = n; }
                        }
                    }
                    "tab_max_width" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if n >= 160 { p.tab_max_width = n; }
                        }
                    }
                    "cache_backend" => {
                        if v.trim() == "disk" { p.cache_backend = "disk".into(); }
                    }
                    "cache_quota_mb" => {
                        if let Ok(n) = v.trim().parse::<u32>() {
                            if (256..=16384).contains(&n) { p.cache_quota_mb = n; }
                        }
                    }
                    "ask_download_path" => {
                        p.ask_download_path = v.trim() != "false"
                    }
                    "download_dir" => {
                        let d = v.trim().to_string();
                        if !d.is_empty() && std::path::Path::new(&d).is_dir() {
                            p.download_dir = d;
                        }
                    }
                    _ => {}
                }
            }
        }
        // 保证 min < max
        if p.tab_min_width >= p.tab_max_width {
            p.tab_min_width = (p.tab_max_width * 7 / 10).max(60);
        }
        p
    }
    fn save(&self) {
        let plain = format!(
            "auto_switch_new_tab={}\nsearch_engine={}\nhomepage={}\ntab_min_width={}\ntab_max_width={}\ncache_backend={}\ncache_quota_mb={}\nask_download_path={}\ndownload_dir={}\n",
            self.auto_switch_new_tab, self.search_engine, self.homepage,
            self.tab_min_width, self.tab_max_width, self.cache_backend, self.cache_quota_mb,
            self.ask_download_path, self.download_dir
        );
        let enc = format!("LSET1:{}", crate::bookmarks::encrypt_ini(&plain));
        let _ = std::fs::write(Prefs::path(), enc);
    }
    fn search_prefix(&self) -> &'static str {
        if self.search_engine == "baidu" {
            SEARCH_BAIDU
        } else {
            SEARCH_BING
        }
    }
}

pub struct Tab {
    /// CEF browser identifier()；-1 表示尚未创建完成
    pub bid: Cell<i64>,
    pub browser: RefCell<Option<Browser>>,
    /// 标签头标题
    pub label: gtk::Label,
    pub title: RefCell<String>,
    /// 页面内容宿主
    pub host: gtk::DrawingArea,
    pub url: RefCell<String>,
    /// 本 tab 的来源页 URL（popup 接管时携带，作初始导航的 Referer——
    /// 部分站点如 noi.cn 的下载接口校验 Referer，缺失即"ID传入错误"）
    pub referrer: RefCell<String>,
    /// 需要补 Referer 的目标 URL 列表 (url, referrer)：popup 时登记，
    /// on_before_resource_load 对匹配请求注入（覆盖导航+下载两条管线，
    /// 下载器重发请求时仍带上）。容量 8 防膨胀。
    pub ref_urls: RefCell<std::collections::VecDeque<(String, String)>>,
    pub view: Cell<(i32, i32)>,
    pub frame: RefCell<Option<(Vec<u8>, i32, i32)>>,
    /// browser 是否已创建（防重）
    pub spawned: Cell<bool>,
    /// 该标签的 notebook page 引用（page_num/命中测试/tab label 更新用）
    pub head: RefCell<Option<gtk::Widget>>,
    /// 标签头关闭钮（hover 显示）
    pub close_btn: RefCell<Option<gtk::Button>>,

    // ---- 本标签专属工具栏 ----
    pub entry: gtk::Entry,
    pub back: gtk::Button,
    pub fwd: gtk::Button,
    pub reload: gtk::Button,
    pub progress: gtk::ProgressBar,
    // status Label 已移除：状态提示走右下角浮动通知（Shell::notify）
    /// 收藏/取消收藏当前页（已收藏时 ★ 实心）
    pub star: gtk::Button,
    /// 本标签的收藏夹栏容器（数据共享，变更时全局刷新）
    pub bmbar: gtk::Box,

    // ---- 输入法桥（fcitx → GTK IMContext → CEF IME）----
    /// 每标签独立输入法上下文（commit 文本发给本标签的 browser）
    pub imctx: gtk::IMMulticontext,
    /// 正处于 preedit 组合中（preedit-end 时才需要 cancel）
    pub preediting: Cell<bool>,
    /// 最近一次按下的 GTK 连击计数（1/2/3）：CEF 靠 click_count 区分
    /// 单击/双击（词选择）/三击（段选择）；GDK 的 release 事件无
    /// 双击类型，release 转发时复用此值
    pub click_count: Cell<i32>,
}

pub struct Shell {
    pub window: gtk::Window,
    pub notebook: gtk::Notebook,
    pub tabs: RefCell<Vec<Rc<Tab>>>,
    pub prefs: RefCell<Prefs>,
    /// 收藏夹数据（全标签共享）
    pub bookmarks: Rc<crate::bookmarks::Bookmarks>,
    /// 下载记录（壳层 curl 下载的管理数据；UI 按 id 关联）
    pub downloads: RefCell<Vec<Rc<DownloadRec>>>,
    /// 下载管理列表容器（窗口打开期间存在；进度刷新只重建其内容，
    /// 不再叠新窗——每拍弹新对话框曾致进度显示错乱）
    pub dl_list: RefCell<Option<gtk::ListBox>>,
    /// 右下角浮动通知容器（Overlay 层，notify() 使用）
    pub toast_box: gtk::Box,
    /// 待弹出的右键菜单（CEF 在右键按下时回调构造，GTK 收到右键释放
    /// 事件时才真正弹出——事件流同步，无定时器竞态）
    pub pending_menu: RefCell<Option<PendingMenu>>,
    /// 右键释放已发生但 CEF 的菜单回调还没来（CEF 回调是异步的，
    /// 与 GTK 释放事件的先后不定；回调到达时见此标志立即弹出）
    pub menu_release_seen: Cell<bool>,
    /// "+"伪标签页的 page（tab 流末尾占位；头是 Button，点+ = idle 新建，
    /// 不触发 notebook 切换语义——switch-page 拦截链在本机无稳定形态）
    pub fake_page: RefCell<Option<gtk::Widget>>,
    fullscreen: Cell<bool>,
}

/// 右键菜单弹出的全部要素（构造于 CEF 回调，弹出在 GTK release）
pub struct PendingMenu {
    pub menu: gtk::Menu,
    pub x: i32,
    pub y: i32,
}

/// 一条下载记录（壳层 curl 下载；进度由轮询线程回主线程更新）
pub struct DownloadRec {
    pub id: usize,
    pub url: String,
    pub filename: String,
    pub path: String,
    pub received: Cell<u64>,
    pub total: Cell<u64>, // 0 = 未知大小
    pub done: Cell<bool>,
    pub failed: Cell<bool>,
}

impl DownloadRec {
    pub fn status_text(&self) -> String {
        if self.failed.get() {
            "失败".into()
        } else if self.done.get() {
            "已完成".into()
        } else if self.total.get() > 0 {
            format!("{}%", (self.received.get() as f64 / self.total.get() as f64 * 100.0) as u32)
        } else {
            let mb = self.received.get() as f64 / 1048576.0;
            format!("下载中 {mb:.1}MB")
        }
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn start_page_uri() -> String {
    let html = concat!(
        "<!doctype html><html><head><meta charset='utf-8'><title>新标签页</title><style>",
        "html,body{height:100%;margin:0}body{display:flex;align-items:center;justify-content:center;",
        "background:#fafafa;color:#444;font-family:system-ui,'Noto Sans CJK SC',sans-serif}",
        "div{text-align:center}",
        "h1{font-size:34px;font-weight:600;margin:0 0 22px;color:#2b2f33}",
        "p{color:#666;margin:8px;font-size:15px}",
        "kbd{background:#eee;border:1px solid #d5d5d5;border-bottom-width:2px;border-radius:5px;",
        "padding:2px 8px;font-size:13px;color:#555;margin:0 2px}",
        "</style></head><body><div><h1>X1 Browser</h1>",
        "<p style='font-size:17px;color:#4a4f55'>在上方地址栏输入网址，回车打开</p>",
        "<p style='margin-top:18px'>",
        "<kbd>Ctrl+T</kbd> 新标签&nbsp;&nbsp;<kbd>Ctrl+W</kbd> 关闭&nbsp;&nbsp;",
        "<kbd>Ctrl+L</kbd> 地址栏&nbsp;&nbsp;<kbd>Ctrl+Q</kbd> 退出</p>",
        "</div></body></html>"
    );
    format!("data:text/html;charset=utf-8,{}", url_encode(html))
}

fn looks_like_url(s: &str) -> bool {
    s.contains("://")
        || s.starts_with("localhost")
        || s.starts_with("about:")
        || s.starts_with("data:")
        || (s.contains('.') && !s.contains(' '))
}

fn normalize_input(s: &str, search_prefix: &str) -> String {
    let s = s.trim();
    if s == START_URL {
        return start_page_uri();
    }
    if looks_like_url(s) {
        if s.contains("://") || s.starts_with("about:") || s.starts_with("data:") {
            s.to_string()
        } else if s.starts_with("localhost") {
            format!("http://{s}")
        } else {
            format!("https://{s}")
        }
    } else {
        format!("{search_prefix}{}", url_encode(s))
    }
}

/// 事件 window 与 widget window 的同一性判定（GdkWindow 不是 GObject，
/// wrapper 的 PartialEq 不可靠——实测 tab 栏事件被误判成页面区域，
/// 空白拖窗失效；比较原生指针）
fn same_gdk_window(a: Option<&gdk::Window>, b: Option<&gdk::Window>) -> bool {
    use glib::translate::ToGlibPtr;
    match (a, b) {
        (Some(a), Some(b)) => {
            let pa: *mut gdk::ffi::GdkWindow =
                <gdk::Window as ToGlibPtr<*mut gdk::ffi::GdkWindow>>::to_glib_none(a).0;
            let pb: *mut gdk::ffi::GdkWindow =
                <gdk::Window as ToGlibPtr<*mut gdk::ffi::GdkWindow>>::to_glib_none(b).0;
            pa == pb
        }
        (None, None) => true,
        _ => false,
    }
}

pub fn with_shell<R>(f: impl FnOnce(&Rc<Shell>) -> R) -> Option<R> {
    SHELL.with(|s| s.borrow().as_ref().map(|sh| f(sh)))
}

/// Shell 的弱引用（窗口生命周期信号用）
fn self_ref() -> std::rc::Weak<Shell> {
    SHELL.with(|s| s.borrow().as_ref().map(|sh| Rc::downgrade(sh))).unwrap_or_default()
}

/// 系统打开文件或所在目录（xdg-open；dir=true 时打开目录）
fn xdg_open(path: &str, dir: bool) {
    let target = if dir {
        std::path::Path::new(path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".into())
    } else {
        path.to_string()
    };
    let _ = std::process::Command::new("xdg-open")
        .arg(&target)
        .spawn();
}

thread_local! {
    /// 标签栏空白区按下待拖状态：(press时间, 根坐标x, y, 事件x, y)。
    /// 按下不立即启动 WM move loop——否则双击时 UKUI 的 move loop 会
    /// 再叠一次最大化切换（实测"放大后立即回弹"）；motion 超 3px 才
    /// 用 press 时间戳 + 当前根坐标启动拖窗（真实输入的 pointer grab
    /// 下有效；XTEST 合成事件测不出属已知盲区）
    static PRESS_ARM: RefCell<Option<(u32, f64, f64, f64, f64)>> =
        const { RefCell::new(None) };
}

// ============ GDK → CEF 输入映射 ============

fn keyval_to_vk(kv: u32) -> i32 {
    match kv {
        0xFF08 => 8,  // BackSpace
        0xFF09 => 9,  // Tab
        0xFF0D => 13, // Return
        0xFF1B => 27, // Escape
        0xFFFF => 46, // Delete
        0xFF50 => 36, // Home
        0xFF51 => 37, // Left
        0xFF52 => 38, // Up
        0xFF53 => 39, // Right
        0xFF54 => 40, // Down
        0xFF55 => 33, // PageUp
        0xFF56 => 34, // PageDown
        0xFF57 => 35, // End
        0xFF63 => 45, // Insert
        0xFFB0..=0xFFB9 => kv as i32 - 0xFFB0 + 0x60, // 小键盘 0-9
        0xFFBE..=0xFFC9 => kv as i32 - 0xFFBE + 112,  // F1..F12
        0xFFE1 | 0xFFE2 => 0x10, // Shift
        0xFFE3 | 0xFFE4 => 0x11, // Control
        0xFFE9 | 0xFFEA => 0x12, // Alt
        kv if (0x61..=0x7A).contains(&kv) => kv as i32 - 0x20, // a-z → 大写 VK
        kv if (0x20..=0x7E).contains(&kv) => kv as i32, // 其余可打印 ASCII
        _ => 0,
    }
}

fn state_to_mods(state: gdk::ModifierType) -> u32 {
    let mut m = 0u32;
    if state.contains(gdk::ModifierType::SHIFT_MASK) {
        m |= 1 << 1;
    }
    if state.contains(gdk::ModifierType::CONTROL_MASK) {
        m |= 1 << 2;
    }
    if state.contains(gdk::ModifierType::MOD1_MASK) {
        m |= 1 << 3;
    }
    m
}

/// CEF EVENTFLAG 鼠标按钮位（cef_types.h：LEFT=16 MIDDLE=32 RIGHT=64）
const EVFLAG_LEFT: u32 = 16;
const EVFLAG_MIDDLE: u32 = 32;
const EVFLAG_RIGHT: u32 = 64;

/// 从 GDK 事件状态读按钮掩码（GDK BUTTON1/2/3_MASK 是服务器权威状态，
/// 自同步不残留；手动跟踪会因事件丢失把左键位永远留下，实测 btns=3）
fn button_flags_from_state(state: gdk::ModifierType) -> u32 {
    let mut m = 0u32;
    if state.contains(gdk::ModifierType::BUTTON1_MASK) {
        m |= EVFLAG_LEFT;
    }
    if state.contains(gdk::ModifierType::BUTTON2_MASK) {
        m |= EVFLAG_MIDDLE;
    }
    if state.contains(gdk::ModifierType::BUTTON3_MASK) {
        m |= EVFLAG_RIGHT;
    }
    m
}

impl Shell {
    pub fn create(initial_url: &str) -> Rc<Shell> {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("X1 Browser");
        window.set_default_size(1200, 800);
        // Chrome 式：完全去边框（无 WM 标题栏、无 CSD 阴影白边），
        // 窗口顶部直接是标签卡组。移动靠左上角把手/空白拖动，
        // 窗口控制在右上角 —/□/× 按钮组
        window.set_decorated(false);

        // Chrome 式层级：标签头（notebook 自带，最上）→ 每标签工具栏 → 内容。
        let notebook = gtk::Notebook::new();
        // scrollable=true：标签过多时收缩 + 箭头滚动，绝不撑宽窗口
        //（老版本 UKUI 下折叠成空白是原生 label 时代的问题；现在自定义
        // tab 容器 + USER 级 CSS，实测正常）
        // scrollable 动态：初始 false（tab 少时 action 区紧贴最后 tab，
        // "+" 就在最右 tab 旁，Chrome 式）；tab 增多到快撑宽窗口时由
        // update_tab_layout 切回 true（防撑宽优先）
        notebook.set_scrollable(false);
        notebook.set_hexpand(true);
        notebook.set_vexpand(true);
        notebook.set_show_border(false);
        notebook.set_show_tabs(true); // 单页也显示标签条
        notebook.set_widget_name("mainnb"); // CSS id 选择器锚点
        // 窗口结构：Overlay(notebook, toast 层)——右下角浮动通知叠在
        // 页面内容之上（替代原工具栏旁的 status Label）
        let overlay = gtk::Overlay::new();
        overlay.add(&notebook);
        let toast_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        toast_box.set_halign(gtk::Align::End);
        toast_box.set_valign(gtk::Align::End);
        toast_box.set_margin_bottom(12);
        toast_box.set_margin_end(12);
        toast_box.set_widget_name("toast-box");
        overlay.add_overlay(&toast_box);
        window.add(&overlay);

        // 左上角窗口拖动把手（无标题栏后的移动把手）
        let drag_handle = gtk::Button::with_label("⠿");
        drag_handle.set_relief(gtk::ReliefStyle::None);
        drag_handle.set_tooltip_text(Some("拖动窗口"));
        {
            let w2 = window.clone();
            drag_handle.connect_button_press_event(move |_b, e| {
                if let Some((rx, ry)) = e.root_coords() {
                    w2.begin_move_drag(e.button() as _, rx as i32, ry as i32, e.time());
                }
                glib::Propagation::Stop
            });
        }
        notebook.set_action_widget(&drag_handle, gtk::PackType::Start);
        drag_handle.show_all();

        // tab 左右切换按钮（紧邻"+"伪 tab：End 区首位）。内置滚动箭头
        // 无法移动（GTK 内部绘制），此处自建一对集中放置，免大范围移动
        // 鼠标；点击 = 上一个/下一个标签（环绕，视口自动跟随滚动）
        let prev_btn = gtk::Button::with_label("◀");
        prev_btn.set_relief(gtk::ReliefStyle::None);
        prev_btn.set_tooltip_text(Some("上一个标签"));
        {
            let nb2 = notebook.clone();
            prev_btn.connect_clicked(move |_| {
                let n = nb2.n_pages() as i32 - 1; // 末位是伪"+"，不参与
                if n > 1 {
                    let cur = nb2.current_page().unwrap_or(0) as i32;
                    nb2.set_current_page(Some(((cur + n - 1) % n) as u32));
                }
            });
        }
        let next_btn = gtk::Button::with_label("▶");
        next_btn.set_relief(gtk::ReliefStyle::None);
        next_btn.set_tooltip_text(Some("下一个标签"));
        {
            let nb2 = notebook.clone();
            next_btn.connect_clicked(move |_| {
                let n = nb2.n_pages() as i32 - 1;
                if n > 1 {
                    let cur = nb2.current_page().unwrap_or(0) as i32;
                    nb2.set_current_page(Some(((cur + 1) % n) as u32));
                }
            });
        }
        // 标签列表（标签过多被压缩/排不下时的快速入口）与窗口控制钮。
        // 注：新建"+" = tab 流末尾的伪标签页（见 fake_page），不在此处
        let list_btn = gtk::Button::with_label("▾");
        list_btn.set_relief(gtk::ReliefStyle::None);
        list_btn.set_tooltip_text(Some("所有标签"));
        {
            let nb2 = notebook.clone();
            list_btn.connect_clicked(move |_| {
                with_shell(|sh| {
                    let menu = gtk::Menu::new();
                    for t in sh.clone_tabs() {
                        let title = {
                            let tt = t.title.borrow().clone();
                            if tt.is_empty() { "新标签".to_string() } else { tt.chars().take(24).collect() }
                        };
                        let mi = gtk::CheckMenuItem::with_label(&title);
                        let page = t.head.borrow().clone();
                        let nb3 = nb2.clone();
                        if let Some(p) = page {
                            mi.set_active(nb2.current_page() == nb2.page_num(&p));
                            mi.connect_activate(move |_| {
                                if let Some(idx) = nb3.page_num(&p) {
                                    nb3.set_current_page(Some(idx));
                                }
                            });
                        }
                        menu.append(&mi);
                    }
                    menu.show_all();
                    menu.popup_at_pointer(None);
                });
            });
        }
        let end_actions = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        end_actions.pack_start(&prev_btn, false, false, 0);
        end_actions.pack_start(&next_btn, false, false, 0);
        end_actions.pack_start(&list_btn, false, false, 0);
        // Chrome 式分组：标签列表与窗口控制（— □ ✕）间竖分隔
        let ctl_sep = gtk::Separator::new(gtk::Orientation::Vertical);
        ctl_sep.set_margin_start(4);
        ctl_sep.set_margin_end(4);
        // 窗口控制组（最右）：— 最小化 | □ 最大化/还原 | × 关闭
        let btn_min = gtk::Button::with_label("—");
        btn_min.set_tooltip_text(Some("最小化"));
        let btn_max = gtk::Button::with_label("□");
        btn_max.set_tooltip_text(Some("最大化/还原"));
        let btn_close = gtk::Button::with_label("✕");
        btn_close.set_tooltip_text(Some("关闭"));
        {
            let w2 = window.clone();
            btn_min.connect_clicked(move |_| w2.iconify());
            let w3 = window.clone();
            btn_max.connect_clicked(move |_| {
                if w3.is_maximized() { w3.unmaximize(); } else { w3.maximize(); }
            });
            btn_close.connect_clicked(|_| {
                with_shell(|sh| sh.quit(false));
            });
        }
        end_actions.pack_start(&ctl_sep, false, false, 0);
        end_actions.pack_start(&btn_min, false, false, 0);
        end_actions.pack_start(&btn_max, false, false, 0);
        end_actions.pack_start(&btn_close, false, false, 0);
        notebook.set_action_widget(&end_actions, gtk::PackType::End);
        end_actions.show_all();

        // Chrome 风格整体样式：统一扁平按钮（覆盖 UKUI 的蓝色默认按钮）、
        // 圆角标签、清晰层级
        // 标签宽度上下限来自配置文件（Prefs），运行时拼接 CSS
        let prefs0 = Prefs::load();
        let css = gtk::CssProvider::new();
        let css_text = format!(
            concat!(
                "/* kill CSD shadow/border around window */\n",
                "window.csd, window.ssd, decoration {{ border: none; box-shadow: none;\n",
                "    margin: 0; padding: 0; }}\n",
                "/* flat unified buttons, override theme defaults */\n",
                "button {{ min-width: 34px; min-height: 30px; padding: 2px 9px;\n",
                "     border: none; border-radius: 6px;\n",
                "     background: transparent; box-shadow: none;\n",
                "     background-image: none; outline: none; font-size: 15px;\n",
                "     color: #3c4043; }}\n",
                "button:hover {{ background: #d8dade; }}\n",
                "button:active {{ background: #c6cad0; }}\n",
                "button:disabled {{ opacity: 1.0; color: #b0b4b9; }}\n",
                "/* urlbar */\n",
                "entry {{ border-radius: 15px; border: 1px solid #a8adb3;\n",
                "    padding: 4px 14px; background: #ffffff; }}\n",
                "entry:focus {{ border-color: #4a90d9; }}\n",
                "/* chrome-style tabs：tab 节点全透明（含伪+，无卡片感——否则\n",
                "   伪+会被当成一张关不掉的空标签）；卡片样式挂在真 tab 的\n",
                "   #tab-head 上（可逐 widget 定制），选中态用动态 class */\n",
                "#mainnb header {{ background: #dee1e6; border-bottom: 1px solid #c8ccd0; }}\n",
                "#mainnb tab {{ background: transparent; border: none; box-shadow: none;\n",
                "    border-radius: 0; margin: 3px 1px 0 1px; padding: 0; }}\n",
                "#mainnb tab #tab-head {{ background: #ced2d8; border-radius: 8px 8px 0 0;\n",
                "    margin: 0; padding: 2px 12px; }}\n",
                "#mainnb tab #tab-head.active-tab {{ background: #ffffff; }}\n",
                "#mainnb tab label {{ color: #444; font-size: 13px; }}\n",
                "#mainnb tab:checked label {{ color: #1a73e8; font-weight: bold; }}\n",
                "#mainnb tab button {{ opacity: 0.0; min-width: 18px; min-height: 18px;\n",
                "    padding: 0 2px; font-size: 12px; }}\n",
                "#mainnb tab:hover button {{ opacity: 1.0; }}\n",
                /* 关闭钮 hover：浅蓝底黑图标（近圆），与灰底区分 */
                "#mainnb tab button:hover {{ background: #8ab4f8; color: #202124;\n",
                "    border-radius: 9px; }}\n",
                /* 伪+：常显（tab button 默认 hover 才现，+必须始终可见）*/
                "#mainnb tab button#fake-tab {{ opacity: 1.0; font-size: 16px;\n",
                "    font-weight: bold; color: #5f6368; min-width: 26px; min-height: 22px;\n",
                "    padding: 0 6px; }}\n",
                "#mainnb tab:hover button#fake-tab {{ color: #202124; }}\n",
                "notebook > stack {{ border: none; }}\n",
                "/* bookmark bar（易点：字号/高度放大）*/\n",
                "#bmbar {{ background: #f1f3f4; border-bottom: 1px solid #e0e0e0;\n",
                "    padding: 3px 6px; }}\n",
                "#bmbar button {{ min-width: 24px; min-height: 28px; padding: 0 10px;\n",
                "    font-size: 14px; color: #3c4043; }}\n",
                "#bmbar button:hover {{ background: #dde0e3; }}\n",
                /* 右下角浮动通知 */
                ".toast {{ background: rgba(32,33,36,0.92); color: #ffffff;\n",
                "    border-radius: 8px; padding: 8px 14px; font-size: 13px; }}\n",
                "/* progressbar */\n",
                "progressbar trough {{ min-height: 3px; }}\n",
                "progressbar progress {{ min-height: 3px; background: #4a90d9; }}\n",
            ),
        );
        if let Err(e) = css.load_from_data(css_text.as_bytes()) {
            eprintln!("[css] 解析失败: {e}");
        }
        if std::env::var("LITE_NO_CSS").is_err() {
            gtk::StyleContext::add_provider_for_screen(
                &gtk::gdk::Screen::default().expect("screen"),
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_USER, // 压过 UKUI 主题
            );
        }

        let shell = Rc::new(Shell {
            window,
            notebook,
            tabs: RefCell::new(Vec::new()),
            prefs: RefCell::new(Prefs::load()),
            bookmarks: crate::bookmarks::Bookmarks::new(),
            downloads: RefCell::new(Vec::new()),
            dl_list: RefCell::new(None),
            toast_box,
            pending_menu: RefCell::new(None),
            menu_release_seen: Cell::new(false),
            fake_page: RefCell::new(None),
            fullscreen: Cell::new(false),
        });

        // "+"伪标签页：tab 流末尾占位，头是 Button——Button 有自己的事件
        // 窗口，左键点+ 直接 idle 新建（不进 notebook 切换语义，绕开
        // switch-page 拦截的全部地雷）。关闭标签后的 current 回退由
        // tab_closed 挪回处理。
        {
            let fake_body = gtk::Box::new(gtk::Orientation::Vertical, 0);
            fake_body.set_widget_name("fake-body");
            let plus_btn = gtk::Button::with_label("+");
            plus_btn.set_widget_name("fake-tab");
            plus_btn.set_relief(gtk::ReliefStyle::None);
            plus_btn.set_tooltip_text(Some("新建标签 (Ctrl+T)"));
            plus_btn.connect_clicked(|_| {
                // clicked 在事件链内，new_tab 的 notebook 变更必须 idle 派发
                with_shell(|sh| {
                    let hp = sh.prefs.borrow().homepage.clone();
                    glib::idle_add_local(move || {
                        with_shell(|sh| sh.new_tab(&hp));
                        glib::ControlFlow::Break
                    });
                });
            });
            shell.notebook.append_page(&fake_body, Some(&plus_btn));
            shell.notebook.set_tab_reorderable(&fake_body, false);
            *shell.fake_page.borrow_mut() = Some(fake_body.clone().upcast());
        }

        shell.wire_window_signals();
        shell.window.show_all();
        // 窗口尺寸变化时重估 tab 布局（撑宽保护随可用宽度变化）
        shell.window.connect_configure_event(glib::clone!(@weak shell => @default-return false, move |_, _| {
            shell.update_tab_layout();
            false
        }));
        shell.new_tab(&normalize_input(initial_url, shell.prefs.borrow().search_prefix()));
        // 布局稳定后统一补刷一次（tab 头宽度分配 + 标题，title 首次设置
        // 可能早于 notebook tab 布局就绪而被丢弃，间歇性，兜底刷新）
        glib::timeout_add_local(std::time::Duration::from_millis(800), || {
            with_shell(|sh| {
                sh.apply_tab_sizes();
            });
            glib::ControlFlow::Break
        });
        shell
    }

    fn wire_window_signals(&self) {
        // notebook 级事件：中键关闭标签、空白拖动窗口（motion 掩码必须
        // 有——历史上因 UKUI 主题 tab 文字消失而删过，现自定义 tab 容器 +
        // USER 级 CSS 下实测正常）
        self.notebook
            .add_events(gdk::EventMask::BUTTON_PRESS_MASK | gdk::EventMask::POINTER_MOTION_MASK);
        // 命中测试走自由函数 tab_hit_test（见文件底部）

        // 中键 = 关闭对应标签；双击空白 = 新建；空白按下并拖动 = 移动窗口
        //（拖动采用位移阈值：按下记录起点，motion 超 5px 才 begin_move，
        //  不影响紧随其后的双击事件）
        // 事件窗口判定：页面区域的事件会向上传播到 notebook，但携带的是
        // host 的 gdk window；只有标签条区域才等于 notebook 自己的 window。
        // 不判定的话页面左键拖拽（选中文本）会被误判成窗口拖动（实测）
        self.notebook.connect_button_press_event(|nb, e| {
            let (x, y) = e.position();
            // 判定事件是否从页面（host）冒泡上来：tab 栏/工具栏的事件 window
            // 各不相同（scrollable 后 header 内部还有滚动窗），不能枚举白名单，
            // 排除法最稳——来自任何 host 的一律交给页面处理
            let from_page = with_shell(|sh| {
                sh.tabs
                    .borrow()
                    .iter()
                    .any(|t| t.host.window().is_some_and(|hw| same_gdk_window(e.window().as_ref(), Some(&hw))))
            })
            .unwrap_or(false);
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[nb] press btn={} @({x},{y}) from_page={from_page}", e.button());
            }
            if from_page {
                return glib::Propagation::Proceed;
            }
            // 命中测试走屏幕坐标（事件坐标系因 scrollable 不再统一）
            let (rx, ry) = e.root_coords().unwrap_or((-1.0, -1.0));
            let hit = tab_hit_test(nb, rx, ry);
            if e.button() == 2 {
                if let Some((_, bid)) = hit {
                    if bid < 0 {
                        // 中键点伪"+"tab：吞掉（否则 GTK 切换它 → 触发新建，
                        // 用户"想关反而冒新标签"的来源）
                        return glib::Propagation::Stop;
                    }
                    with_shell(|sh| {
                        if let Some(t) = sh.tab_by_id(bid) {
                            let b = t.browser.borrow().clone();
                            if let Some(b) = b {
                                b.host().expect("host").close_browser(0);
                            }
                        }
                    });
                }
            } else if e.button() == 3 {
                // 右键点伪"+"tab：同样吞掉（同中键理由）
                if matches!(hit, Some((_, bid)) if bid < 0) {
                    return glib::Propagation::Stop;
                }
            } else if e.button() == 1 {
                // 双击 = 最大化/还原。必须严格命中"tab 栏空白"：
                // 工具栏/收藏栏/action 按钮（+ ▾ — □ ✕）的事件都会冒泡到
                // notebook（from_page 只排除页面区），不加区域限定时快速
                // 连点任意顶部控件都会误触发最大化（实测）。判定三条件：
                // ① 屏幕 y 在标签条行内（窗口顶 ~38px）
                // ② 不在 action 按钮区（两侧控件的屏幕 x 范围）
                // ③ 不在 tab 卡上（hit.is_none）
                if e.event_type() == gdk::EventType::DoubleButtonPress && hit.is_none() {
                    // 条件④：scrollable（tab 溢出滚动）时禁用——滚动箭头是
                    // GTK3 notebook 内部直接绘制的（非子 widget），allocation
                    // 与事件 window 均无法区分，快速连点箭头必误触；溢出时
                    // 空白本就稀少，一刀切最可靠
                    if nb.is_scrollable() {
                        return glib::Propagation::Proceed;
                    }
                    let Some((rx, ry)) = e.root_coords() else {
                        return glib::Propagation::Proceed;
                    };
                    let Some(nb_win) = nb.window() else {
                        return glib::Propagation::Proceed;
                    };
                    let (_, nox, noy) = nb_win.origin();
                    // 条件①：标签条行（notebook 顶部 ~38px，CSS 紧凑后的
                    // tab 高 + margin 上界）
                    if ry < noy as f64 || ry > (noy + 38) as f64 {
                        return glib::Propagation::Proceed;
                    }
                    // 条件②：排除 action 按钮（Start: ⠿+▾ / End: —□✕）
                    let mut on_action = false;
                    for pack in [gtk::PackType::Start, gtk::PackType::End] {
                        if let Some(w) = nb.action_widget(pack) {
                            if let Some((ax, _ay)) = w.translate_coordinates(nb, 0, 0) {
                                let a = w.allocation();
                                let sx0 = (nox + ax - 2) as f64;
                                let sx1 = (nox + ax + a.width() + 2) as f64;
                                if rx >= sx0 && rx <= sx1 {
                                    on_action = true;
                                    break;
                                }
                            }
                        }
                    }
                    if !on_action {
                        with_shell(|sh| {
                            if sh.window.is_maximized() {
                                sh.window.unmaximize();
                            } else {
                                sh.window.maximize();
                            }
                        });
                    }
                    return glib::Propagation::Stop;
                }
                if e.event_type() == gdk::EventType::ButtonPress && hit.is_none() {
                    // 记录按下（motion 超 3px 才启动拖窗，见 PRESS_ARM 注释）
                    PRESS_ARM.with(|c| {
                        *c.borrow_mut() = Some((
                            e.time(),
                            e.root_coords().unwrap_or((x, y)).0,
                            e.root_coords().unwrap_or((x, y)).1,
                            x,
                            y,
                        ));
                    });
                }
            }
            glib::Propagation::Proceed
        });
        self.notebook.connect_button_release_event(|_nb, _e| {
            PRESS_ARM.with(|c| *c.borrow_mut() = None);
            glib::Propagation::Proceed
        });
        // hover：显示所在标签的关闭钮，其余隐藏；空白区按下后拖动 = 移动窗口
        self.notebook.connect_motion_notify_event(|nb, e| {
            let (x, y) = e.position();
            let from_page = with_shell(|sh| {
                sh.tabs
                    .borrow()
                    .iter()
                    .any(|t| t.host.window().is_some_and(|hw| same_gdk_window(e.window().as_ref(), Some(&hw))))
            })
            .unwrap_or(false);
            if from_page {
                return glib::Propagation::Proceed;
            }
            if from_page {
                return glib::Propagation::Proceed;
            }
            // 命中测试走屏幕坐标；空白拖窗阈值判定用事件坐标（同 window 内一致）
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[nb] motion @({x},{y})");
            }
            let (rx, ry) = e.root_coords().unwrap_or((-1.0, -1.0));
            let hit = tab_hit_test(nb, rx, ry);
            // 按住空白移动超 3px → 启动 WM 拖窗（press 时间戳 + 当前根坐标；
            // 单击不动则不启动，双击路径完全干净）
            if hit.is_none() {
                let armed = PRESS_ARM.with(|c| c.borrow().clone());
                if let Some((ptime, _prx, _pry, ax, ay)) = armed {
                    if (x - ax).abs() > 3.0 || (y - ay).abs() > 3.0 {
                        PRESS_ARM.with(|c| *c.borrow_mut() = None);
                        let (crx, cry) = e.root_coords().unwrap_or((x, y));
                        with_shell(|sh| {
                            sh.window.begin_move_drag(1, crx as i32, cry as i32, ptime)
                        });
                        return glib::Propagation::Stop;
                    }
                }
            }
            with_shell(|sh| {
                for t in sh.tabs.borrow().iter() {
                    if let Some(c) = t.close_btn.borrow().clone() {
                        let is_hit = hit
                            .as_ref()
                            .is_some_and(|(_, bid)| *bid == t.bid.get());
                        if is_hit {
                            c.show();
                        } else {
                            c.hide();
                        }
                    }
                }
            });
            glib::Propagation::Proceed
        });
        // 指针离开标签条：全部隐藏
        self.notebook.connect_leave_notify_event(|_nb, _e| {
            with_shell(|sh| {
                for t in sh.tabs.borrow().iter() {
                    if let Some(c) = t.close_btn.borrow().clone() {
                        c.hide();
                    }
                }
            });
            glib::Propagation::Proceed
        });

        self.notebook
            .connect_switch_page(|_nb, _page, _page_num| {
                // 更新窗口标题为当前标签的页面标题
                with_shell(|sh| {
                    let cur = sh.current_tab();
                    // 选中 tab 卡白底（head 上的动态 class——tab 节点无法
                    // 逐个定制背景，样式挂在 #tab-head 上由这里维护）
                    for t in sh.tabs.borrow().iter() {
                        let is_cur = cur.as_ref().is_some_and(|c| Rc::ptr_eq(c, t));
                        let ctx = t.head.borrow();
                        if let Some(h) = ctx.as_ref() {
                            if is_cur {
                                h.style_context().add_class("active-tab");
                            } else {
                                h.style_context().remove_class("active-tab");
                            }
                        }
                    }
                    if let Some(t) = cur.as_ref() {
                        let title = t.title.borrow().clone();
                        let shown: String = title.chars().take(16).collect();
                        sh.window.set_title(&format!(
                            "{} — X1 Browser",
                            if shown.is_empty() { "新标签".to_string() } else { shown }
                        ));
                    }
                    // IME 焦点兜底：后台标签不应持有输入法焦点
                    //（host 随页面隐藏一般会收到 focus-out，此处确保切干净）
                    for t in sh.tabs.borrow().iter() {
                        if !cur.as_ref().is_some_and(|c| Rc::ptr_eq(c, t)) {
                            t.imctx.focus_out();
                        }
                    }
                });
            });

        self.window
            .connect_delete_event(|_w, _e| {
                with_shell(|sh| sh.quit(false));
                glib::Propagation::Stop
            });
    }

    pub fn cur_browser(&self) -> Option<Browser> {
        self.current_tab()
            .and_then(|t| t.browser.borrow().clone())
    }

    /// tabs 列表克隆（供 notebook 级事件命中测试闭包使用）
    pub fn clone_tabs(&self) -> Vec<Rc<Tab>> {
        self.tabs.borrow().clone()
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        let cur = self.notebook.current_page();
        self.tabs
            .borrow()
            .iter()
            .find(|t| self.notebook.page_num(&t.page()) == cur)
            .cloned()
    }

    pub fn tab_by_id(&self, bid: i64) -> Option<Rc<Tab>> {
        self.tabs
            .borrow()
            .iter()
            .find(|t| t.bid.get() == bid)
            .cloned()
    }

    fn is_active(&self, tab: &Tab) -> bool {
        self.notebook.current_page() == self.notebook.page_num(&tab.page())
    }

    /// 统一分配 tab 头宽度（实时）：
    /// 空间充足 → 所有 tab 头统一 = max_width（不随标题长短伸缩）；
    /// tab 增多 → 按张数均分可用宽度，均匀收缩但不低于 min_width；
    /// 超出 → scrollable 滚动箭头 + ▾ 下拉兜底。
    /// GTK3 CSS 无 max-width，用 width_chars/max_width_chars（字符近似）
    /// + ellipsize 实现统一宽度：长标题自动省略号，短标题也占满宽度。
    pub fn apply_tab_sizes(&self) {
        let (minw, maxw) = {
            let p = self.prefs.borrow();
            (p.tab_min_width, p.tab_max_width)
        };
        let n = self.tabs.borrow().len() as i32;
        if n == 0 {
            return;
        }
        // 基准用**窗口**宽度（notebook 会被 tab request 顶宽，用它判定会
        // 死锁在"已撑宽"状态）。占位**实测**而非估算（估小临界区间会
        // 误判"放得下"→ 顶宽窗口）：
        let total = self.window.allocated_width();
        // ① action 区实际宽（⠿ + ▾│—□✕；布局前 fallback）
        let mut chrome_w = 280i32;
        let a_start = self.notebook.action_widget(gtk::PackType::Start);
        let a_end = self.notebook.action_widget(gtk::PackType::End);
        if let (Some(s), Some(e)) = (a_start.as_ref(), a_end.as_ref()) {
            let (sw, ew) = (s.allocation().width(), e.allocation().width());
            if sw > 0 || ew > 0 {
                chrome_w = sw + ew + 16;
            }
        }
        // ② 伪"+"tab 头实际宽
        let fake = self.fake_page.borrow().clone();
        if let Some(f) = fake {
            if let Some(fw) = self.notebook.tab_label(&f) {
                let w = fw.allocation().width();
                if w > 0 {
                    chrome_w += w + 4;
                }
            }
        }
        // ③ 每张 tab 的 CSS 左右 margin 各 1px + 防抖余量
        let margin = 2;
        let pad = 24;
        let avail = if total > 300 { total - chrome_w } else { maxw };
        // 关键语义：能装下 max 就全用 max（绝不提前收缩）；
        // 装不下才均分收缩，且不低于 minw
        let fits = (n * maxw) <= avail;
        let target = if fits { maxw } else { (avail / n).clamp(minw, maxw) };
        // 溢出预判：按 target 排满（含 margin/chrome/pad）是否超窗宽。
        // **先设 scrollable 再设 tab 宽度**：scrollable=true 时 tab 的
        // size_request 不参与 notebook 自然宽度计算，从根上断开
        // "tab request 顶宽窗口"的路径（顺序反了窗口会先被撑宽）
        let overflow = n * (target + margin) + chrome_w + pad > total;
        self.notebook.set_scrollable(overflow);
        let chars = ((target - 40) / 14).clamp(4, 40) as i32;
        for t in self.tabs.borrow().iter() {
            // 像素级钉宽：tab_label(page) 才是 tab 头 widget（t.head 存的
            // 是页面内容 VBox——设错对象是"tab 缩最窄"的根因）
            if let Some(p) = t.head.borrow().clone() {
                if let Some(head_w) = self.notebook.tab_label(&p) {
                    head_w.set_size_request(target, -1);
                }
            }
            // 字符上限兜底（超长标题 ellipsize，防止内容撑破 target）
            t.label.set_max_width_chars(chars);
            // 全文交给 ellipsize 截断显示
            let title = t.title.borrow().clone();
            if !title.is_empty() {
                t.label.set_text(&title);
            }
        }
    }

    /// 对所有现有标签即时应用宽度设置（设置保存后调用，无需重启）
    pub fn apply_tab_widths(&self) {
        self.apply_tab_sizes();
    }

    pub fn navigate(&self, text: &str) {
        let url = normalize_input(text, self.prefs.borrow().search_prefix());
        if let Some(b) = self.cur_browser() {
            b.main_frame()
                .expect("main frame")
                .load_url(Some(&CefString::from(url.as_str())));
        }
    }

    /// 新建标签并加载 url
    /// 新建标签（无来源页）
    pub fn new_tab(&self, url: &str) {
        self.new_tab_ref(url, None);
    }

    /// 新建标签并携带来源页 Referer（popup 接管场景：目标站点的下载/
    /// 资源接口常校验 Referer，缺失会拒绝服务）
    pub fn new_tab_ref(&self, url: &str, referrer: Option<&str>) {
        // 来源页存入 Tab（idle 建浏览器时作为初始导航 Referer）
        let pending_ref = referrer.unwrap_or("").to_string();
        let tab = Rc::new(Tab {
            bid: Cell::new(-1),
            browser: RefCell::new(None),
            // 初始空白而非"新标签"占位：避免真标题到达时 tab 头文字
            // 发生一次替换跳变（宽度由 #tab-head 的 min-width 保持）
            label: gtk::Label::new(Some("")),
            title: RefCell::new(String::new()),
            host: gtk::DrawingArea::new(),
            url: RefCell::new(url.to_string()),
            referrer: RefCell::new(pending_ref.clone()),
            ref_urls: {
                let mut q = std::collections::VecDeque::new();
                if !pending_ref.is_empty() {
                    q.push_back((url.to_string(), pending_ref.clone()));
                }
                RefCell::new(q)
            },
            view: Cell::new((1, 1)),
            frame: RefCell::new(None),
            spawned: Cell::new(false),
            head: RefCell::new(None),
            close_btn: RefCell::new(None),
            entry: gtk::Entry::new(),
            back: gtk::Button::with_label("←"),
            fwd: gtk::Button::with_label("→"),
            reload: gtk::Button::with_label("⟳"),
            progress: gtk::ProgressBar::new(),
            star: gtk::Button::with_label("☆"),
            bmbar: gtk::Box::new(gtk::Orientation::Horizontal, 0),
            imctx: gtk::IMMulticontext::new(),
            preediting: Cell::new(false),
            click_count: Cell::new(1),
        });
        // 宽度弹性区间（实时生效）：下限 = head 的 size_request（拥挤保底）；
        // 上限 = max_width 换算字符数 + ellipsize（空间富裕时封顶）
        // 宽度由 apply_tab_sizes 统一分配（push 后调用）；此处只设省略模式
        tab.label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        tab.entry.set_placeholder_text(Some("输入网址或搜索，回车打开"));
        tab.entry.set_hexpand(true);
        tab.back.set_sensitive(false);
        tab.fwd.set_sensitive(false);
        tab.progress.set_no_show_all(true);
        tab.progress.set_margin_start(4);
        tab.progress.set_margin_end(4);

        // 标签标题：交给 notebook 原生管理（set_tab_label_text）。
        // 自定义 tab label widget（Box/EventBox）在本机 UKUI 主题下文字
        // 渲染不稳定，原生路径最稳。关闭按钮统一放标签条右上角 action 区。

        // 本标签工具栏：← → ⟳ 地址栏 ☆ ⚙ 状态
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.set_margin_top(4);
        bar.set_margin_bottom(4);
        bar.set_margin_start(4);
        bar.set_margin_end(4);
        let gear = gtk::Button::with_label("⚙");
        gear.set_relief(gtk::ReliefStyle::None);
        gear.set_tooltip_text(Some("设置"));
        tab.star.set_relief(gtk::ReliefStyle::None);
        tab.star.set_tooltip_text(Some("收藏此页 (Ctrl+D)"));
        bar.pack_start(&tab.back, false, false, 0);
        bar.pack_start(&tab.fwd, false, false, 0);
        bar.pack_start(&tab.reload, false, false, 0);
        bar.pack_start(&tab.entry, true, true, 0);
        // 下载管理入口（↓）
        let dl_btn = gtk::Button::with_label("↓");
        dl_btn.set_relief(gtk::ReliefStyle::None);
        dl_btn.set_tooltip_text(Some("下载管理"));
        dl_btn.connect_clicked(|_| {
            with_shell(|sh| sh.open_downloads());
        });
        bar.pack_start(&tab.star, false, false, 0);
        bar.pack_start(&dl_btn, false, false, 0);
        bar.pack_start(&gear, false, false, 0);
        // status Label 已由右下角浮动通知（notify）替代

        // 页面：收藏栏 → 工具栏 → 进度条 → 内容（Chrome 式层级）
        tab.bmbar.set_widget_name("bmbar");
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.pack_start(&tab.bmbar, false, false, 0);
        page.pack_start(&bar, false, false, 0);
        page.pack_start(&tab.progress, false, false, 0);
        page.pack_start(&tab.host, true, true, 0);

        // 标签头：Box{ 标题, ×(hover 显示) }。
        // 说明：曾因 UKUI 主题文字渲染不稳定退回原生 label；现 scrollable=false
        // + #mainnb CSS（USER 优先级）就位后自定义容器可正常工作（3 连测过）。
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        head.set_widget_name("tab-head"); // CSS 最小宽度锚点（伪+tab 不套用）
        head.pack_start(&tab.label, true, true, 0);
        let close = gtk::Button::with_label("✕");
        close.set_relief(gtk::ReliefStyle::None);
        close.set_tooltip_text(Some("关闭标签 (中键亦可)"));
        head.pack_start(&close, false, false, 0);
        close.connect_clicked(glib::clone!(@weak tab => move |_| {
            let b = tab.browser.borrow().clone();
            if let Some(b) = b {
                b.host().expect("host").close_browser(0);
            }
        }));
        self.notebook.append_page(&page, Some(&head));
        head.show_all();
        self.notebook.set_tab_reorderable(&page, true);
        self.notebook.set_tab_detachable(&page, false);
        // page 引用存入 tab（page_num / 命中测试 / 标题更新）
        *tab.head.borrow_mut() = Some(page.clone().upcast());
        self.tabs.borrow_mut().push(tab.clone());
        self.pin_fake_tab();
        self.update_tab_layout();
        // 填充本标签收藏栏（数据全局共享）
        crate::bookmarks::fill_bar(&tab.bmbar, &tab);

        // 工具栏事件
        tab.entry.connect_activate(glib::clone!(@weak tab => move |e| {
            let text = e.text();
            with_shell(|sh| {
                let url = normalize_input(&text, sh.prefs.borrow().search_prefix());
                *tab.url.borrow_mut() = url.clone();
                let b = tab.browser.borrow().clone();
                if let Some(b) = b {
                    b.main_frame().expect("main frame").load_url(Some(&CefString::from(url.as_str())));
                }
            });
        }));
        tab.back.connect_clicked(glib::clone!(@weak tab => move |_| {
            let b = tab.browser.borrow().clone();
            if let Some(b) = b { b.go_back(); }
        }));
        tab.fwd.connect_clicked(glib::clone!(@weak tab => move |_| {
            let b = tab.browser.borrow().clone();
            if let Some(b) = b { b.go_forward(); }
        }));
        tab.reload.connect_clicked(glib::clone!(@weak tab => move |_| {
            let b = tab.browser.borrow().clone();
            if let Some(b) = b {
                if b.is_loading() != 0 { b.stop_load(); } else { b.reload(); }
            }
        }));
        // close 的 clicked 已在 head 构造处连接
        gear.connect_clicked(|_| {
            with_shell(|sh| sh.open_prefs_dialog());
        });
        // ☆ 收藏/取消当前页（刷新所有收藏栏与星标）
        tab.star.connect_clicked(glib::clone!(@weak tab => move |_| {
            with_shell(|sh| sh.toggle_bookmark_current(&tab));
        }));

        // OSR 绘制与输入
        self.wire_osr(&tab);
        // 输入法桥（必须在 wire_osr 之前创建好的 imctx 上连接信号）
        self.wire_ime(&tab);

        // 自动切换到新标签（含 popup 场景：on_before_popup 可能处于 CEF 回调，
        // 用 idle 派发保证 GTK 状态切换在主循环里安全执行）
        if self.prefs.borrow().auto_switch_new_tab {
            let nb = self.notebook.clone();
            if let Some(page) = self.notebook.page_num(&page) {
                let idx = page;
                glib::idle_add_local(move || {
                    nb.set_current_page(Some(idx));
                    glib::ControlFlow::Break
                });
            }
        }
        self.window.show_all();

        // browser 创建走 idle（CEF 禁止在 UI 回调里同步创建；map 信号不可靠）
        let target = std::rc::Rc::new(tab.url.borrow().clone());
        let engine = self.prefs.borrow().search_engine.clone();
        glib::idle_add_local(glib::clone!(@weak tab, @strong target, @strong engine => @default-return glib::ControlFlow::Break, move || {
            if !tab.spawned.get() {
                tab.spawned.set(true);
                let prefix = if engine == "baidu" { SEARCH_BAIDU } else { SEARCH_BING };
                let url = normalize_input(&target, prefix);
                let ref_url = tab.referrer.borrow().clone();
                bridge::spawn_browser_osr(&tab, &url, if ref_url.is_empty() { None } else { Some(&ref_url) });
            }
            glib::ControlFlow::Break
        }));
    }

    fn wire_osr(&self, tab: &Rc<Tab>) {
        let host = tab.host.clone();
        host.set_can_focus(true);
        host.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::BUTTON1_MOTION_MASK
                | gdk::EventMask::SCROLL_MASK
                | gdk::EventMask::SMOOTH_SCROLL_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK
                | gdk::EventMask::KEY_PRESS_MASK
                | gdk::EventMask::KEY_RELEASE_MASK
                | gdk::EventMask::FOCUS_CHANGE_MASK,
        );

        // 绘制：BGRA 帧 → cairo
        host.connect_draw(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, cr| {
            let frame = tab.frame.borrow();
            if let Some((buf, w, h)) = frame.as_ref() {
                let buf = buf.clone();
                let (w, h) = (*w, *h);
                drop(frame);
                if let Ok(surface) =
                    cairo::ImageSurface::create_for_data(buf, cairo::Format::ARgb32, w, h, w * 4)
                {
                    cr.set_source_surface(&surface, 0.0, 0.0);
                    cr.paint();
                }
            } else {
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.paint();
            }
            glib::Propagation::Proceed
        }));

        // 尺寸变化
        host.connect_size_allocate(glib::clone!(@weak tab => move |_, alloc| {
            let (nw, nh) = (alloc.width(), alloc.height());
            if nw > 0 && nh > 0 && tab.view.get() != (nw, nh) {
                tab.view.set((nw, nh));
                let b = tab.browser.borrow().clone();
                if let Some(b) = b {
                    b.host().expect("host").was_resized();
                }
            }
        }));

        // 鼠标移动
        host.connect_motion_notify_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, e| {
            let (x, y) = e.position();
            let mut mods = state_to_mods(e.state());
            mods |= button_flags_from_state(e.state()); // 拖拽中的按钮位（服务器权威状态）
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[mouse] motion @({x},{y}) flags={mods:#x}");
            }
            let b = tab.browser.borrow().clone();
            if let Some(b) = b {
                let ev = MouseEvent { x: x as i32, y: y as i32, modifiers: mods };
                b.host().expect("host").send_mouse_move_event(Some(&ev), 0);
            }
            glib::Propagation::Proceed
        }));

        // 按下/抬起
        host.connect_button_press_event(glib::clone!(@weak tab, @weak host => @default-return glib::Propagation::Proceed, move |_, e| {
            host.grab_focus();
            let (x, y) = e.position();
            let mut mods = state_to_mods(e.state());
            mods |= button_flags_from_state(e.state());
            // 连击计数：GDK 双击/三击类型 → 2/3（CEF 据此做词/段选择）
            let cc = match e.event_type() {
                gdk::EventType::DoubleButtonPress => 2,
                gdk::EventType::TripleButtonPress => 3,
                _ => 1,
            };
            tab.click_count.set(cc);
            // 新右键按下：清除上一轮的"释放已见"标志（避免残留跨点击）
            if e.button() == 3 {
                with_shell(|sh| sh.menu_release_seen.set(false));
            }
            let b = tab.browser.borrow().clone();
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[mouse] press btn={} cc={cc} @({x},{y}) flags={mods:#x}", e.button());
            }
            if let Some(b) = b {
                let ev = MouseEvent { x: x as i32, y: y as i32, modifiers: mods };
                let btn = match e.button() {
                    2 => MouseButtonType::MIDDLE,
                    3 => MouseButtonType::RIGHT,
                    _ => MouseButtonType::LEFT,
                };
                b.host().expect("host").send_mouse_click_event(Some(&ev), btn, 0, cc);
            }
            glib::Propagation::Proceed
        }));
        host.connect_button_release_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, e| {
            let (x, y) = e.position();
            let mut mods = state_to_mods(e.state());
            mods |= button_flags_from_state(e.state());
            let cc = tab.click_count.get();
            let b = tab.browser.borrow().clone();
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[mouse] release btn={} cc={cc} @({x},{y}) flags={mods:#x}", e.button());
            }
            // 右键释放 = 弹菜单的时机之一。CEF 回调与 GTK 释放的先后不定
            //（CEF 异步派发）：回调先到 → pending 等此处弹出；释放先到 →
            // 立标志，回调到达时自行弹出。两序皆安全，无定时器。
            if e.button() == 3 {
                with_shell(|sh| {
                    if sh.pending_menu.borrow().is_some() {
                        sh.pop_pending_menu();
                    } else {
                        sh.menu_release_seen.set(true);
                    }
                });
            }
            if let Some(b) = b {
                let ev = MouseEvent { x: x as i32, y: y as i32, modifiers: mods };
                let btn = match e.button() {
                    2 => MouseButtonType::MIDDLE,
                    3 => MouseButtonType::RIGHT,
                    _ => MouseButtonType::LEFT,
                };
                b.host().expect("host").send_mouse_click_event(Some(&ev), btn, 1, cc);
            }
            glib::Propagation::Proceed
        }));

        // 指针离开
        host.connect_leave_notify_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, e| {
            let (x, y) = e.position();
            let mods = state_to_mods(e.state());
            let b = tab.browser.borrow().clone();
            if let Some(b) = b {
                let ev = MouseEvent { x: x as i32, y: y as i32, modifiers: mods };
                b.host().expect("host").send_mouse_move_event(Some(&ev), 1);
            }
            glib::Propagation::Proceed
        }));

        // 滚轮（含 Smooth 平滑滚动——真实滚轮在启用 SMOOTH 后多为 Smooth 方向）
        host.connect_scroll_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, e| {
            let (x, y) = e.position();
            let mods = state_to_mods(e.state());
            // Chromium 语义：delta 正值 = 物理上拨/左拨（页面回滚）；
            // GDK Up/Button4 = 物理上拨，Down/Button5 = 物理下拨 → 取反映射
            let (dx, dy) = match e.direction() {
                gdk::ScrollDirection::Up => (0.0, 1.0),
                gdk::ScrollDirection::Down => (0.0, -1.0),
                gdk::ScrollDirection::Left => (1.0, 0.0),
                gdk::ScrollDirection::Right => (-1.0, 0.0),
                gdk::ScrollDirection::Smooth => {
                    let (dx, dy) = e.delta();
                    (-dx, -dy) // GDK 平滑 delta 正值=向下，同样取反
                }
                _ => (0.0, 0.0),
            };
            let b = tab.browser.borrow().clone();
            if let Some(b) = b {
                // delta=0 的 Smooth 事件（合成滚轮）无方向信息，忽略
                if e.direction() == gdk::ScrollDirection::Smooth && dx == 0.0 && dy == 0.0 {
                    return glib::Propagation::Proceed;
                }
                // 双通道滚动（本机实测组合有效）：
                // 1) CEF 原生 wheel（delta ±120/格，WHEEL_DELTA 惯例）
                let ev = MouseEvent { x: x as i32, y: y as i32, modifiers: mods };
                b.host().expect("host")
                    .send_mouse_wheel_event(Some(&ev), (dx * 120.0) as i32, (dy * 120.0) as i32);
                // 2) JS scrollBy 兜底（部分站点劫持原生滚动时补充）
                let sy = if dy < 0.0 { 100 } else { -100 };
                let sx = if dx < 0.0 { 100 } else { -100 };
                let script = format!("window.scrollBy({sx}, {sy})");
                b.main_frame()
                    .expect("main frame")
                    .execute_java_script(Some(&CefString::from(script.as_str())), Some(&CefString::from("wheel")), 0);
            }
            glib::Propagation::Proceed
        }));

        // 键盘：GTK 层截获快捷键，其余转发 CEF
        host.connect_key_press_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, e| {
            let kv: u32 = *e.keyval();
            let vk = keyval_to_vk(kv);
            let mods = state_to_mods(e.state());
            let ctrl = mods & (1 << 2) != 0;
            let alt = mods & (1 << 3) != 0;
            let shift = mods & (1 << 1) != 0;

            if with_shell(|sh| sh.handle_shortcut(vk, ctrl, alt, shift)) == Some(true) {
                return glib::Propagation::Stop;
            }

            // IME 层：中文模式下 fcitx 拦截按键（返回 true = 已消费，
            // 后续走 commit/preedit 信号）；英文态返回 false 落到 CEF 原路径
            let ate = tab.imctx.filter_keypress(e);
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[ime] keypress kv={kv:#04x} ate={ate}");
            }
            if ate {
                return glib::Propagation::Stop;
            }

            let b = tab.browser.borrow().clone();
            if let (Some(b), true) = (b, vk != 0) {
                let host = b.host().expect("host");
                host.set_focus(1);
                let ev = KeyEvent {
                    size: std::mem::size_of::<cef::sys::_cef_key_event_t>(),
                    type_: KeyEventType::KEYDOWN,
                    modifiers: mods,
                    windows_key_code: vk,
                    native_key_code: kv as i32,
                    is_system_key: 0,
                    character: 0,
                    unmodified_character: 0,
                    focus_on_editable_field: 1,
                };
                host.send_key_event(Some(&ev));
                if (0x20..=0x7E).contains(&kv) && !ctrl && !alt {
                    let ev = KeyEvent {
                        size: std::mem::size_of::<cef::sys::_cef_key_event_t>(),
                        type_: KeyEventType::CHAR,
                        modifiers: mods,
                        windows_key_code: vk,
                        native_key_code: kv as i32,
                        is_system_key: 0,
                        character: kv as u16,
                        unmodified_character: kv as u16,
                        focus_on_editable_field: 1,
                    };
                    host.send_key_event(Some(&ev));
                }
            }
            glib::Propagation::Stop
        }));
        host.connect_key_release_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, e| {
            // IME 需要完整的 press/release 对（fcitx 状态机依赖 release）
            if tab.imctx.filter_keypress(e) {
                return glib::Propagation::Stop;
            }
            let kv: u32 = *e.keyval();
            let vk = keyval_to_vk(kv);
            let mods = state_to_mods(e.state());
            let b = tab.browser.borrow().clone();
            if let (Some(b), true) = (b, vk != 0) {
                let ev = KeyEvent {
                    size: std::mem::size_of::<cef::sys::_cef_key_event_t>(),
                    type_: KeyEventType::KEYUP,
                    modifiers: mods,
                    windows_key_code: vk,
                    native_key_code: kv as i32,
                    is_system_key: 0,
                    character: 0,
                    unmodified_character: 0,
                    focus_on_editable_field: 1,
                };
                b.host().expect("host").send_key_event(Some(&ev));
            }
            glib::Propagation::Stop
        }));

        // 焦点（CEF 与 IME 双通道）
        host.connect_focus_in_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, _| {
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[ime] focus_in");
            }
            let b = tab.browser.borrow().clone();
            if let Some(b) = b {
                b.host().expect("host").set_focus(1);
            }
            tab.imctx.focus_in();
            glib::Propagation::Proceed
        }));
        host.connect_focus_out_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, _| {
            let b = tab.browser.borrow().clone();
            if let Some(b) = b {
                b.host().expect("host").set_focus(0);
            }
            tab.imctx.focus_out();
            glib::Propagation::Proceed
        }));

        // map 时更新视口尺寸（browser 创建在 new_tab 的 idle 里）
        host.connect_map(glib::clone!(@weak tab => move |host| {
            let alloc = host.allocation();
            if alloc.width() > 1 && alloc.height() > 1 {
                tab.view.set((alloc.width(), alloc.height()));
                let b = tab.browser.borrow().clone();
                if let Some(b) = b {
                    b.host().expect("host").was_resized();
                }
            }
        }));
    }

    /// 输入法桥：GTK IMContext（fcitx/搜狗）→ CEF IME API。
    /// 信号连接：commit 上屏、preedit 组合、client window 挂接；
    /// 键盘三层分流中的 IME 拦截层在 wire_osr 的 key-press/release 里。
    fn wire_ime(&self, tab: &Rc<Tab>) {
        let im = tab.imctx.clone();
        // inline 预编辑：preedit 文本送网页内组合显示（下划线），而非只在候选窗
        im.set_use_preedit(true);

        // 上屏：fcitx 提交最终文本 → CEF → 网页输入框
        im.connect_commit(glib::clone!(@weak tab => move |_, text| {
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[ime] commit: {text:?}");
            }
            tab.ime_commit(text);
        }));
        // 组合变化：拼音串送网页 inline 显示
        im.connect_preedit_changed(glib::clone!(@weak tab => move |_| {
            let (text, _attrs, cursor) = tab.imctx.preedit_string();
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[ime] preedit: {text:?} cursor={cursor}");
            }
            if text.is_empty() {
                // preedit 被删空：结束组合（网页里清掉残留）
                if tab.preediting.get() {
                    tab.preediting.set(false);
                    tab.ime_cancel();
                }
            } else {
                tab.preediting.set(true);
                tab.ime_preedit(&text, cursor);
            }
        }));
        // 组合结束（未上屏，如 Esc 取消）
        im.connect_preedit_end(glib::clone!(@weak tab => move |_| {
            if tab.preediting.get() {
                tab.preediting.set(false);
                tab.ime_cancel();
            }
        }));
        // realize 后挂 client window：fcitx 的焦点跟踪与候选窗定位需要。
        // 注意必须用 toplevel 的 window（与 GtkEntry 等无窗口 widget 一致）：
        // fcitx/搜狗按 X 窗口识别输入上下文，DrawingArea 自己的子窗口
        // 不被认（实测：挂子窗口时 active 态按键全部石沉大海）
        tab.host.connect_realize(glib::clone!(@weak tab => move |host| {
            let w = host
                .toplevel()
                .and_then(|t| t.window())
                .or_else(|| host.window());
            tab.imctx.set_client_window(w.as_ref());
            // 关键：关闭 motion 事件压缩。GTK3 默认把 motion 按 frame clock
            // 压缩合并，本机 XWayland/软渲染下 clock 停滞时 motion 永远
            // 不派发——拖拽选区失效（press/release 不走压缩所以正常，实测）
            if let Some(hw) = host.window() {
                hw.set_event_compression(false);
            }
        }));
    }

    // ============ CEF 回调更新（按 bid 定位） ============

    // ---- 收藏夹 ----

    /// 收藏/取消当前标签页
    pub fn toggle_bookmark_current(&self, tab: &Rc<Tab>) {
        let url = tab.url.borrow().clone();
        if url.starts_with("data:") || url.is_empty() {
            return;
        }
        let title = tab.title.borrow().clone();
        self.bookmarks.toggle(&url, &title);
        self.refresh_bookmark_bars();
    }

    /// 数据变更后重建所有标签的收藏栏 + 更新星标
    pub fn refresh_bookmark_bars(&self) {
        for t in self.tabs.borrow().iter() {
            crate::bookmarks::fill_bar(&t.bmbar, t);
            let starred = self.bookmarks.contains(&t.url.borrow().clone());
            t.star.set_label(if starred { "★" } else { "☆" });
        }
    }

    // ---- 壳层下载接管（CEF 网络栈不可靠的兜底：curl 带 Referer 直下）----

    /// popup 目标是附件下载时由壳直接下载（带源页 Referer）。
    /// 设置分支：勾选「每次询问」→ 保存框；未勾选 → 直接存默认下载
    /// 目录（同名自动编号 name(1).ext… 不覆盖既有文件）。
    pub fn shell_download(&self, url: &str, referrer: &str, filename: &str, total: u64, cookie: &str) {
        // 参数转 owned：闭包 move 捕获不能持有方法参数的引用
        let url = url.to_string();
        let referrer = referrer.to_string();
        let cookie = cookie.to_string();
        if !url_allowed(&url) {
            self.notify("✗ 不支持的下载地址（仅公网 http/https）");
            return;
        }
        let (ask, dir) = {
            let p = self.prefs.borrow();
            (p.ask_download_path, p.download_dir.clone())
        };
        if !ask {
            // 直接下载到默认目录（重名自动编号）
            let path = unique_path(&dir, filename);
            let _ = std::fs::create_dir_all(&dir);
            let u = url.clone();
            let r = referrer.clone();
            let c = cookie.clone();
            self.start_download(&u, &r, &path, total, &c);
            return;
        }
        let dlg = gtk::FileChooserDialog::new(
            Some("保存文件"),
            Some(&self.window),
            gtk::FileChooserAction::Save,
        );
        dlg.add_buttons(&[
            ("取消", gtk::ResponseType::Cancel),
            ("保存", gtk::ResponseType::Accept),
        ]);
        dlg.set_current_name(filename);
        dlg.set_do_overwrite_confirmation(true);
        dlg.connect_response(move |d, resp| {
            if resp == gtk::ResponseType::Accept {
                if let Some(path) = d.filename() {
                    let p = path.to_string_lossy().to_string();
                    let u = url.clone();
                    let r = referrer.clone();
                    let c = cookie.clone();
                    let t = total;
                    with_shell(|sh| sh.start_download(&u, &r, &p, t, &c));
                }
            }
            unsafe { d.destroy(); }
        });
        dlg.show();
    }

    /// 登记下载记录并启动 curl + 进度轮询（主线程调用）
    pub fn start_download(&self, url: &str, referrer: &str, path: &str, total: u64, cookie: &str) {
        let id = self.downloads.borrow().len();
        let rec = Rc::new(DownloadRec {
            id,
            url: url.to_string(),
            filename: std::path::Path::new(path)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "download".into()),
            path: path.to_string(),
            received: Cell::new(0),
            total: Cell::new(total),
            done: Cell::new(false),
            failed: Cell::new(false),
        });
        self.downloads.borrow_mut().push(rec.clone());
        self.set_status(Some(&format!("↓ {} 开始下载…", rec.filename)));
        self.refresh_dl_list(); // 窗口开着则刷新内容
        // 下载线程：curl spawn + 每 500ms 轮询文件大小 + try_wait 收尾
        let u = url.to_string();
        let r = referrer.to_string();
        let p = path.to_string();
        let c = cookie.to_string();
        std::thread::spawn(move || {
            let child = std::process::Command::new("curl")
                .args(["-sL", "-e", &r, "--max-time", "600", "-o", &p, &u])
                .args(if c.is_empty() { vec![] } else { vec!["-b".to_string(), c.clone()] })
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            let Ok(mut child) = child else {
                let (u2, p2) = (u.clone(), p.clone());
                glib::MainContext::default().invoke(move || {
                    with_shell(|sh| sh.finish_download(&u2, &p2, false, 0));
                });
                return;
            };
            loop {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                match child.try_wait() {
                    Ok(Some(st)) => {
                        let (u2, p2, ok) = (u.clone(), p.clone(), st.success());
                        glib::MainContext::default().invoke(move || {
                            with_shell(|sh| sh.finish_download(&u2, &p2, ok, size));
                        });
                        return;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        let (u2, p2) = (u.clone(), p.clone());
                        glib::MainContext::default().invoke(move || {
                            with_shell(|sh| sh.finish_download(&u2, &p2, false, size));
                        });
                        return;
                    }
                }
                // 进度回主线程（只带数据，不碰 Rc）
                let u2 = u.clone();
                glib::MainContext::default().invoke(move || {
                    with_shell(|sh| sh.update_download_progress(&u2, size));
                });
            }
        });
    }

    /// 进度更新（轮询线程 invoke 回主线程）
    fn update_download_progress(&self, url: &str, size: u64) {
        for r in self.downloads.borrow().iter() {
            if r.url == url && !r.done.get() {
                r.received.set(size);
            }
        }
        self.refresh_dl_list();
    }

    /// 打开下载管理窗口（已开则仅刷新内容）
    pub fn open_downloads(&self) {
        if self.dl_list.borrow().is_some() {
            self.refresh_dl_list();
            return;
        }
        let dlg = gtk::Dialog::with_buttons(
            Some("下载管理"),
            Some(&self.window),
            gtk::DialogFlags::MODAL,
            &[("关闭", gtk::ResponseType::Close)],
        );
        dlg.set_default_size(640, 380);
        let area = dlg.content_area();
        let sw = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        sw.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        let list = gtk::ListBox::new();
        *self.dl_list.borrow_mut() = Some(list.clone());
        sw.add(&list);
        area.pack_start(&sw, true, true, 4);
        area.show_all();
        // 关闭（✕ 或按钮）时释放列表容器引用
        let sh2 = self_ref();
        dlg.connect_delete_event(move |_, _| {
            if let Some(sh) = sh2.upgrade() {
                *sh.dl_list.borrow_mut() = None;
            }
            glib::Propagation::Proceed
        });
        let sh3 = self_ref();
        dlg.connect_response(move |d, _| {
            if let Some(sh) = sh3.upgrade() {
                *sh.dl_list.borrow_mut() = None;
            }
            unsafe { d.destroy(); }
        });
        dlg.show_all();
        self.refresh_dl_list();
    }

    /// 重建列表内容（窗口未开时无操作）。行布局：左侧信息（名称+状态/
    /// 进度条/URL），**右侧按钮列**（打开/所在目录/移除）——多项下载时
    /// 操作按钮位置固定不与信息拥挤。
    fn refresh_dl_list(&self) {
        let Some(list) = self.dl_list.borrow().clone() else { return };
        for c in list.children() {
            list.remove(&c);
        }
        let recs = self.downloads.borrow().clone();
        if recs.is_empty() {
            let l = gtk::Label::new(Some("暂无下载记录"));
            l.set_margin(12);
            list.add(&l);
        }
        for r in recs.iter().rev() {
            // 左：信息列
            let info = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = gtk::Label::new(None);
            name.set_markup(&format!("<b>{}</b>", r.filename));
            name.set_halign(gtk::Align::Start);
            let status = gtk::Label::new(Some(&r.status_text()));
            status.set_halign(gtk::Align::End);
            status.set_hexpand(true);
            top.pack_start(&name, false, false, 0);
            top.pack_start(&status, true, false, 0);
            let bar = gtk::ProgressBar::new();
            if r.total.get() > 0 {
                bar.set_fraction((r.received.get() as f64 / r.total.get() as f64).min(1.0));
            } else if r.done.get() && !r.failed.get() {
                bar.set_fraction(1.0);
            }
            let url_l = gtk::Label::new(Some(&r.url));
            url_l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            url_l.set_opacity(0.6);
            url_l.set_xalign(0.0);
            info.pack_start(&top, false, false, 0);
            info.pack_start(&bar, false, false, 0);
            info.pack_start(&url_l, false, false, 0);
            info.set_hexpand(true);
            // 右：按钮列（垂直居中）
            let btns = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            btns.set_valign(gtk::Align::Center);
            let b_open = gtk::Button::with_label("打开");
            let b_dir = gtk::Button::with_label("目录");
            let b_rm = gtk::Button::with_label("移除");
            b_open.set_tooltip_text(Some("打开文件"));
            b_dir.set_tooltip_text(Some("打开所在目录"));
            let p1 = r.path.clone();
            b_open.connect_clicked(move |_| xdg_open(&p1, false));
            let p2 = r.path.clone();
            b_dir.connect_clicked(move |_| xdg_open(&p2, true));
            let rid = r.id;
            b_rm.connect_clicked(move |_| {
                with_shell(|sh| {
                    sh.downloads.borrow_mut().retain(|x| x.id != rid);
                    sh.refresh_dl_list();
                });
            });
            if r.done.get() && !r.failed.get() {
                btns.pack_start(&b_open, false, false, 0);
                btns.pack_start(&b_dir, false, false, 0);
            }
            btns.pack_start(&b_rm, false, false, 0);
            // 行 = 左信息 + 右按钮
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.set_margin(8);
            row.pack_start(&info, true, true, 0);
            row.pack_start(&btns, false, false, 0);
            list.add(&row);
        }
        list.show_all();
    }

    /// 下载完成处理（线程 invoke 回主线程）：更新记录 + 完成对话框
    fn finish_download(&self, url: &str, path: &str, ok: bool, size: u64) {
        for r in self.downloads.borrow().iter() {
            if r.url == url && r.path == path {
                r.done.set(true);
                r.failed.set(!ok);
                r.received.set(size);
                break;
            }
        }
        if ok {
            self.set_status(Some(&format!("✓ 已保存 {path}")));
        } else {
            self.set_status(Some("✗ 下载失败（网络或来源受限）"));
        }
        self.refresh_dl_list();
        self.done_dialog(path, ok);
    }

    /// 完成对话框：打开文件 / 打开所在目录 / 关闭
    fn done_dialog(&self, path: &str, ok: bool) {
        let name = std::path::Path::new(path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let dlg = gtk::Dialog::with_buttons(
            Some(if ok { "下载完成" } else { "下载失败" }),
            Some(&self.window),
            gtk::DialogFlags::MODAL,
            &[],
        );
        dlg.add_button("关闭", gtk::ResponseType::Close);
        let (r1, r2) = (gtk::ResponseType::Other(1), gtk::ResponseType::Other(2));
        if ok {
            dlg.add_button("打开文件", r1);
            dlg.add_button("打开所在目录", r2);
        }
        let area = dlg.content_area();
        let msg_text = if ok {
            format!("已保存：{name}")
        } else {
            "下载失败，请重试或检查网络/来源限制".to_string()
        };
        let msg = gtk::Label::new(Some(&msg_text));
        area.pack_start(&msg, false, false, 12);
        area.show_all();
        let p = path.to_string();
        dlg.connect_response(move |d, resp| {
            match resp {
                x if x == r1 => xdg_open(&p, false),
                x if x == r2 => xdg_open(&p, true),
                _ => {}
            }
            unsafe { d.destroy(); }
        });
        dlg.run();
        unsafe { dlg.destroy(); };
    }

    /// 弹出 pending 的右键菜单（由右键释放事件触发，见 PendingMenu 注释）
    pub fn pop_pending_menu(&self) {
        if let Some(p) = self.pending_menu.borrow_mut().take() {
            let (sx, sy) = (p.x, p.y);
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[menu] popup on release at ({sx},{sy})");
            }
            p.menu.popup::<gtk::Window, gtk::MenuItem, _>(
                None,
                None,
                move |_m, x, y| {
                    if sx < 0 {
                        return true;
                    }
                    *x = sx;
                    *y = sy;
                    true
                },
                0,
                0,
            );
        }
    }

    /// 纯 GTK 更新导航按钮（CEF 回调内安全）
    pub fn update_nav_state_for(&self, bid: i64, loading: bool, can_back: bool, can_fwd: bool) {
        if let Some(tab) = self.tab_by_id(bid) {
            tab.back.set_sensitive(can_back);
            tab.fwd.set_sensitive(can_fwd);
            tab.reload.set_label(if loading { "✕" } else { "⟳" });
        }
    }

    pub fn set_progress_for(&self, bid: i64, pct: i32) {
        let Some(tab) = self.tab_by_id(bid) else { return };
        if pct <= 0 || pct >= 100 {
            tab.progress.hide();
        } else {
            tab.progress.set_fraction(pct as f64 / 100.0);
            tab.progress.show();
        }
    }

    /// 状态提示：兼容入口（历史调用点）→ 右下角浮动通知
    pub fn set_status(&self, text: Option<&str>) {
        if let Some(t) = text {
            self.notify(t);
        }
    }

    /// 右下角浮动通知（toast）：深色圆角浮层，4 秒自动消失，多条叠放
    pub fn notify(&self, text: &str) {
        let l = gtk::Label::new(Some(text));
        l.style_context().add_class("toast");
        l.set_halign(gtk::Align::End);
        l.set_line_wrap(true);
        l.set_max_width_chars(48);
        self.toast_box.pack_start(&l, false, false, 0);
        l.show();
        let tb = self.toast_box.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(4000), move || {
            tb.remove(&l);
            glib::ControlFlow::Break
        });
    }

    pub fn set_tab_title(&self, bid: i64, title: &str) {
        if let Some(tab) = self.tab_by_id(bid) {
            *tab.title.borrow_mut() = title.to_string();
            // 全文 set_text：tab 头宽度由 width_chars 统一，ellipsize 截显
            tab.label.set_text(if title.is_empty() { "新标签" } else { &title });
            if self.is_active(&tab) {
                let shown: String = title.chars().take(16).collect();
                self.window.set_title(&format!("{shown} — X1 Browser"));
            }
        }
    }

    pub fn set_tab_url(&self, bid: i64, url: &str) {
        if let Some(tab) = self.tab_by_id(bid) {
            *tab.url.borrow_mut() = url.to_string();
            if url.starts_with("data:") {
                tab.entry.set_text("");
            } else {
                tab.entry.set_text(url);
            }
            // 星标随当前 URL 刷新
            let starred = self.bookmarks.contains(url);
            tab.star.set_label(if starred { "★" } else { "☆" });
        }
    }

    // ============ 快捷键与操作 ============

    pub fn focus_entry(&self) {
        if let Some(tab) = self.current_tab() {
            tab.entry.grab_focus();
            tab.entry.select_region(0, -1);
        }
    }

    pub fn toggle_fullscreen(&self) {
        if self.fullscreen.get() {
            self.window.unfullscreen();
            self.fullscreen.set(false);
        } else {
            self.window.fullscreen();
            self.fullscreen.set(true);
        }
    }

    pub fn zoom(&self, delta: f64) {
        if let Some(b) = self.cur_browser() {
            let host = b.host().expect("host");
            let cur = host.zoom_level();
            host.set_zoom_level((cur + delta).clamp(-5.0, 5.0));
        }
    }

    pub fn zoom_reset(&self) {
        if let Some(b) = self.cur_browser() {
            b.host().expect("host").set_zoom_level(0.0);
        }
    }

    pub fn go_back(&self) {
        if let Some(b) = self.cur_browser() {
            b.go_back();
        }
    }
    pub fn go_forward(&self) {
        if let Some(b) = self.cur_browser() {
            b.go_forward();
        }
    }
    pub fn reload_current(&self) {
        if let Some(b) = self.cur_browser() {
            if b.is_loading() != 0 {
                b.stop_load();
            } else {
                b.reload();
            }
        }
    }
    pub fn quit_current_tab(&self) {
        if let Some(b) = self.cur_browser() {
            b.host().expect("host").close_browser(0);
        }
    }

    /// GTK 层快捷键处理。返回 true 表示已消费。
    pub fn handle_shortcut(&self, vk: i32, ctrl: bool, alt: bool, shift: bool) -> bool {
        if ctrl && !alt {
            match vk {
                0x54 => { let hp = self.prefs.borrow().homepage.clone(); self.new_tab(&hp); true } // Ctrl+T
                0x57 => { self.quit_current_tab(); true }                    // Ctrl+W
                0x51 => { self.quit(true); true }                            // Ctrl+Q
                0x4C => { self.focus_entry(); true }                         // Ctrl+L
                0x44 => {                                                    // Ctrl+D 收藏
                    if let Some(t) = self.current_tab() {
                        self.toggle_bookmark_current(&t);
                    }
                    true
                }
                0x52 => { self.reload_current(); true }                      // Ctrl+R
                0x30 => { self.zoom_reset(); true }                          // Ctrl+0
                0xBB | 0x3D => { self.zoom(0.25); true }                     // Ctrl+=
                0xBD | 0x2D => { self.zoom(-0.25); true }                    // Ctrl+-
                0x09 => {                                                    // Ctrl(+Shift)+Tab
                    let n = self.notebook.n_pages();
                    if n > 1 {
                        let cur = self.notebook.current_page().unwrap_or(0);
                        let next = if shift { (cur + n - 1) % n } else { (cur + 1) % n };
                        self.notebook.set_current_page(Some(next));
                    }
                    true
                }
                _ => false,
            }
        } else if alt && !ctrl {
            match vk {
                0x25 => { self.go_back(); true }    // Alt+Left
                0x27 => { self.go_forward(); true } // Alt+Right
                _ => false,
            }
        } else if !ctrl && !alt {
            match vk {
                0x74 => { self.reload_current(); true }    // F5
                0x7A => { self.toggle_fullscreen(); true } // F11
                _ => false,
            }
        } else {
            false
        }
    }

    pub fn quit(&self, force: bool) {
        // 克隆后遍历：借用必须立刻释放——close_browser 会同步回调
        // on_before_close → tab_closed → tabs.borrow_mut()，持有借
        // 用遍历会触发 RefCell 双重借用 panic（实测：点 ✕ 关闭即崩）
        for tab in self.clone_tabs() {
            if let Some(b) = tab.browser.borrow().as_ref() {
                b.host().expect("host").close_browser(force as _);
            }
        }
    }

    pub fn tab_closed(&self, bid: i64) {
        let Some(tab) = self
            .tabs
            .borrow()
            .iter()
            .find(|t| t.bid.get() == bid)
            .cloned()
        else {
            return;
        };
        self.tabs.borrow_mut().retain(|t| !Rc::ptr_eq(t, &tab));
        self.update_tab_layout();
        if let Some(page) = self.notebook.page_num(&tab.page()) {
            self.notebook.remove_page(Some(page));
        }
        // 关闭引发的 current 回退：若落在伪"+"页，挪回显示序最后的真标签
        //（伪页只是视觉占位，永不作 current）
        if !self.tabs.borrow().is_empty() {
            let fake = self.fake_page.borrow().clone();
            let cur_page = self
                .notebook
                .current_page()
                .and_then(|i| self.notebook.nth_page(Some(i)));
            let on_fake = match (&fake, &cur_page) {
                (Some(f), Some(c)) => f == c,
                _ => false,
            };
            if on_fake {
                let mut best: Option<u32> = None;
                for t in self.tabs.borrow().iter() {
                    if let Some(p) = t.head.borrow().clone() {
                        if let Some(idx) = self.notebook.page_num(&p) {
                            if best.map_or(true, |b| idx > b) {
                                best = Some(idx);
                            }
                        }
                    }
                }
                if let Some(idx) = best {
                    self.notebook.set_current_page(Some(idx));
                }
            }
        }
        if self.tabs.borrow().is_empty() {
            gtk::main_quit();
        }
    }

    /// 伪"+"tab 钉在 tab 流末尾（新建后调用；初始 tab 在伪 tab 之后创建，
    /// 不钉会被顶到手柄旁）
    pub fn pin_fake_tab(&self) {
        let fp = self.fake_page.borrow().clone();
        if let Some(f) = fp {
            let n = self.notebook.n_pages();
            if let Some(idx) = self.notebook.page_num(&f) {
                if idx != n - 1 {
                    self.notebook.reorder_child(&f, Some(n - 1));
                }
            }
        }
    }

    /// tab 布局刷新（开/关标签、窗口缩放时调用）：统一分配 tab 头宽度
    pub fn update_tab_layout(&self) {
        self.apply_tab_sizes();
    }

    /// 设置对话框
    pub fn open_prefs_dialog(&self) {
        let dlg = gtk::Dialog::with_buttons(
            Some("设置"),
            Some(&self.window),
            gtk::DialogFlags::MODAL,
            &[("取消", gtk::ResponseType::Cancel), ("保存", gtk::ResponseType::Ok)],
        );
        dlg.set_default_size(480, -1);

        // 借值后立刻 clone 释放：dlg.run() 是嵌套主循环，持有 RefCell
        // 借用跨过它，保存时 borrow_mut 会双借 panic（实测点保存即崩）
        let prefs = self.prefs.borrow().clone();

        // ---- 两列 Grid 布局：标签列右对齐 + 控件列伸展，分组标题 ----
        let grid = gtk::Grid::new();
        grid.set_column_spacing(12);
        grid.set_row_spacing(8);
        grid.set_margin(18);
        let area = dlg.content_area();
        area.pack_start(&grid, true, true, 0);

        let mut row = 0i32;
        let section = |g: &gtk::Grid, r: i32, t: &str| {
            let l = gtk::Label::new(None);
            l.set_markup(&format!("<b>{t}</b>"));
            l.set_halign(gtk::Align::Start);
            l.set_margin_top(if r > 0 { 10 } else { 0 });
            g.attach(&l, 0, r, 2, 1);
        };
        let lbl = |t: &str| -> gtk::Label {
            let l = gtk::Label::new(Some(t));
            l.set_halign(gtk::Align::End);
            l
        };

        // ―― 常规 ――
        section(&grid, row, "常规"); row += 1;
        grid.attach(&lbl("搜索引擎："), 0, row, 1, 1);
        let engine = gtk::ComboBoxText::new();
        engine.append_text("必应 (bing)");
        engine.append_text("百度 (baidu)");
        engine.set_active(if prefs.search_engine == "baidu" { Some(1) } else { Some(0) });
        engine.set_hexpand(true);
        engine.set_halign(gtk::Align::Fill);
        grid.attach(&engine, 1, row, 1, 1); row += 1;

        grid.attach(&lbl("主页："), 0, row, 1, 1);
        let home = gtk::Entry::new();
        home.set_text(&prefs.homepage);
        home.set_placeholder_text(Some("about:start 或任意网址"));
        home.set_hexpand(true);
        grid.attach(&home, 1, row, 1, 1); row += 1;

        grid.attach(&lbl("新标签页："), 0, row, 1, 1);
        let auto = gtk::CheckButton::with_label("打开后自动切换过去");
        auto.set_active(prefs.auto_switch_new_tab);
        grid.attach(&auto, 1, row, 1, 1); row += 1;

        grid.attach(&lbl("下载："), 0, row, 1, 1);
        let ask_dl = gtk::CheckButton::with_label("每次下载前询问保存位置");
        ask_dl.set_active(prefs.ask_download_path);
        grid.attach(&ask_dl, 1, row, 1, 1); row += 1;

        grid.attach(&lbl("默认下载目录："), 0, row, 1, 1);
        let dl_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let dl_dir = gtk::Entry::new();
        dl_dir.set_text(&prefs.download_dir);
        dl_dir.set_hexpand(true);
        let dl_browse = gtk::Button::with_label("浏览…");
        {
            let dlg2 = dlg.clone();
            let entry2 = dl_dir.clone();
            dl_browse.connect_clicked(move |_| {
                let fd = gtk::FileChooserDialog::new(
                    Some("选择下载目录"),
                    Some(&dlg2),
                    gtk::FileChooserAction::SelectFolder,
                );
                fd.add_buttons(&[
                    ("取消", gtk::ResponseType::Cancel),
                    ("选择", gtk::ResponseType::Accept),
                ]);
                if fd.run() == gtk::ResponseType::Accept {
                    if let Some(p) = fd.filename() {
                        entry2.set_text(&p.to_string_lossy());
                    }
                }
                unsafe { fd.destroy(); }
            });
        }
        dl_row.pack_start(&dl_dir, true, true, 0);
        dl_row.pack_start(&dl_browse, false, false, 0);
        grid.attach(&dl_row, 1, row, 1, 1); row += 1;

        // ―― 外观 ――
        section(&grid, row, "外观"); row += 1;
        let spin = |val: f64, min: f64, max: f64| -> gtk::SpinButton {
            let s = gtk::SpinButton::with_range(min, max, 10.0);
            s.set_value(val);
            s
        };
        grid.attach(&lbl("标签头最窄宽度："), 0, row, 1, 1);
        let wmin_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let wmin = spin(prefs.tab_min_width as f64, 60.0, 400.0);
        let wmin_u = gtk::Label::new(Some("px"));
        wmin_u.set_opacity(0.6);
        wmin_box.pack_start(&wmin, false, false, 0);
        wmin_box.pack_start(&wmin_u, false, false, 0);
        grid.attach(&wmin_box, 1, row, 1, 1); row += 1;
        grid.attach(&lbl("标签头最宽宽度："), 0, row, 1, 1);
        let wmax_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let wmax = spin(prefs.tab_max_width as f64, 160.0, 1000.0);
        let wmax_u = gtk::Label::new(Some("px"));
        wmax_u.set_opacity(0.6);
        wmax_box.pack_start(&wmax, false, false, 0);
        wmax_box.pack_start(&wmax_u, false, false, 0);
        grid.attach(&wmax_box, 1, row, 1, 1); row += 1;

        // ―― 隐私与缓存 ――
        section(&grid, row, "隐私与缓存"); row += 1;
        grid.attach(&lbl("缓存位置："), 0, row, 1, 1);
        let mem_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let mem = gtk::CheckButton::with_label("写入内存（隐私模式）");
        mem.set_tooltip_text(Some(
            "开启：缓存与登录数据放内存，网址零落盘，重启浏览器即清空（需重新登录）。\n关闭：写入磁盘，保留登录态，但磁盘会留访问痕迹。\n切换重启生效。",
        ));
        mem.set_active(prefs.cache_backend != "disk");
        mem_box.pack_start(&mem, false, false, 0);
        grid.attach(&mem_box, 1, row, 1, 1); row += 1;

        grid.attach(&lbl("内存缓存上限："), 0, row, 1, 1);
        let quota = gtk::Scale::with_range(gtk::Orientation::Horizontal, 256.0, 8192.0, 128.0);
        quota.set_value(prefs.cache_quota_mb as f64);
        quota.set_hexpand(true);
        quota.set_draw_value(true);
        grid.attach(&quota, 1, row, 1, 1); row += 1;

        let (shm_total, shm_avail) = shm_size_mb();
        let shm_hint = gtk::Label::new(Some(&format!(
            "实测 /dev/shm：{} MB 总量 / {} MB 可用。超出可用量的配额实际不可达；如需更大容量请先用 root 扩容。",
            shm_total, shm_avail
        )));
        shm_hint.set_opacity(0.6);
        shm_hint.set_halign(gtk::Align::Start);
        shm_hint.set_wrap(true);
        shm_hint.set_xalign(0.0);
        grid.attach(&shm_hint, 1, row, 1, 1); row += 1;

        let grow_btn = gtk::Button::with_label("root 扩容至 8G");
        grow_btn.set_tooltip_text(Some(
            "弹出系统授权框输入 root 密码执行 remount（密码不落盘）；\n成功后重启浏览器生效",
        ));
        grow_btn.set_halign(gtk::Align::End);
        grid.attach(&grow_btn, 1, row, 1, 1); row += 1;
        {
            let dlg2 = dlg.clone();
            grow_btn.connect_clicked(move |_| {
                // 本机 sudo 被麒麟安全策略裁剪（setuid 报"有效用户 ID 不是 0"），
                // su 又强制 tty——唯一可用通道是 pkexec（UKUI polkit 图形授权，
                // 弹系统密码框输 root 密码）。异步等结果，不冻 UI。
                const MANUAL_CMD: &str = "mount -o remount,size=8G /dev/shm";
                let msg_text = |ok: bool, detail: &str| -> String {
                    if ok {
                        "扩容成功，重启浏览器后生效".to_string()
                    } else {
                        format!("执行失败（{detail}）。\n可在 root 终端手动执行：\n{MANUAL_CMD}")
                    }
                };
                let spawned = std::process::Command::new("pkexec")
                    .args(["mount", "-o", "remount,size=8G", "/dev/shm"])
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn();
                let popup = |parent: &gtk::Dialog, ok: bool, text: String| {
                    let m = gtk::MessageDialog::new(
                        Some(parent),
                        gtk::DialogFlags::MODAL,
                        if ok { gtk::MessageType::Info } else { gtk::MessageType::Error },
                        gtk::ButtonsType::Ok,
                        &text,
                    );
                    m.run();
                    m.close();
                };
                match spawned {
                    Err(e) => popup(&dlg2, false, msg_text(false, &format!("无法启动 pkexec: {e}"))),
                    Ok(mut child) => {
                        let dlg3 = dlg2.clone();
                        // 轮询等待（用户在系统弹窗输密码期间保持 UI 响应）
                        glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
                            match child.try_wait() {
                                Ok(Some(st)) => {
                                    let ok = st.success();
                                    let detail = if ok {
                                        String::new()
                                    } else {
                                        format!("退出码 {}", st.code().unwrap_or(-1))
                                    };
                                    popup(&dlg3, ok, msg_text(ok, &detail));
                                    glib::ControlFlow::Break
                                }
                                Ok(None) => glib::ControlFlow::Continue,
                                Err(e) => {
                                    popup(&dlg3, false, msg_text(false, &e.to_string()));
                                    glib::ControlFlow::Break
                                }
                            }
                        });
                    }
                }
            });
        }

        area.show_all();
        let resp = dlg.run();
        if resp == gtk::ResponseType::Ok {
            let mut p = self.prefs.borrow_mut();
            p.auto_switch_new_tab = auto.is_active();
            p.search_engine = if engine.active() == Some(1) { "baidu".into() } else { "bing".into() };
            let h = home.text().to_string();
            if !h.trim().is_empty() {
                p.homepage = h.trim().to_string();
            }
            let (mut nmin, mut nmax) = (wmin.value_as_int(), wmax.value_as_int());
            if nmin < 60 { nmin = 60; }
            if nmax < 160 { nmax = 160; }
            if nmin >= nmax { nmin = (nmax * 7 / 10).max(60); }
            p.tab_min_width = nmin;
            p.tab_max_width = nmax;
            p.cache_backend = if mem.is_active() { "memory".into() } else { "disk".into() };
            let q = quota.value() as u32;
            p.cache_quota_mb = q.clamp(256, 16384);
            p.ask_download_path = ask_dl.is_active();
            let d = dl_dir.text().to_string();
            if !d.trim().is_empty() && std::path::Path::new(d.trim()).is_dir() {
                p.download_dir = d.trim().to_string();
            }
            p.save();
            drop(p); // 释放借用后再操作 UI
            self.apply_tab_widths(); // 宽度设置即时生效
        }
        dlg.close();
    }
}

/// /dev/shm 实测（总量, 可用），MB；失败返回 (0,0)
/// 壳层下载地址安全校验：仅 http/https 且拒绝内网/环回/保留地址
/// 默认目录下的不冲突路径：存在同名则 name(1).ext、name(2).ext…
fn unique_path(dir: &str, filename: &str) -> String {
    let p = std::path::Path::new(dir).join(filename);
    if !p.exists() {
        return p.to_string_lossy().to_string();
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    for i in 1..1000 {
        let cand = format!("{dir}/{}({i}){ext}", stem);
        if !std::path::Path::new(&cand).exists() {
            return cand;
        }
    }
    p.to_string_lossy().to_string() // 兜底覆盖
}

fn url_allowed(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    let h = u.host_str().unwrap_or("").trim_end_matches('.').to_lowercase();
    if h.is_empty() || h == "localhost" || h.ends_with(".local") || h.ends_with(".internal") {
        return false;
    }
    h.parse::<std::net::IpAddr>().map_or(true, |ip| !(ip.is_loopback()
        || ip.is_unspecified()
        || matches!(ip, std::net::IpAddr::V4(v) if v.is_private() || v.is_link_local() || v.is_broadcast())
        || matches!(ip, std::net::IpAddr::V6(v) if v.is_unspecified() || v.segments()[0] & 0xfe00 == 0xfc00)))
}

fn shm_size_mb() -> (u64, u64) {    // statfs /dev/shm：f_blocks*f_bsize 总量，f_bavail*f_bsize 可用
    use std::mem::zeroed;
    #[repr(C)]
    struct StatFs {
        f_type: i64, f_bsize: i64, f_blocks: u64, f_bfree: u64, f_bavail: u64,
        f_files: u64, f_ffree: u64, f_fsid: [i32; 2], f_namelen: i64,
        f_frsize: i64, f_flags: i64, f_spare: [i64; 4],
    }
    extern "C" {
        fn statfs(path: *const std::os::raw::c_char, buf: *mut StatFs) -> i32;
    }
    unsafe {
        let mut st: StatFs = zeroed();
        let path = b"/dev/shm\0";
        if statfs(path.as_ptr() as *const _, &mut st) == 0 {
            let bs = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
            (st.f_blocks * bs / 1048576, st.f_bavail * bs / 1048576)
        } else {
            (0, 0)
        }
    }
}

impl Tab {
    /// 该标签的 notebook page widget（工具栏+内容的 VBox；host 的直接父容器）
    fn page(&self) -> gtk::Widget {
        self.host.parent().expect("page hierarchy")
    }

    fn cef_host(&self) -> Option<BrowserHost> {
        self.browser.borrow().as_ref().and_then(|b| b.host())
    }

    // ---- IME：GTK IMContext 事件 → CEF IME API ----

    /// 上屏：fcitx 提交的最终文本送进网页输入框。
    /// 注：CEF 原生 ime_commit_text 在 OSR（headless ozone）实测不落字，
    /// 走 JS insertText（对 input/textarea/contenteditable 均有效，
    /// 与右键菜单粘贴同款通道，保留 undo 栈）。
    pub fn ime_commit(&self, text: &str) {
        let Some(b) = self.browser.borrow().clone() else { return };
        let esc = text.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(function(){{var el=document.activeElement;if(!el)return;\
             if(el.isContentEditable||/^(INPUT|TEXTAREA)$/.test(el.tagName))\
             {{document.execCommand('insertText',false,'{esc}');}}}})()"
        );
        b.main_frame()
            .expect("main frame")
            .execute_java_script(Some(&CefString::from(js.as_str())), Some(&CefString::from("ime-commit")), 0);
    }

    /// 组合文本：preedit（拼音串）inline 显示在网页光标处（带下划线）。
    /// cursor_bytes 是 GTK 给的 UTF-8 字节偏移，换算为字符偏移给 CEF。
    pub fn ime_preedit(&self, text: &str, cursor_bytes: i32) {
        let Some(h) = self.cef_host() else { return };
        let n = text.chars().count() as u32;
        let caret = if cursor_bytes <= 0 {
            0
        } else {
            text[..(cursor_bytes as usize).min(text.len())]
                .chars()
                .count() as u32
        };
        // 整段一条实线下划线（color=0 让网页用默认前景色）
        let ul = CompositionUnderline {
            size: std::mem::size_of::<sys::_cef_composition_underline_t>(),
            range: Range { from: 0, to: n },
            color: 0,
            background_color: 0,
            thick: 0,
            style: CompositionUnderlineStyle::SOLID,
        };
        h.ime_set_composition(
            Some(&CefString::from(text)),
            Some(&[ul]),
            None,
            Some(&Range { from: caret, to: caret }),
        );
    }

    /// 结束组合（未上屏），清掉网页里的 preedit 残留
    pub fn ime_cancel(&self) {
        if let Some(h) = self.cef_host() {
            h.ime_cancel_composition();
        }
    }

    /// 视图坐标 → 屏幕坐标（右键菜单等宿主外弹层定位用）
    pub fn view_to_screen(&self, vx: i32, vy: i32) -> (i32, i32) {
        let Some(w) = self.host.window() else { return (-1, -1) };
        let (_, ox, oy) = w.origin();
        (ox + vx, oy + vy)
    }

    /// 把网页光标位置（视图坐标 + 字符高）报给 IMContext，fcitx 候选窗跟随。
    /// 数据来源：JS 光标跟踪器（console 通道）与 CEF 组合范围回调。
    /// GTK 约定：Rectangle = 光标行的**顶部区域**（top + 行高），fcitx 取
    /// top+height 作为锚点下缘停靠候选窗（与 GtkEntry 行为一致、紧贴文字）。
    /// 实测两个反例都偏一行：传屏幕绝对坐标（fcitx 再加窗口原点）、
    /// 传底部点当 y（fcitx 再加一次 height）。
    /// 视图坐标 → toplevel 相对坐标的差值 = host 在窗口内的分配偏移。
    pub fn ime_caret_view(&self, x: i32, y: i32, h: i32) {
        // host（DrawingArea）在 toplevel 中的偏移：标签条+工具栏高度
        let Some(win) = self.host.toplevel() else { return };
        let (dx, dy) = self
            .host
            .translate_coordinates(&win, 0, 0)
            .unwrap_or((0, 0));
        let hh = if h > 0 { h } else { 16 };
        if std::env::var("LITE_IME_LOG").is_ok() {
            println!("[ime] cursor_loc view=({x},{y}) host_off=({dx},{dy}) -> toplevel_rel=({}, {})", x + dx, y + dy);
        }
        self.imctx.set_cursor_location(&gtk::gdk::Rectangle::new(
            x + dx,
            y + dy, // 光标行顶部（fcitx 自己 + height 得到下缘）
            1,
            hh,
        ));
    }
}

/// 坐标命中测试：返回 notebook 坐标系下 (tab 序号, browser id) 所在的标签
/// 坐标命中测试（屏幕坐标系）：返回屏幕坐标 (rx, ry) 所在的标签。
/// scrollable 后事件 window 不再是 notebook 自己的 window，事件坐标
/// 系不统一，统一用屏幕坐标比较：label 屏幕位置 = nb window origin +
/// label 在 nb 中的偏移。
fn tab_hit_test(nb: &gtk::Notebook, rx: f64, ry: f64) -> Option<(usize, i64)> {
    let tabs = with_shell(|s| s.clone_tabs())?;
    let Some(nb_win) = nb.window() else { return None };
    let (_, nox, noy) = nb_win.origin();
    for (idx, t) in tabs.iter().enumerate() {
        let Some(page) = t.head.borrow().clone() else { continue };
        let Some(label) = nb.tab_label(&page) else { continue };
        let Some((hx, hy)) = label.translate_coordinates(nb, 0, 0) else { continue };
        let a = label.allocation();
        let (lx, ly) = ((nox + hx) as f64, (noy + hy) as f64);
        if rx >= lx && rx < lx + a.width() as f64 && ry >= ly && ry < ly + a.height() as f64 {
            return Some((idx, t.bid.get()));
        }
    }
    // 伪"+"tab 头命中（Button 头的跨 window translate 不稳，用最后真
    // tab 右缘起 48px 区间近似；bid=-1 供中/右键过滤与空白判定排除）
    let mut right_edge: Option<(f64, f64, f64)> = None;
    for t in tabs.iter() {
        let Some(page) = t.head.borrow().clone() else { continue };
        let Some(label) = nb.tab_label(&page) else { continue };
        let Some((hx, hy)) = label.translate_coordinates(nb, 0, 0) else { continue };
        let a = label.allocation();
        let edge = (nox + hx + a.width()) as f64;
        if right_edge.map_or(true, |(x, _, _)| edge > x) {
            right_edge = Some((
                edge,
                (noy + hy) as f64,
                (noy + hy + a.height()) as f64,
            ));
        }
    }
    if let Some((rx0, ry0, ry1)) = right_edge {
        if rx >= rx0 - 2.0 && rx <= rx0 + 48.0 && ry >= ry0 - 2.0 && ry <= ry1 + 2.0 {
            return Some((usize::MAX, -1));
        }
    }
    None
}
