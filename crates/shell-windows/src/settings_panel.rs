//! 设置抽屉的面板：五张分组卡片（常规 / 缓存与下载 / 浏览器标识 / 广告过滤 / 隐私与性能）组成的表单，
//! 底下一条固定的底栏（保存 / 取消）。表单里改的是草稿，点了「保存」才写进设置、关抽屉；
//! 关抽屉、Esc、「取消」都是丢掉改动。
//! 保存后马上生效的：主页、搜索引擎、浏览器标识（已开的标签不重载页面，之后的请求就用新的）、
//! 记不记历史、收藏栏的显示方式、后台标签休眠的时长。缓存模式、磁盘缓存大小、数据目录要重启才生效。
//!
//! 和 macOS 版的差别只在控件：下拉是系统弹出菜单，输入框是系统的编辑控件，其余（复选框、滑块、
//! 按钮、分组卡片、站点列表）由壳自绘。纵向重排是每次按状态从头再算一遍（见 [`SettingsPanel::compute`]），
//! 不是挪视图，所以拉宽再拉窄不会漂移。
//!
//! 排版守两条规矩，往卡片里加东西时不用操心放不放得下：
//! · 卡片多高由卡片里的内容算出来（见 [`CardContent::height`]）：最低的一样东西到哪儿，卡片就到哪儿，
//!   不另写卡片的高度；
//! · 文字只画在自己的矩形里：折行的说明只画矩形里放得下的行数（见 [`draw_note`]），一行的文字放不下
//!   就截成「…」（见 [`draw_text`]）。矩形都在卡片里，文字就在卡片里。
//! 两条规矩各有单元测试把各种状态都扫一遍（`every_card_holds_its_own_content…` 一组），改了排版跑一下。

use crate::drawer::{contains, Msg, Panel, Rect};
use crate::fields::{self, Field, Hooks, Key};
use crate::gfx::{self, Canvas, Font, Painter};
use crate::scroll::Scroll;
use crate::shell;
use crate::site_list::{self, SiteList};
use crate::win::Scale;
use lite_core::cache::{quota_label, quota_step, QUOTA_STEPS};
use lite_core::site_list::parse_input;
use lite_core::ua::Preset;
use lite_core::whitelist;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, HBRUSH, HDC};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

pub const FOOTER_H: f32 = 52.0;
/// 卡片离内容区左右两边的距离、卡片里的留白、控件列的横坐标
pub const CARD_X: f32 = 20.0;
pub const CARD_PAD: f32 = 14.0;
pub const CARD_CTRL_X: f32 = 170.0;
/// 「规则订阅」的输入框左缘：订阅地址长，标签只占四个字，剩下的宽度都给输入框
const SUBS_CTRL_X: f32 = 86.0;
/// 控件列的宽度（卡片 400 宽时）
pub const CARD_CTRL_W: f32 = 216.0;
// 表单顶部留白、卡片之间的间距、最后一张卡片下方的留白
pub const FORM_TOP: f32 = 16.0;
pub const CARD_GAP: f32 = 12.0;
pub const FORM_BOTTOM: f32 = 4.0;
/// 卡片标题下面第一行的位置
const ROW0: f32 = 36.0;
/// 行标签、复选框文字的字号；说明文字的字号
const PX: f32 = 12.5;
const NOTE_PX: f32 = 11.0;
/// 广告过滤的状态行折成多行时，第一行之后每行占的高度
const STATUS_LINE_H: f32 = 18.0;
const CHECK: f32 = 16.0;
/// 滑块右边的文字、「浏览…」按钮的宽，以及它们在控件列右边占掉的位置
const SIDE_W: f32 = 72.0;
const SIDE_ROOM: f32 = 86.0;
/// 滑块拇指的半径
const THUMB: f32 = 6.0;
/// 底栏按钮，离右边 20，取消离保存 8
const BTN_W: f32 = 80.0;
const BTN_H: f32 = 30.0;
const FOOTER_EDGE: f32 = 20.0;
/// 「自定义版本」的版本号输入框
const UA_CUSTOM_W: f32 = 52.0;

const ACCENT: gfx::Color = gfx::rgb(0x1A, 0x73, 0xE8);
const ACCENT_HOVER: gfx::Color = gfx::rgb(0x17, 0x66, 0xD2);
const WHITE: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);
const TEXT: gfx::Color = gfx::rgb(0x20, 0x21, 0x24);
/// 卡片标题、说明文字、关着的控件
const HEADER: gfx::Color = gfx::rgb(0x6B, 0x6B, 0x6B);
const NOTE: gfx::Color = gfx::rgb(0x7A, 0x7A, 0x7A);
/// 说明里的警告（设置的数据目录这次没用上）
const WARN: gfx::Color = gfx::rgb(0xB4, 0x52, 0x00);
const OFF: gfx::Color = gfx::rgb(0x9A, 0x9A, 0x9A);
const CARD_BG: gfx::Color = gfx::rgb(0xF7, 0xF8, 0xFA);
const CARD_BORDER: gfx::Color = gfx::rgb(0xEA, 0xED, 0xF0);
const CHECK_BORDER: gfx::Color = gfx::rgb(0xB8, 0xB8, 0xB8);
const FIELD_BORDER: gfx::Color = gfx::rgb(0xC4, 0xC7, 0xCB);
const HOVER_BG: gfx::Color = gfx::rgb(0xE8, 0xEA, 0xED);
const BTN_BG: gfx::Color = gfx::rgb(0xF1, 0xF3, 0xF4);
const BTN_BORDER: gfx::Color = gfx::rgb(0xC4, 0xC7, 0xCB);
const TRACK: gfx::Color = gfx::rgb(0xE0, 0xE0, 0xE0);
const FOOTER_LINE: gfx::Color = gfx::rgb(0xE6, 0xE6, 0xE6);

mod glyph {
    /// 下拉箭头
    pub const CHEVRON: u32 = 0xE70D;
}

/// 五张卡片，从上到下
const TITLES: [&str; 5] = ["常规", "缓存与下载", "浏览器标识", "广告过滤", "隐私与性能"];

/// 浏览器标识下拉的标题：每次打开设置都按注册表里的版本重算，不缓存进程级旧标题
fn ua_titles() -> Vec<String> {
    lite_core::ua::preset_titles_now(&shell::installed_browsers_now())
}

/// 表单里点得着的东西
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ctl {
    AutoSwitch,
    NewTabLinks,
    BookmarkBar,
    BookmarkAutoHide,
    Engine,
    Homepage,
    Cache,
    Slider,
    /// 数据目录（页面引擎放磁盘缓存和站点数据的目录）和它的「浏览…」。只有磁盘模式才有
    DataDir,
    DataBrowse,
    DownloadDir,
    Browse,
    AskDownload,
    Ua,
    UaCustom,
    UaSites,
    AdblockEnabled,
    AdblockSubs,
    AdblockRules,
    AdblockUpdate,
    /// 过滤类型（图片 / 脚本 / 音视频 / 其它请求 / 隐藏页面元素）
    AdblockTypeImage,
    AdblockTypeScript,
    AdblockTypeMedia,
    AdblockTypeOther,
    AdblockTypeHide,
    /// 广告过滤白名单（站点列表）
    AdblockWhitelist,
    TabSleep,
    PersistCookies,
    PersistLocalstorage,
    HistoryEnabled,
    Whitelist,
    Blacklist,
    BlacklistKeep,
    Save,
    Cancel,
}

/// 此刻的几何（内容区坐标）。卡片带着滚动，底栏不带
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// 滚动区：表单在这一块里上下滚
    pub view: Rect,
    /// 表单内容有多高
    pub content_h: f32,
    /// 五张卡片的矩形
    pub cards: [Rect; 5],
    /// 点得着的控件的位置。没显示的不在这里（没选「自定义版本」时的版本号输入框）
    pub ctl: Vec<(Ctl, Rect)>,
    // 只是文字的地方：磁盘模式下滑块右边的「1 GB」、内存模式下「缓存大小」那一行的说明、几个小标题、几段说明、广告过滤的状态行
    pub slider_label: Rect,
    pub note_cache: Rect,
    pub note_data: Rect,
    pub label_ua: Rect,
    pub note_ua: Rect,
    pub label_subs: Rect,
    pub status_ad: Rect,
    /// 状态行折成了几行：更新出错时那一行是「地址：原因」，一行放不下
    pub status_lines: usize,
    pub note_ad: Rect,
    pub label_types: Rect,
    pub label_awl: Rect,
    pub note_awl: Rect,
    pub note_sleep: Rect,
    pub label_wl: Rect,
    pub note_wl: Rect,
    pub label_bl: Rect,
    pub note_bl: Rect,
}

impl Layout {
    pub fn rect(&self, ctl: Ctl) -> Option<Rect> {
        self.ctl.iter().find(|(c, _)| *c == ctl).map(|(_, r)| *r)
    }
}

/// 纵向重排的纯计算：各张卡片（已经知道各自多高）自上而下的位置，以及表单总高。`gaps[i]` 是第 i 张卡片下方留的空隙
pub fn stack_cards(heights: &[f32], gaps: &[f32]) -> (Vec<f32>, f32) {
    let mut y = FORM_TOP;
    let mut ys = Vec::with_capacity(heights.len());
    for (h, gap) in heights.iter().zip(gaps) {
        ys.push(y);
        y += h + gap;
    }
    (ys, y)
}

/// 一张卡片里的内容，坐标以卡片自己的左上角为原点
#[derive(Default)]
struct CardContent {
    /// 点得着的控件：输入框、下拉、复选框、站点列表
    ctl: Vec<(Ctl, Rect)>,
    /// 只是文字的地方：小标题、说明、状态行。不是控件，但一样要收在卡片里
    text: Vec<Rect>,
}

/// 卡片下边的留白：最后一样是控件时留这么多；是说明时少留一点（说明的矩形本来就比两行文字宽裕）
const CARD_BOTTOM: f32 = 20.0;
const NOTE_BOTTOM: f32 = 14.0;

impl CardContent {
    fn add(&mut self, ctl: Ctl, r: Rect) {
        self.ctl.push((ctl, r));
    }

    /// 记下一段文字的位置；原样返回，调用方留着画
    fn text(&mut self, r: Rect) -> Rect {
        self.text.push(r);
        r
    }

    /// 卡片该有多高：最低的一样东西的下沿，加上下边的留白。
    /// 卡片的高度只从这里来，不另写一个数——加一行、加一句说明，卡片自己跟着长高
    fn height(&self) -> f32 {
        let ctl = self.ctl.iter().map(|(_, r)| r.1 + r.3).fold(0.0, f32::max);
        let text = self.text.iter().map(|r| r.1 + r.3).fold(0.0, f32::max);
        if text > ctl { text + NOTE_BOTTOM } else { ctl + CARD_BOTTOM }
    }
}

/// 磁盘模式下「缓存与下载」卡里数据目录那一块（一行 + 一句说明）占的高度：这一张卡片再往下的各行跟着下移。
/// 卡片自己的高度不用它，由内容算（见 [`CardContent::height`]）
const DATA_SECTION_H: f32 = 54.0;

/// 滑块上的位置（0 最左、1 最右）和「磁盘缓存大小」（MB）互相换算：滑块只在档位之间跳（见 [`QUOTA_STEPS`]）
fn slider_pos(mb: u32) -> f32 {
    quota_step(mb) as f32 / (QUOTA_STEPS.len() - 1) as f32
}

/// 内存模式下「缓存大小」这一行的说明：缓存在内存里，由页面引擎自适应，没有可设的上限。
/// 默认抽屉宽度下控件列 216 宽，这句话放得下；抽屉拉到最窄时和同一列的其它控件一样被截成「由页面引擎自…」
const CACHE_NOTE: &str = "由页面引擎自适应";

/// 磁盘模式下「数据目录」下面的一句说明。页面引擎不能只把缓存挪走：磁盘缓存和站点数据（登录态）在同一个
/// 目录里，这一行换的是整个目录。默认抽屉宽度下卡片里放得下；窄了截成「…」，不折行
const DATA_NOTE: &str = "缓存和登录态都存在这里，重启后生效；原目录的登录态不搬过来";
/// 设置里的目录这次启动用不了（见 [`shell::data_dir_fallback`]）：这次用的是默认目录，说明换成这句
const DATA_WARN: &str = "⚠ 这个目录用不了（盘没插上？没有写权限？），这次用的是默认目录";

/// 折行的说明文字一行多高
const NOTE_LINE_H: f32 = 15.0;
/// 折行的几段说明。位置在 [`Layout`] 里，字在这里：画的时候和检查排版的时候用的都是这一份
const NOTE_UA: &str = "兼容站点自动使用系统标识（解决 Cloudflare 验证）；其余站点按上方标识";
const NOTE_AD: &str = "规则更新后对新打开的标签生效";
const NOTE_AWL: &str = "对白名单站点不启用广告过滤（自动包含子域名）";
const NOTE_SLEEP: &str = "超过设定时长没看或内存紧张时释放页面内存，切回时重新加载；播放音视频的标签不会休眠";
const NOTE_WL: &str = "清空历史 / 清除 Cookie 与缓存时保留这些域名；*. 开头包含所有子域名";
const NOTE_BL: &str = "黑名单域名永远不记录 / 不保留历史；保存时清除其已有历史。勾选则保留其 Cookie";

/// `r` 落在 `clip` 里的那一截；太矮（露不出字）就是 None
fn inside(r: Rect, clip: Rect) -> Option<Rect> {
    let (top, bottom) = (r.1.max(clip.1), (r.1 + r.3).min(clip.1 + clip.3));
    (bottom - top >= 8.0).then(|| (r.0, top, r.2, bottom - top))
}

// ---- 状态 ----

/// 表单里的草稿：复选框、下拉、滑块。输入框里的文字在控件自己那儿，保存时才读
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Form {
    pub auto_switch: bool,
    pub new_tab_links: bool,
    pub bookmark_bar: bool,
    pub bookmark_auto_hide: bool,
    /// 0 必应 / 1 百度
    pub engine: usize,
    /// 0 内存 / 1 磁盘
    pub cache: usize,
    /// 磁盘缓存的上限（MB），就是设置里的那个数。只有磁盘模式下滑块才改它
    pub quota_mb: u32,
    pub ask_download: bool,
    /// 浏览器标识下拉的序号（见 [`Preset::index`]）
    pub ua: usize,
    pub adblock_enabled: bool,
    /// 广告过滤的类型开关
    pub adblock_types: lite_core::adblock::FilterTypes,
    pub tab_sleep_minutes: i32,
    pub persist_cookies: bool,
    pub persist_localstorage: bool,
    pub history_enabled: bool,
    /// 保留历史黑名单域名的 Cookie（黑名单本身在 SiteList 草稿里）
    pub blacklist_keep: bool,
}

pub struct SettingsPanel {
    form: RefCell<Form>,
    /// 悬停着的控件
    hover: Cell<Option<Ctl>>,
    /// 正拖着缓存容量的滑块
    dragging: Cell<bool>,
    /// 面板自己按住了鼠标（拖滑块、拖滚动条）
    captured: Cell<bool>,
    scroll: RefCell<Scroll>,
    homepage: Cell<Field>,
    download_dir: Cell<Field>,
    data_dir: Cell<Field>,
    adblock_subs: Cell<Field>,
    ua_custom: Cell<Field>,
    /// 「数据目录」留空时的提示：默认目录在哪儿（打开抽屉时按设置填，见 [`SettingsPanel::load`]）
    data_placeholder: RefCell<String>,
    /// 设置里的数据目录这次启动没用上：数据目录下面的说明换成警告
    data_dir_broken: Cell<bool>,
    /// 「兼容站点」「清理白名单」「历史黑名单」「广告过滤白名单」
    ua_sites: SiteList,
    whitelist: SiteList,
    blacklist: SiteList,
    adblock_whitelist: SiteList,
    /// 内容区的矩形（浮层坐标）和缩放：摆输入控件、弹菜单用
    geom: Cell<Option<(Rect, Scale)>>,
    font_scale: Cell<f32>,
    /// 上次轮询时状态行的文字：变了就重画、重排（见 [`SettingsPanel::status_check`]）
    status_seen: RefCell<String>,
    /// 状态行折行缓存：宽度、缩放和文字都属于各自窗口的排版
    status_wrap: RefCell<StatusWrap>,
    /// 自检用：顶掉真状态行的文字，试「地址：原因」折成好几行时卡片够不够高
    forced_status: RefCell<Option<String>>,
}

thread_local! {
    static PANELS: RefCell<HashMap<isize, &'static SettingsPanel>> = RefCell::new(HashMap::new());
    /// 自检用：点「浏览…」时不弹对话框，直接当作选了这个目录
    static AUTO_PICK: Cell<Option<String>> = const { Cell::new(None) };
}

/// 设置面板（每个主窗口一个，实例随进程存在）
pub fn panel() -> &'static SettingsPanel {
    panel_for(crate::window::context_id())
}

fn panel_for(id: isize) -> &'static SettingsPanel {
    PANELS.with(|panels| {
        let mut panels = panels.borrow_mut();
        *panels.entry(id).or_insert_with(|| Box::leak(Box::new(SettingsPanel::new())))
    })
}

impl SettingsPanel {
    fn new() -> Self {
        // 站点列表长高、缩短：整张表单重排。输入处按 Esc：取消整个表单
        let changed: Rc<dyn Fn()> = Rc::new(|| panel().relayout());
        let escape: Rc<dyn Fn()> = Rc::new(|| panel().cancel());
        let none = || Cell::new(Field(HWND(std::ptr::null_mut())));
        SettingsPanel {
            form: RefCell::new(Form {
                auto_switch: false,
                new_tab_links: false,
                bookmark_bar: false,
                bookmark_auto_hide: false,
                engine: 0,
                cache: 0,
                quota_mb: 1024,
                ask_download: false,
                ua: 0,
                adblock_enabled: false,
                adblock_types: lite_core::adblock::FilterTypes::all(),
                tab_sleep_minutes: lite_core::tab_sleep::DEFAULT_MINUTES,
                persist_cookies: false,
                persist_localstorage: false,
                history_enabled: false,
                blacklist_keep: false,
            }),
            hover: Cell::new(None),
            dragging: Cell::new(false),
            captured: Cell::new(false),
            scroll: RefCell::new(Scroll::default()),
            homepage: none(),
            download_dir: none(),
            data_dir: none(),
            adblock_subs: none(),
            ua_custom: none(),
            data_placeholder: RefCell::new(String::new()),
            data_dir_broken: Cell::new(false),
            ua_sites: SiteList::new(changed.clone(), escape.clone()),
            whitelist: SiteList::new(changed.clone(), escape.clone()),
            blacklist: SiteList::new(changed.clone(), escape.clone()),
            adblock_whitelist: SiteList::new(changed, escape),
            geom: Cell::new(None),
            font_scale: Cell::new(0.0),
            status_seen: RefCell::new(String::new()),
            status_wrap: RefCell::new(StatusWrap::default()),
            forced_status: RefCell::new(None),
        }
    }

    /// 按设置把草稿和各个输入框填好（每次打开抽屉时）
    fn load(&self) {
        let Some(prefs) = shell::with_shell(|sh| sh.prefs.borrow().clone()) else { return };
        let preset = Preset::from_key(&prefs.ua_preset, prefs.ua_custom_major);
        *self.form.borrow_mut() = Form {
            auto_switch: prefs.auto_switch_new_tab,
            new_tab_links: prefs.new_tab_links,
            bookmark_bar: prefs.bookmark_bar_visible,
            bookmark_auto_hide: prefs.bookmark_bar_auto_hide,
            engine: usize::from(prefs.search_engine == "baidu"),
            cache: usize::from(prefs.cache_backend == "disk"),
            quota_mb: prefs.cache_quota_mb,
            ask_download: prefs.ask_download_path,
            ua: preset.index(),
            adblock_enabled: prefs.adblock_enabled,
            adblock_types: prefs.adblock_types,
            tab_sleep_minutes: prefs.tab_sleep_minutes,
            persist_cookies: prefs.persist_cookies,
            persist_localstorage: prefs.persist_localstorage,
            history_enabled: prefs.history_enabled,
            blacklist_keep: prefs.blacklist_keep_cookies,
        };
        self.homepage.get().set_text(&prefs.homepage);
        self.download_dir.get().set_text(&prefs.download_dir);
        self.data_dir.get().set_text(&prefs.engine_data_dir);
        self.adblock_subs.get().set_text(&prefs.adblock_subscriptions);
        let custom = if prefs.ua_custom_major == 0 { String::new() } else { prefs.ua_custom_major.to_string() };
        self.ua_custom.get().set_text(&custom);
        // 光标放在开头，看到的是文字的前半段；路径反过来：露出最右边的目录名
        for field in [self.homepage.get(), self.adblock_subs.get(), self.ua_custom.get()] {
            fields::rewind(field);
        }
        for field in [self.download_dir.get(), self.data_dir.get()] {
            fields::to_end(field);
        }
        // 数据目录留空就是默认目录：提示里写明默认目录在哪儿。设置里的目录这次启动没用上（见
        // shell::data_dir_fallback）的话，它下面那句说明换成警告
        self.data_placeholder.replace(format!("默认：{}", lite_core::paths::cache_dir().display()));
        self.data_dir_broken.set(shell::data_dir_fallback().is_some_and(|(dir, _)| dir == prefs.engine_data_dir));
        self.ua_sites.set_value(whitelist::parse(&prefs.ua_system_sites));
        self.whitelist.set_value(whitelist::parse(&prefs.clear_whitelist));
        self.blacklist.set_value(whitelist::parse(&prefs.blacklist));
        self.adblock_whitelist.set_value(whitelist::parse(&prefs.adblock_whitelist));
    }
}

impl SettingsPanel {
    /// 保存：读控件 → 写进设置 → 能马上生效的生效 → 关抽屉
    pub(crate) fn save(&self) {
        let f = *self.form.borrow();
        let homepage = self.homepage.get().text();
        let download_dir = self.download_dir.get().text();
        let data_dir = self.data_dir.get().text();
        let data_dir = data_dir.trim();
        let subs = self.adblock_subs.get().text().split_whitespace().collect::<Vec<_>>().join(" ");
        let custom: Option<u32> = self.ua_custom.get().text().trim().parse().ok().filter(|n| *n > 0);
        // 写进设置的边界不依赖控件当时的状态：四份列表都重新规范化、去重
        let ua_sites = parse_input(&self.ua_sites.value().join(" ")).join(" ");
        let clear_whitelist = parse_input(&self.whitelist.value().join(" ")).join(" ");
        let blacklist = parse_input(&self.blacklist.value().join(" ")).join(" ");
        let adblock_whitelist = parse_input(&self.adblock_whitelist.value().join(" ")).join(" ");
        let (was_enabled, was_types, was_adblock_wl) = shell::with_shell(|sh| {
            let p = sh.prefs.borrow();
            (p.adblock_enabled, p.adblock_types, p.adblock_whitelist.clone())
        })
        .unwrap_or((false, lite_core::adblock::FilterTypes::all(), String::new()));
        let was_persisting = shell::with_shell(|sh| sh.prefs.borrow().persist_cookies).unwrap_or(false);
        // 数据目录没存上时的原因（存不上就原样留着，状态提示里说一声）
        let mut dir_problem = None;
        shell::with_shell(|sh| {
            {
                let mut p = sh.prefs.borrow_mut();
                p.auto_switch_new_tab = f.auto_switch;
                p.search_engine = if f.engine == 1 { "baidu" } else { "bing" }.to_string();
                if !homepage.trim().is_empty() {
                    p.homepage = homepage.trim().to_string();
                }
                p.cache_backend = if f.cache == 1 { "disk" } else { "memory" }.to_string();
                p.cache_quota_mb = f.quota_mb;
                if !download_dir.trim().is_empty() && std::path::Path::new(download_dir.trim()).is_dir() {
                    p.download_dir = download_dir.trim().to_string();
                }
                // 数据目录：留空 = 回到默认目录；换成别的目录，要建得出来、写得了才存。没改的不验：
                // 那块盘这会儿没插着，也不能把用户存的目录弄丢
                if data_dir.is_empty() {
                    p.engine_data_dir.clear();
                } else if p.engine_data_dir != data_dir {
                    match lite_core::paths::engine_data_dir(data_dir) {
                        (dir, None) => p.engine_data_dir = dir.to_string_lossy().into_owned(),
                        (_, Some(why)) => dir_problem = Some(why),
                    }
                }
                p.ask_download_path = f.ask_download;
                p.adblock_enabled = f.adblock_enabled;
                p.adblock_types = f.adblock_types;
                p.adblock_whitelist = adblock_whitelist.clone();
                p.tab_sleep_minutes = f.tab_sleep_minutes;
                p.persist_cookies = f.persist_cookies;
                p.persist_localstorage = f.persist_localstorage;
                p.history_enabled = f.history_enabled;
                p.new_tab_links = f.new_tab_links;
                p.bookmark_bar_visible = f.bookmark_bar;
                p.bookmark_bar_auto_hide = f.bookmark_auto_hide;
                p.clear_whitelist = clear_whitelist;
                p.blacklist = blacklist.clone();
                p.blacklist_keep_cookies = f.blacklist_keep;
                if !subs.is_empty() {
                    p.adblock_subscriptions = subs;
                }
                // 浏览器标识：下拉序号 → 预设；「自定义」时才采用输入框里的版本号
                let preset = Preset::from_index(f.ua, p.ua_custom_major);
                p.ua_preset = preset.key().to_string();
                if let (Preset::Custom(_), Some(n)) = (preset, custom) {
                    p.ua_custom_major = n;
                }
                p.ua_system_sites = ua_sites;
                p.save();
            }
            sh.apply_user_agent_all();
            sh.set_history_enabled(f.history_enabled);
            // 黑名单：保存时清掉已有历史；没选「保留 Cookie」时连这些域名的 Cookie 一起清
            let rules = lite_core::whitelist::parse(&blacklist);
            if !rules.is_empty() {
                if let Some(history) = sh.history.borrow().as_ref() {
                    history.remove_matching(&rules);
                }
                if !f.blacklist_keep {
                    crate::cookies::purge_matching(&rules);
                }
            }
        });
        // 广告过滤的开关翻了：各标签按新设置重新挂上（规则没变也走一遍，省得分情况）。
        // 只改了类型开关或白名单：规则本身不用重编译，让各标签按新设置重新挂上就行
        if was_enabled != f.adblock_enabled {
            crate::adblock::reload();
        } else if was_types != f.adblock_types || was_adblock_wl != adblock_whitelist {
            crate::adblock::refresh();
        }
        // Cookie 持久化的开关翻了：关掉就删除磁盘备份；打开就立即把当前的 Cookie 落盘
        if was_persisting != f.persist_cookies {
            crate::cookies::set_enabled(f.persist_cookies);
        }
        // localStorage 快照按三档策略收一遍：黑名单一律删；开关关掉时只留白名单的（见 localstore.rs）。
        // 已开标签的恢复脚本跟着对到新的一份上
        crate::localstore::remove_matching(&lite_core::whitelist::parse(&blacklist));
        if !f.persist_localstorage {
            let keep = shell::with_shell(|sh| lite_core::whitelist::parse(&sh.prefs.borrow().clear_whitelist)).unwrap_or_default();
            crate::localstore::clear_except(&keep);
        }
        crate::localstore::refresh_all();
        // 收藏栏的显示方式跟着设置走（展开 / 收起，页面内容区重新排版）
        crate::bookmark_bar::refresh();
        crate::window::content_changed();
        // 别的窗口里要主动去应用的那几样也换过来（这个窗口的已经在上面应用过了）
        shell::prefs_saved();
        if let Some(why) = dir_problem {
            shell::set_status(format!("⚠ 数据目录 {why}，没有改"));
        }
        shell::hide_drawer();
    }

    /// 取消：丢掉改动
    fn cancel(&self) {
        shell::hide_drawer();
    }

    /// 站点列表长高、缩短了，或者下拉换了一项：重新摆控件，滚动收回范围
    fn relayout(&self) {
        self.clamp_scroll();
        self.place();
        crate::overlay::invalidate();
    }

    /// 抽屉开着时轮询调用：广告过滤的状态行换了文字（「正在更新规则…」变成结果）就重画。
    /// 更新在后台线程里跑，结果回来没人通知这边，不盯着一眼就得等鼠标再动一下才换。
    /// 状态行折成的行数变了，卡片的高度跟着变：整张表单重排，下面的子窗口控件也得跟着挪
    pub(crate) fn status_check(&self) {
        let text = Self::adblock_status();
        if *self.status_seen.borrow() != text {
            *self.status_seen.borrow_mut() = text;
            self.relayout();
        }
    }

    /// 「浏览器标识」选的是不是「自定义版本…」
    fn ua_is_custom(&self) -> bool {
        matches!(Preset::from_index(self.form.borrow().ua, 0), Preset::Custom(_))
    }

    /// 按此刻的状态和内容区大小把整张表单从头算一遍。
    /// 每次都是绝对重算，拉宽再拉窄、站点列表长高再缩短都不会漂移。
    /// 分三步：各张卡片里的内容先按卡片自己的坐标摆好 → 卡片多高由内容算出来 → 叠起来、换算成内容区的坐标。
    /// 往卡片里加东西：控件用 [`CardContent::add`]、文字用 [`CardContent::text`] 放进一个矩形，卡片的高度自己跟上；
    /// 下面各行的位置还是手写的偏移，要顺手往后挪——忘了的话，单元测试里的排版检查会报「压到了」
    fn compute(&self, w: f32, h: f32) -> Layout {
        let card_w = (w - CARD_X * 2.0).max(200.0);
        let inner = card_w - CARD_PAD * 2.0;
        let ctrl_w = (card_w - CARD_CTRL_X - CARD_PAD).max(40.0);
        // 下载目录、数据目录这两行的右边要给「浏览…」留位置
        let flex_w = (ctrl_w - SIDE_ROOM).max(40.0);
        // 滑块平时 130 宽；卡片窄到放不下时跟着缩，不和右边的文字挤在一起
        let slider_w = (ctrl_w - SIDE_ROOM).clamp(40.0, 130.0);
        // 状态行放不下就在卡片的宽度里折行，它下面的内容跟着下移
        let status_lines = self.status_lines(inner).len().max(1);
        let status_extra = STATUS_LINE_H * (status_lines - 1) as f32;
        let disk = self.form.borrow().cache == 1;
        // 磁盘模式多出数据目录那一块，这一张卡片再往下的各行跟着下移
        let below_data = if disk { DATA_SECTION_H } else { 0.0 };
        let custom = self.ua_is_custom();
        // 选了「自定义版本」：下拉给版本号输入框让位，右缘 = 输入框左缘 − 8
        let ua_w = if custom { (ctrl_w - UA_CUSTOM_W - 8.0).max(80.0) } else { ctrl_w };
        let ua_h = site_list::height(self.ua_sites.rows());
        let wl_h = site_list::height(self.whitelist.rows());
        let bl_h = site_list::height(self.blacklist.rows());
        let awl_h = site_list::height(self.adblock_whitelist.rows());
        // 广告过滤卡：状态行 / 说明下面依次是过滤类型（两列复选框）、白名单站点列表和说明
        let types_label_y = ROW0 + 146.0 + status_extra;
        let type_row1_y = ROW0 + 170.0 + status_extra;
        let type_row2_y = ROW0 + 196.0 + status_extra;
        let type_row3_y = ROW0 + 222.0 + status_extra;
        let awl_label_y = ROW0 + 252.0 + status_extra;
        let awl_y = ROW0 + 278.0 + status_extra;
        let note_awl_y = awl_y + awl_h + 8.0;
        let type_col_w = (inner / 2.0).max(60.0);
        // 黑名单接在白名单说明下面：白名单长高时，这一块整体往下挪
        let bl_label_y = ROW0 + 258.0 + (wl_h - site_list::height(1));
        let bl_sites_y = bl_label_y + 26.0;
        let bl_keep_y = bl_sites_y + bl_h + 8.0;
        let note_bl_y = bl_keep_y + 24.0;

        // ---- 各张卡片里的内容，坐标以卡片自己的左上角为原点 ----
        let mut cards: [CardContent; 5] = Default::default();
        // 常规
        cards[0].add(Ctl::AutoSwitch, (CARD_CTRL_X, ROW0 + 2.0, CHECK, CHECK));
        cards[0].add(Ctl::NewTabLinks, (CARD_CTRL_X, ROW0 + 34.0, CHECK, CHECK));
        cards[0].add(Ctl::BookmarkBar, (CARD_CTRL_X, ROW0 + 64.0, 112.0, 20.0));
        cards[0].add(Ctl::BookmarkAutoHide, (CARD_CTRL_X + 122.0, ROW0 + 64.0, 86.0, 20.0));
        cards[0].add(Ctl::Engine, (CARD_CTRL_X, ROW0 + 96.0, ctrl_w, 26.0));
        cards[0].add(Ctl::Homepage, (CARD_CTRL_X, ROW0 + 133.0, ctrl_w, 24.0));
        // 缓存与下载。磁盘缓存大小的滑块、数据目录只在磁盘模式下出现：内存模式的缓存在内存里，
        // 由页面引擎自适应，那一行改成一句说明
        cards[1].add(Ctl::Cache, (CARD_CTRL_X, ROW0, ctrl_w, 26.0));
        if disk {
            cards[1].add(Ctl::Slider, (CARD_CTRL_X, ROW0 + 38.0, slider_w, 24.0));
            // 数据目录：输入框 + 「浏览…」，摆在滑块和下载目录之间，和下载目录那一行同样的摆法
            cards[1].add(Ctl::DataDir, (CARD_CTRL_X, ROW0 + 71.0, flex_w, 24.0));
            cards[1].add(Ctl::DataBrowse, (card_w - CARD_PAD - SIDE_W, ROW0 + 70.0, SIDE_W, 26.0));
        }
        cards[1].add(Ctl::DownloadDir, (CARD_CTRL_X, ROW0 + 71.0 + below_data, flex_w, 24.0));
        cards[1].add(Ctl::Browse, (card_w - CARD_PAD - SIDE_W, ROW0 + 70.0 + below_data, SIDE_W, 26.0));
        cards[1].add(Ctl::AskDownload, (CARD_PAD, ROW0 + 106.0 + below_data, inner, 20.0));
        // 滑块右边的「1 GB」；内存模式下「缓存大小」那一行的说明；数据目录下面的一句说明
        let slider_label = cards[1].text((card_w - CARD_PAD - SIDE_W, ROW0 + 40.0, SIDE_W, 20.0));
        let note_cache = cards[1].text((CARD_CTRL_X, ROW0 + 41.0, ctrl_w, 20.0));
        let note_data = cards[1].text((CARD_PAD, ROW0 + 100.0, inner, 20.0));
        // 浏览器标识
        cards[2].add(Ctl::Ua, (CARD_CTRL_X, ROW0, ua_w, 26.0));
        if custom {
            cards[2].add(Ctl::UaCustom, (card_w - CARD_PAD - UA_CUSTOM_W, ROW0 + 2.0, UA_CUSTOM_W, 22.0));
        }
        cards[2].add(Ctl::UaSites, (CARD_PAD, ROW0 + 60.0, inner, ua_h));
        let label_ua = cards[2].text((CARD_PAD, ROW0 + 34.0, inner, 20.0));
        let note_ua = cards[2].text((CARD_PAD, ROW0 + 60.0 + ua_h + 8.0, inner, 34.0));
        // 广告过滤
        cards[3].add(Ctl::AdblockEnabled, (CARD_PAD, ROW0, inner, 20.0));
        cards[3].add(Ctl::AdblockSubs, (SUBS_CTRL_X, ROW0 + 31.0, (card_w - SUBS_CTRL_X - CARD_PAD).max(40.0), 24.0));
        cards[3].add(Ctl::AdblockRules, (CARD_PAD, ROW0 + 64.0, 150.0, 28.0));
        cards[3].add(Ctl::AdblockUpdate, (CARD_PAD + 158.0, ROW0 + 64.0, 90.0, 28.0));
        cards[3].add(Ctl::AdblockTypeImage, (CARD_PAD, type_row1_y, type_col_w, 20.0));
        cards[3].add(Ctl::AdblockTypeScript, (CARD_PAD + type_col_w, type_row1_y, type_col_w, 20.0));
        cards[3].add(Ctl::AdblockTypeMedia, (CARD_PAD, type_row2_y, type_col_w, 20.0));
        cards[3].add(Ctl::AdblockTypeOther, (CARD_PAD + type_col_w, type_row2_y, type_col_w, 20.0));
        cards[3].add(Ctl::AdblockTypeHide, (CARD_PAD, type_row3_y, inner, 20.0));
        cards[3].add(Ctl::AdblockWhitelist, (CARD_PAD, awl_y, inner, awl_h));
        let label_subs = cards[3].text((CARD_PAD, ROW0 + 34.0, SUBS_CTRL_X - CARD_PAD - 8.0, 20.0));
        // 状态行在卡片里折行；几份订阅各出一个错时一个错占一行起
        let status_ad = cards[3].text((CARD_PAD, ROW0 + 98.0, inner, 20.0 + status_extra));
        let note_ad = cards[3].text((CARD_PAD, ROW0 + 120.0 + status_extra, inner, 20.0));
        let label_types = cards[3].text((CARD_PAD, types_label_y, inner, 20.0));
        let label_awl = cards[3].text((CARD_PAD, awl_label_y, inner, 20.0));
        // 一句放得下的说明：矩形只要一行高（折行的说明给 34）
        let note_awl = cards[3].text((CARD_PAD, note_awl_y, inner, 20.0));
        // 隐私与性能
        cards[4].add(Ctl::TabSleep, (CARD_CTRL_X, ROW0, ctrl_w, 26.0));
        cards[4].add(Ctl::PersistCookies, (CARD_PAD, ROW0 + 70.0, inner, 20.0));
        cards[4].add(Ctl::PersistLocalstorage, (CARD_PAD, ROW0 + 100.0, inner, 20.0));
        cards[4].add(Ctl::HistoryEnabled, (CARD_PAD, ROW0 + 130.0, inner, 20.0));
        cards[4].add(Ctl::Whitelist, (CARD_PAD, ROW0 + 186.0, inner, wl_h));
        cards[4].add(Ctl::Blacklist, (CARD_PAD, bl_sites_y, inner, bl_h));
        cards[4].add(Ctl::BlacklistKeep, (CARD_PAD, bl_keep_y, inner, 20.0));
        let note_sleep = cards[4].text((CARD_PAD, ROW0 + 32.0, inner, 34.0));
        let label_wl = cards[4].text((CARD_PAD, ROW0 + 160.0, inner, 20.0));
        let note_wl = cards[4].text((CARD_PAD, ROW0 + 186.0 + wl_h + 8.0, inner, 34.0));
        let label_bl = cards[4].text((CARD_PAD, bl_label_y, inner, 20.0));
        let note_bl = cards[4].text((CARD_PAD, note_bl_y, inner, 34.0));

        // ---- 卡片多高、在哪儿 ----
        let heights: [f32; 5] = std::array::from_fn(|i| cards[i].height());
        let gaps = [CARD_GAP, CARD_GAP, CARD_GAP, CARD_GAP, FORM_BOTTOM];
        let (ys, content_h) = stack_cards(&heights, &gaps);
        let scroll = self.scroll.borrow().offset();
        // 卡片里的位置 → 内容区坐标（算上滚动）。`i` 是第几张卡片
        let at = |i: usize, r: Rect| (CARD_X + r.0, ys[i] - scroll + r.1, r.2, r.3);
        let mut ctl = Vec::new();
        for (i, card) in cards.iter().enumerate() {
            ctl.extend(card.ctl.iter().map(|(c, r)| (*c, at(i, *r))));
        }
        // 底栏上的两个按钮不在卡片里
        ctl.push((Ctl::Save, (w - FOOTER_EDGE - BTN_W, h - FOOTER_H + 11.0, BTN_W, BTN_H)));
        ctl.push((Ctl::Cancel, (w - FOOTER_EDGE - BTN_W - 8.0 - BTN_W, h - FOOTER_H + 11.0, BTN_W, BTN_H)));
        Layout {
            view: (0.0, 0.0, w, (h - FOOTER_H).max(0.0)),
            content_h,
            cards: std::array::from_fn(|i| at(i, (0.0, 0.0, card_w, heights[i]))),
            ctl,
            slider_label: at(1, slider_label),
            note_cache: at(1, note_cache),
            note_data: at(1, note_data),
            label_ua: at(2, label_ua),
            note_ua: at(2, note_ua),
            label_subs: at(3, label_subs),
            status_ad: at(3, status_ad),
            status_lines,
            note_ad: at(3, note_ad),
            label_types: at(3, label_types),
            label_awl: at(3, label_awl),
            note_awl: at(3, note_awl),
            note_sleep: at(4, note_sleep),
            label_wl: at(4, label_wl),
            note_wl: at(4, note_wl),
            label_bl: at(4, label_bl),
            note_bl: at(4, note_bl),
        }
    }
}

impl SettingsPanel {
    fn clamp_scroll(&self) {
        if let Some((body, _)) = self.geom.get() {
            let lay = self.compute(body.2, body.3);
            // 先把借用放掉再调 scrolled：它会重新排版，排版里还要读滚动位置
            let changed = self.scroll.borrow_mut().clamp(lay.view.3, lay.content_h);
            self.scrolled(changed);
        }
    }

    /// 表单卷动过了：输入控件是子窗口，不跟着画布走，得按新的位置重摆一遍
    fn scrolled(&self, changed: bool) -> bool {
        if changed {
            self.place();
            crate::overlay::invalidate();
        }
        changed
    }

    /// 输入控件和站点列表摆到表单上的位置。滚出滚动区的输入控件藏起来，压着边的只露出在里面的那一截——
    /// 它们是子窗口，画布的裁剪管不到，不这样的话会盖到底栏上
    fn place(&self) {
        let Some((body, s)) = self.geom.get() else { return };
        let lay = self.compute(body.2, body.3);
        let fields = [
            (self.homepage.get(), Ctl::Homepage),
            (self.download_dir.get(), Ctl::DownloadDir),
            (self.data_dir.get(), Ctl::DataDir),
            (self.adblock_subs.get(), Ctl::AdblockSubs),
            (self.ua_custom.get(), Ctl::UaCustom),
        ];
        for (field, ctl) in fields {
            if !field.is_valid() {
                continue;
            }
            if self.font_scale.get() != s.0 {
                field.apply_scale(s, PX);
            }
            match lay.rect(ctl).and_then(|r| inside(r, lay.view)) {
                Some((x, y, w, h)) => {
                    field.move_to(s, (body.0 + x + 1.0, body.1 + y + 1.0, w - 2.0, h - 2.0));
                    field.show(true);
                }
                None => field.show(false),
            }
        }
        if self.font_scale.get() != s.0 {
            self.font_scale.set(s.0);
        }
        for (list, ctl) in [(&self.ua_sites, Ctl::UaSites), (&self.whitelist, Ctl::Whitelist), (&self.blacklist, Ctl::Blacklist), (&self.adblock_whitelist, Ctl::AdblockWhitelist)] {
            match lay.rect(ctl) {
                Some(r) => list.move_to(
                    (body.0 + r.0, body.1 + r.1, r.2, r.3),
                    s,
                    (body.0, body.1, lay.view.2, lay.view.3),
                ),
                None => list.hide(),
            }
        }
    }

    // ---- 控件的动作 ----

    /// 复选框点了一下（自检也走这里）
    fn toggle(&self, ctl: Ctl) {
        {
            let mut f = self.form.borrow_mut();
            match ctl {
                Ctl::AutoSwitch => f.auto_switch = !f.auto_switch,
                Ctl::NewTabLinks => f.new_tab_links = !f.new_tab_links,
                Ctl::BookmarkBar => f.bookmark_bar = !f.bookmark_bar,
                // 「显示收藏栏」关着时「自动隐藏」点不动
                Ctl::BookmarkAutoHide if f.bookmark_bar => f.bookmark_auto_hide = !f.bookmark_auto_hide,
                Ctl::AskDownload => f.ask_download = !f.ask_download,
                Ctl::AdblockEnabled => f.adblock_enabled = !f.adblock_enabled,
                Ctl::AdblockTypeImage => f.adblock_types.image = !f.adblock_types.image,
                Ctl::AdblockTypeScript => f.adblock_types.script = !f.adblock_types.script,
                Ctl::AdblockTypeMedia => f.adblock_types.media = !f.adblock_types.media,
                Ctl::AdblockTypeOther => f.adblock_types.other = !f.adblock_types.other,
                Ctl::AdblockTypeHide => f.adblock_types.hide = !f.adblock_types.hide,
                Ctl::PersistCookies => f.persist_cookies = !f.persist_cookies,
                Ctl::PersistLocalstorage => f.persist_localstorage = !f.persist_localstorage,
                Ctl::HistoryEnabled => f.history_enabled = !f.history_enabled,
                Ctl::BlacklistKeep => f.blacklist_keep = !f.blacklist_keep,
                _ => {}
            }
        }
        crate::overlay::invalidate();
    }

    /// 下拉选了第 `index` 项（自检也走这里）
    fn select(&self, ctl: Ctl, index: usize) {
        {
            let mut f = self.form.borrow_mut();
            match ctl {
                Ctl::Engine => f.engine = index.min(1),
                Ctl::Cache => f.cache = index.min(1),
                Ctl::Ua => f.ua = index.min(Preset::Custom(0).index()),
                Ctl::TabSleep => f.tab_sleep_minutes = lite_core::tab_sleep::minutes_at(index),
                _ => {}
            }
        }
        // 浏览器标识切到 / 离开「自定义版本」：版本号输入框显示 / 隐藏，下拉让位
        self.relayout();
    }

    /// 弹出下拉菜单（系统菜单，贴着按钮的下沿）。选了就记下序号
    fn popup(&self, ctl: Ctl, r: Rect) {
        let Some((body, s)) = self.geom.get() else { return };
        let overlay = crate::overlay::hwnd();
        // 菜单的左上角贴着按钮的左下角
        let mut pt = POINT { x: s.px(body.0 + r.0), y: s.px(body.1 + r.1 + r.3) };
        unsafe {
            let _ = ClientToScreen(overlay, &mut pt);
        }
        let titles: Vec<String> = match ctl {
            Ctl::Engine => ["必应", "百度"].map(str::to_string).into(),
            Ctl::Cache => ["内存（重启清空）", "磁盘（保留登录态）"].map(str::to_string).into(),
            Ctl::TabSleep => lite_core::tab_sleep::titles(),
            _ => ua_titles(),
        };
        // 编号从 1 起：0 是「用户没选」
        let nodes: Vec<crate::win::MenuNode> = titles.iter().enumerate().map(|(i, t)| crate::win::MenuNode::item(t, i as u32 + 1)).collect();
        if let Some(picked) = crate::win::popup_menu_tree(&nodes, (pt.x, pt.y), overlay) {
            self.select(ctl, picked as usize - 1);
        }
    }

    /// 滑块上的横坐标 → 离它最近的档位是第几档。和画滑块用同一套换算，拇指才跟得上鼠标
    fn step_at(x: f32, r: Rect) -> usize {
        let inner = (r.2 - THUMB * 2.0).max(1.0);
        let pos = ((x - r.0 - THUMB) / inner).clamp(0.0, 1.0);
        (pos * (QUOTA_STEPS.len() - 1) as f32).round() as usize
    }

    fn drag_slider(&self, x: f32, lay: &Layout) {
        let Some(r) = lay.rect(Ctl::Slider) else { return };
        let mb = QUOTA_STEPS[Self::step_at(x, r)];
        let changed = {
            let mut f = self.form.borrow_mut();
            std::mem::replace(&mut f.quota_mb, mb) != mb
        };
        if changed {
            crate::overlay::invalidate();
        }
    }

    /// 「浏览…」：给一个填目录的输入框选目录（下载目录、数据目录各有一个「浏览…」）
    fn browse(&self, field: Field) {
        let current = field.text();
        let picked = match AUTO_PICK.with(|a| a.take()) {
            Some(path) => Some(path),
            None => pick_folder(crate::overlay::hwnd(), &current),
        };
        if let Some(path) = picked {
            field.set_text(&path);
        }
    }

    /// 「更新规则」：订阅地址（输入框里的，空着就用设置里的）+ 自定义规则文件 → 后台下载
    fn update_rules(&self) {
        let subs = self.adblock_subs.get().text();
        let subs =
            if subs.trim().is_empty() { shell::with_shell(|sh| sh.prefs.borrow().adblock_subscriptions.clone()).unwrap_or_default() } else { subs };
        let custom = custom_rules_path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        crate::adblock::update(&subs, &custom);
    }
}

impl SettingsPanel {
    /// 焦点走到上一个 / 下一个输入框（Tab / Shift+Tab），走到头绕回来
    fn focus_field(&self, back: bool) {
        // 每一站：(输入控件, 它所在的站点列表)。没显示的输入控件不算站。数据目录在下载目录的上面
        let stops: Vec<(fields::Field, Option<&SiteList>)> = [
            (self.homepage.get(), None),
            (self.data_dir.get(), None),
            (self.download_dir.get(), None),
            (self.adblock_subs.get(), None),
            (self.ua_custom.get(), None),
            (self.ua_sites.input_field(), Some(&self.ua_sites)),
            (self.adblock_whitelist.input_field(), Some(&self.adblock_whitelist)),
            (self.whitelist.input_field(), Some(&self.whitelist)),
            (self.blacklist.input_field(), Some(&self.blacklist)),
        ]
        .into_iter()
        .filter(|(f, list)| list.map_or_else(|| f.is_shown(), |l| l.is_shown()))
        .collect();
        if stops.is_empty() {
            crate::window::focus_page();
            return;
        }
        let now = stops.iter().position(|(f, _)| f.focused());
        let next = match now {
            Some(i) if back => (i + stops.len() - 1) % stops.len(),
            Some(i) => (i + 1) % stops.len(),
            None => 0,
        };
        match stops[next] {
            (_, Some(list)) => list.focus_input(),
            (field, None) => field.focus(),
        }
    }

    /// 广告过滤状态行里的文字此刻的缩放（面板没摆过时按 1 倍）
    fn text_scale(&self) -> f32 {
        self.geom.get().map_or(1.0, |(_, s)| s.0)
    }

    /// 广告过滤卡片里的状态行按 `width`（卡片里去掉留白的宽度）折成的几行，每行都不超过它。
    /// 更新出错时是「地址：原因」，一行放不下；以前照直画，冲出卡片的右缘
    fn status_lines(&self, width: f32) -> Vec<String> {
        self.status_wrap.borrow_mut().lines(&self.status_text(), width, self.text_scale())
    }

    /// 状态行此刻的文字：自检顶上去的优先（见 [`testing::force_status`]），平时是真状态
    fn status_text(&self) -> String {
        self.forced_status.borrow().clone().unwrap_or_else(Self::adblock_status)
    }

    /// 广告过滤卡片里那一行状态
    fn adblock_status() -> String {
        let (count, updated, error, running) = crate::adblock::status();
        if running {
            return "正在更新规则…".to_string();
        }
        match (error, count) {
            (Some(e), _) => format!("⚠ {e}"),
            (None, 0) => "未加载".to_string(),
            (None, _) => match updated {
                Some(t) => format!("已加载 {count} 条 · {}", fmt_time(t)),
                None => format!("已加载 {count} 条"),
            },
        }
    }
}

// ---- 系统调用、小工具 ----

/// 「浏览…」的系统选目录对话框（模态）。取消是 None
fn pick_folder(owner: HWND, current: &str) -> Option<String> {
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST).ok()?;
        let current = std::path::Path::new(current);
        if current.is_dir() {
            let w = crate::win::wide(&current.to_string_lossy());
            if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(crate::win::pcw(&w), None) {
                let _ = dialog.SetFolder(&folder);
            }
        }
        dialog.Show(Some(owner)).ok()?;
        let raw = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = crate::win::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Some(path)
    }
}

/// 自定义广告过滤规则的文件（不存在就建一个带说明的空文件）
fn custom_rules_path() -> Option<PathBuf> {
    let dir = lite_core::paths::config_dir().join("adblock");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("custom.txt");
    if !path.exists() {
        let template = "! 自定义广告过滤规则（Adblock Plus 语法），保存后回到设置点「更新规则」生效。\n\
                        ! 例：\n! ||ads.example.com^\n! example.com##.ad-banner\n";
        let _ = std::fs::write(&path, template);
    }
    Some(path)
}

/// 「编辑自定义规则…」：用系统默认的编辑器打开规则文件
fn edit_custom_rules() {
    if let Some(path) = custom_rules_path() {
        crate::win::open_path(&path);
    }
}

/// 「2025-12-03 14:05」这样的本地时间
fn fmt_time(secs: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // Unix 秒数 → 1601 年起算的 100 纳秒数
    let ticks = (secs.saturating_add(11_644_473_600)) * 10_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&file, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute)
}

/// 一段文字按宽度折成几行：汉字之间、中西文之间都能断，英文单词不拆。
/// 一个单词自己就比整行宽时只好硬拆
fn wrap_text(p: &Painter, s: &str, width: f32, px: f32) -> Vec<String> {
    wrap_with(s, width, |t| p.measure(t, px, false))
}

/// [`wrap_text`] 的折行部分。量字宽的由调用方给：排版的时候手里没有画布，只能另找东西量
fn wrap_with(s: &str, width: f32, width_of: impl Fn(&str) -> f32) -> Vec<String> {
    let is_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '%' | '?' | '=' | '&');
    let (mut lines, mut line, mut word) = (Vec::new(), String::new(), String::new());
    let is_word_char = |c: char| !c.is_whitespace() && !is_word(c);
    let flush = |lines: &mut Vec<String>, line: &mut String, word: &mut String| {
        if word.is_empty() {
            return;
        }
        // 词自己就放不下：按字符硬拆
        if width_of(word) > width {
            for c in word.chars() {
                if !line.is_empty() && width_of(&format!("{line}{c}")) > width {
                    lines.push(std::mem::take(line));
                }
                line.push(c);
            }
        } else {
            if !line.is_empty() && width_of(&format!("{line} {word}")) > width {
                lines.push(line.trim_end().to_string());
                line.clear();
            }
            // 词前面已经有断行留下的空格就不再加：不然「已加载  3 条」中间是两个空格
            if !line.is_empty() && !line.ends_with(' ') {
                line.push(' ');
            }
            line.push_str(word);
        }
        word.clear();
    };
    for c in s.chars() {
        if is_word(c) {
            word.push(c);
        } else if is_word_char(c) {
            // 汉字、标点：先把手上的词接上行，再放这个字；放不下就换行
            flush(&mut lines, &mut line, &mut word);
            if !line.is_empty() && width_of(&format!("{line}{c}")) > width {
                lines.push(std::mem::take(&mut line));
            }
            line.push(c);
        } else {
            flush(&mut lines, &mut line, &mut word);
            // 行尾的空白不留
            if !line.is_empty() && width_of(&format!("{line} ")) <= width {
                line.push(' ');
            }
        }
    }
    flush(&mut lines, &mut line, &mut word);
    if !line.trim().is_empty() {
        lines.push(line.trim_end().to_string());
    }
    lines
}

/// 广告过滤状态行的折行结果，连同算出它的那几个量一起记着：鼠标每动一下都要排版一遍，不去反复量字
#[derive(Default)]
struct StatusWrap {
    text: String,
    width: f32,
    scale: f32,
    lines: Vec<String>,
}

impl StatusWrap {
    fn lines(&mut self, text: &str, width: f32, scale: f32) -> Vec<String> {
        if self.text != text || self.width != width || self.scale != scale {
            // 几份订阅各出一个错，中间隔着换行：各折各的
            self.lines = text
                .split('\n')
                .filter(|part| !part.is_empty())
                .flat_map(|part| wrap_with(part, width, |t| gfx::text_width(t, Font::ui(PX * scale)) / scale))
                .collect();
            (self.text, self.width, self.scale) = (text.to_string(), width, scale);
        }
        self.lines.clone()
    }
}

// ---- 绘制：小控件 ----

/// 复选框的小方框
fn draw_check(p: &Painter, r: Rect, checked: bool, enabled: bool) {
    if checked {
        p.fill_round(r, 3.0, if enabled { ACCENT } else { OFF });
        p.tick(r.0 + r.2 / 2.0, r.1 + r.3 / 2.0, r.2.min(r.3), WHITE);
    } else {
        p.fill_round(r, 3.0, WHITE);
        p.stroke_round(r, 3.0, if enabled { CHECK_BORDER } else { OFF });
    }
}

/// 带文字的复选框整行：`r` 是整行（20 高），方框在左
fn draw_check_row(p: &Painter, r: Rect, text: &str, checked: bool, enabled: bool) {
    draw_check(p, (r.0, r.1 + 2.0, CHECK, CHECK), checked, enabled);
    let at = (r.0 + CHECK + 8.0, r.1, (r.2 - CHECK - 8.0).max(10.0), r.3);
    let color = if enabled { TEXT } else { OFF };
    p.text_in(&p.ellipsis(text, at.2, PX), at, PX, false, color, Canvas::LEFT);
}

/// 下拉按钮：白底、细边框、左边文字、右边箭头
fn draw_popup(p: &Painter, r: Rect, text: &str, hot: bool) {
    p.fill_round(r, 5.0, if hot { HOVER_BG } else { WHITE });
    p.stroke_round(r, 5.0, FIELD_BORDER);
    let at = (r.0 + 10.0, r.1, (r.2 - 32.0).max(10.0), r.3);
    p.text_in(&p.ellipsis(text, at.2, PX), at, PX, false, TEXT, Canvas::LEFT);
    p.icon(glyph::CHEVRON, r.0 + r.2 - 14.0, r.1 + r.3 / 2.0, 10.0, NOTE);
}

/// 输入框的边框：有焦点时是蓝的。输入控件自己没有边，嵌在边框里面
fn draw_field(p: &Painter, r: Rect, focused: bool) {
    p.fill_round((r.0 - 1.0, r.1 - 1.0, r.2 + 2.0, r.3 + 2.0), 5.0, if focused { ACCENT } else { FIELD_BORDER });
    p.fill_round(r, 4.0, WHITE);
}

/// 按钮：`primary` 是蓝底白字（底栏的「保存」），其余浅灰底细边
fn draw_button(p: &Painter, r: Rect, label: &str, hot: bool, primary: bool) {
    if primary {
        p.fill_round(r, 6.0, if hot { ACCENT_HOVER } else { ACCENT });
    } else {
        p.fill_round(r, 6.0, if hot { HOVER_BG } else { BTN_BG });
        p.stroke_round(r, 6.0, BTN_BORDER);
    }
    let text = p.ellipsis(label, r.2 - 10.0, PX);
    p.text_in(&text, r, PX, false, if primary { WHITE } else { TEXT }, Canvas::CENTER);
}

/// 磁盘缓存大小的滑块：`pos` 是拇指的位置（0 最左、1 最右）
fn draw_slider(p: &Painter, r: Rect, pos: f32) {
    let cy = r.1 + r.3 / 2.0;
    let inner = r.2 - THUMB * 2.0;
    p.fill_round((r.0 + THUMB, cy - 2.0, inner, 4.0), 2.0, TRACK);
    // 拖过的那一段是蓝的
    let x = r.0 + THUMB + inner * pos.clamp(0.0, 1.0);
    p.fill_round((r.0 + THUMB, cy - 2.0, (x - r.0 - THUMB).max(0.0), 4.0), 2.0, ACCENT);
    p.fill_circle(x, cy, THUMB, WHITE);
    p.stroke_circle(x, cy, THUMB - 0.75, 1.5, ACCENT);
}

/// 一行的文字：在自己的矩形里放不下就截成「…」，所以文字出不了这个矩形
fn draw_text(p: &Painter, r: Rect, text: &str, px: f32, bold: bool, color: gfx::Color, align: u8) {
    p.text_in(&p.ellipsis(text, r.2, px), r, px, bold, color, align);
}

/// 左上角对齐、自动换行的说明文字。只画矩形里放得下的行数（34 高两行、20 高一行）：
/// 文字出不了自己的矩形，矩形在卡片里，文字就在卡片里
fn draw_note(p: &Painter, r: Rect, text: &str) {
    let fits = (r.3 / NOTE_LINE_H).max(0.0).floor() as usize;
    for (i, line) in wrap_text(p, text, r.2, NOTE_PX).into_iter().take(fits).enumerate() {
        p.text(&line, r.0, r.1 + i as f32 * NOTE_LINE_H, NOTE_PX, false, NOTE);
    }
}

/// 一行标签的矩形：和右边的控件在同一行，左缘贴卡片里的留白，宽到控件列前面 8
fn row_label_rect(card_x: f32, ctl: Rect) -> Rect {
    (card_x + CARD_PAD, ctl.1 + ctl.3 / 2.0 - 10.0, CARD_CTRL_X - CARD_PAD - 8.0, 20.0)
}

/// 画出来的一行文字（见 [`draw_text`]）。[`SettingsPanel::lines`] 把表单里的都列出来：画的时候照它画，
/// 检查排版的时候照它量
struct Line {
    text: String,
    at: Rect,
    px: f32,
    bold: bool,
    color: gfx::Color,
    align: u8,
}

impl Line {
    fn draw(&self, p: &Painter) {
        draw_text(p, self.at, &self.text, self.px, self.bold, self.color, self.align);
    }
}

/// 浏览器标识下拉此刻显示的标题
fn ua_title(index: usize) -> String {
    ua_titles().get(index).cloned().unwrap_or_else(|| match Preset::from_index(index, 0) {
        Preset::Edge => "Edge".to_string(),
        Preset::Firefox => "Firefox".to_string(),
        Preset::System => lite_core::ua::system_preset_title().to_string(),
        Preset::Custom(_) => "自定义版本…".to_string(),
        _ => "Chrome".to_string(),
    })
}

// ---- 绘制：整张表单 ----

impl SettingsPanel {
    /// 输入框的边框，和没内容、没在输入时的提示
    fn draw_field(&self, p: &Painter, field: Field, r: Rect, placeholder: &str) {
        draw_field(p, r, field.focused());
        if !placeholder.is_empty() && !field.focused() && field.text().is_empty() {
            let at = (r.0 + 8.0, r.1, (r.2 - 16.0).max(10.0), r.3);
            p.text_in(&p.ellipsis(placeholder, at.2, PX), at, PX, false, OFF, Canvas::LEFT);
        }
    }

    fn draw(&self, c: &Canvas, s: Scale, body: Rect) {
        let p = Painter::new(c, s, (body.0, body.1));
        let lay = self.compute(body.2, body.3);
        let form = *self.form.borrow();
        let hover = self.hover.get();
        let r = |ctl: Ctl| lay.rect(ctl).unwrap_or_default();
        p.fill((0.0, 0.0, body.2, body.3), WHITE);
        p.clip(lay.view);
        for card in lay.cards {
            p.fill_round(card, 8.0, CARD_BG);
            p.stroke_round(card, 8.0, CARD_BORDER);
        }

        // 常规
        draw_check(&p, r(Ctl::AutoSwitch), form.auto_switch, true);
        draw_check(&p, r(Ctl::NewTabLinks), form.new_tab_links, true);
        // 收藏栏：两个复选框同一行；「显示收藏栏」关着时「自动隐藏」是灰的
        let (bar, auto) = (r(Ctl::BookmarkBar), r(Ctl::BookmarkAutoHide));
        draw_check(&p, (bar.0, bar.1 + 2.0, CHECK, CHECK), form.bookmark_bar, true);
        draw_text(&p, (bar.0 + CHECK + 6.0, bar.1, bar.2 - CHECK - 6.0, bar.3), "显示收藏栏", PX, false, TEXT, Canvas::LEFT);
        draw_check(&p, (auto.0, auto.1 + 2.0, CHECK, CHECK), form.bookmark_auto_hide, form.bookmark_bar);
        let color = if form.bookmark_bar { TEXT } else { OFF };
        draw_text(&p, (auto.0 + CHECK + 6.0, auto.1, auto.2 - CHECK - 6.0, auto.3), "自动隐藏", PX, false, color, Canvas::LEFT);
        draw_popup(&p, r(Ctl::Engine), ["必应", "百度"][form.engine.min(1)], hover == Some(Ctl::Engine));
        self.draw_field(&p, self.homepage.get(), r(Ctl::Homepage), "about:start 或任意网址");

        // 缓存与下载
        draw_popup(&p, r(Ctl::Cache), ["内存（重启清空）", "磁盘（保留登录态）"][form.cache.min(1)], hover == Some(Ctl::Cache));
        if form.cache == 1 {
            draw_slider(&p, r(Ctl::Slider), slider_pos(form.quota_mb));
            // 数据目录：页面引擎把磁盘缓存和站点数据（登录态）都放在里面，不想放系统盘就换到别的盘
            self.draw_field(&p, self.data_dir.get(), r(Ctl::DataDir), &self.data_placeholder.borrow());
            draw_button(&p, r(Ctl::DataBrowse), "浏览…", hover == Some(Ctl::DataBrowse), false);
        }
        self.draw_field(&p, self.download_dir.get(), r(Ctl::DownloadDir), "");
        draw_button(&p, r(Ctl::Browse), "浏览…", hover == Some(Ctl::Browse), false);
        draw_check_row(&p, r(Ctl::AskDownload), "每次下载前询问保存位置", form.ask_download, true);

        // 浏览器标识
        draw_popup(&p, r(Ctl::Ua), &ua_title(form.ua), hover == Some(Ctl::Ua));
        if let Some(rc) = lay.rect(Ctl::UaCustom) {
            self.draw_field(&p, self.ua_custom.get(), rc, "版本");
        }
        self.ua_sites.draw(&p, r(Ctl::UaSites));

        // 广告过滤
        draw_check_row(&p, r(Ctl::AdblockEnabled), "启用广告过滤", form.adblock_enabled, true);
        self.draw_field(&p, self.adblock_subs.get(), r(Ctl::AdblockSubs), "");
        draw_button(&p, r(Ctl::AdblockRules), "编辑自定义规则…", hover == Some(Ctl::AdblockRules), false);
        draw_button(&p, r(Ctl::AdblockUpdate), "更新规则", hover == Some(Ctl::AdblockUpdate), false);
        draw_check_row(&p, r(Ctl::AdblockTypeImage), "图片", form.adblock_types.image, true);
        draw_check_row(&p, r(Ctl::AdblockTypeScript), "脚本", form.adblock_types.script, true);
        draw_check_row(&p, r(Ctl::AdblockTypeMedia), "音视频", form.adblock_types.media, true);
        draw_check_row(&p, r(Ctl::AdblockTypeOther), "其它请求", form.adblock_types.other, true);
        draw_check_row(&p, r(Ctl::AdblockTypeHide), "隐藏页面元素（广告位）", form.adblock_types.hide, true);
        self.adblock_whitelist.draw(&p, r(Ctl::AdblockWhitelist));

        // 隐私与性能
        draw_popup(&p, r(Ctl::TabSleep), lite_core::tab_sleep::label(form.tab_sleep_minutes), hover == Some(Ctl::TabSleep));
        draw_check_row(&p, r(Ctl::PersistCookies), "内存模式加密保存 Cookie（重启后保持登录）", form.persist_cookies, true);
        draw_check_row(&p, r(Ctl::PersistLocalstorage), "内存模式加密保存 localStorage（重启后保留）", form.persist_localstorage, true);
        draw_check_row(&p, r(Ctl::HistoryEnabled), "记录浏览历史（地址与标题加密存储，可随时清空）", form.history_enabled, true);
        self.whitelist.draw(&p, r(Ctl::Whitelist));
        // 历史黑名单：这些域名不记历史；保存时清已有记录，Cookie 是否保留由用户选
        self.blacklist.draw(&p, r(Ctl::Blacklist));
        draw_check_row(&p, r(Ctl::BlacklistKeep), "保留黑名单域名的 Cookie", form.blacklist_keep, true);

        // 文字都只画在自己的矩形里（见文件开头）：一行的（卡片标题、行标签、小标题、几句一句的说明），
        // 广告过滤的状态行（按卡片的宽度折好了的），折行的几段说明
        for line in self.lines(&lay, &form) {
            line.draw(&p);
        }
        for (i, line) in self.status_lines(lay.status_ad.2).iter().enumerate() {
            p.text_in(line, (lay.status_ad.0, lay.status_ad.1 + i as f32 * STATUS_LINE_H, lay.status_ad.2, 20.0), PX, false, NOTE, Canvas::LEFT);
        }
        for (text, at) in self.notes(&lay) {
            draw_note(&p, at, text);
        }

        p.reset_clip();
        // 表单自己的滚动条
        let (offset, color) = (self.scroll.borrow().offset(), self.scroll.borrow().thumb_color());
        if let Some(thumb) = Scroll::thumb(lay.view, lay.content_h, offset) {
            p.fill_round(thumb, Scroll::THUMB_RADIUS, color);
        }
        // 底栏：压在表单上面，固定在底部
        let top = body.3 - FOOTER_H;
        p.fill((0.0, top, body.2, FOOTER_H), WHITE);
        p.hline(0.0, top, body.2, FOOTER_LINE);
        draw_button(&p, r(Ctl::Save), "保存", hover == Some(Ctl::Save), true);
        draw_button(&p, r(Ctl::Cancel), "取消", hover == Some(Ctl::Cancel), false);
    }

    /// 表单里一行的文字（卡片标题、行标签、小标题、几句一句的说明）此刻的字和位置。
    /// 画的时候照这个画，检查排版的时候照这个量，两边不会走样。
    /// 控件自己带的字（复选框的文字、下拉里的字、输入框里的提示）不在这里：它们画在控件的矩形里
    fn lines(&self, lay: &Layout, form: &Form) -> Vec<Line> {
        let (left, right) = (Canvas::LEFT, Canvas::RIGHT);
        let mut out = Vec::new();
        for (card, title) in lay.cards.iter().zip(TITLES) {
            line(&mut out, title, (card.0 + CARD_PAD, card.1 + 10.0, card.2 - CARD_PAD * 2.0, 20.0), PX, true, HEADER, left);
        }
        // 行标签：和右边的控件同一行。每张卡片的横坐标都一样；此刻没有的控件（内存模式下的滑块）自动跳过
        let card_x = lay.cards[0].0;
        for (ctl, text) in [
            (Ctl::AutoSwitch, "打开新标签后自动切换"),
            (Ctl::NewTabLinks, "点击收藏在新标签打开"),
            (Ctl::Engine, "搜索引擎"),
            (Ctl::Homepage, "主页（新标签页）"),
            (Ctl::Cache, "缓存模式"),
            (Ctl::Slider, "磁盘缓存大小"),
            (Ctl::DataDir, "数据目录"),
            (Ctl::DownloadDir, "下载目录"),
            (Ctl::Ua, "报给网站的名称"),
            (Ctl::TabSleep, "后台标签休眠"),
        ] {
            if let Some(r) = lay.rect(ctl) {
                line(&mut out, text, row_label_rect(card_x, r), PX, false, TEXT, left);
            }
        }
        if form.cache == 1 {
            line(&mut out, quota_label(form.quota_mb), lay.slider_label, PX, false, TEXT, right);
            // 数据目录下面的说明：设置里的目录这次启动没用上（见 shell::data_dir_fallback）的话是警告
            let (note, color) = if self.data_dir_broken.get() { (DATA_WARN, WARN) } else { (DATA_NOTE, NOTE) };
            line(&mut out, note, lay.note_data, NOTE_PX, false, color, left);
        } else {
            // 内存模式没有可设的上限：那一行不放滑块，写明缓存在内存里、由页面引擎自适应
            line(&mut out, "缓存大小", row_label_rect(card_x, lay.note_cache), PX, false, TEXT, left);
            line(&mut out, CACHE_NOTE, lay.note_cache, PX, false, NOTE, left);
        }
        // 小标题
        for (at, text) in [
            (lay.label_ua, "兼容站点"),
            (lay.label_subs, "规则订阅"),
            (lay.label_types, "过滤类型（不勾选的不拦截）"),
            (lay.label_awl, "广告过滤白名单"),
            (lay.label_wl, "清理白名单"),
            (lay.label_bl, "历史黑名单"),
        ] {
            line(&mut out, text, at, PX, false, TEXT, left);
        }
        out
    }

    /// 折行的几段说明此刻的位置（字见 NOTE_*）。画和检查排版都用这一份
    fn notes(&self, lay: &Layout) -> Vec<(&'static str, Rect)> {
        vec![
            (NOTE_UA, lay.note_ua),
            (NOTE_AD, lay.note_ad),
            (NOTE_AWL, lay.note_awl),
            (NOTE_SLEEP, lay.note_sleep),
            (NOTE_WL, lay.note_wl),
            (NOTE_BL, lay.note_bl),
        ]
    }

    /// 此刻排版里所有「只是文字」的地方和它们的字：一行的、折行的说明、广告过滤的状态行。
    /// 和 [`Layout::ctl`] 合起来就是画在卡片里的全部东西——自检用来核对都收在各自的卡片里
    fn texts(&self, lay: &Layout) -> Vec<(String, Rect)> {
        let form = *self.form.borrow();
        let mut out: Vec<(String, Rect)> = self.lines(lay, &form).into_iter().map(|l| (l.text, l.at)).collect();
        out.extend(self.notes(lay).into_iter().map(|(text, r)| (format!("说明「{text}」"), r)));
        out.push(("广告过滤的状态行".to_string(), lay.status_ad));
        out
    }
}

/// 往一列文字里加一行
fn line(out: &mut Vec<Line>, text: impl Into<String>, at: Rect, px: f32, bold: bool, color: gfx::Color, align: u8) {
    out.push(Line { text: text.into(), at, px, bold, color, align });
}

// ---- 鼠标 ----

impl SettingsPanel {
    /// 按住鼠标（拖滑块、拖滚动条）。鼠标消息是浮层的窗口过程转来的，捕获的也是浮层
    fn capture(&self) {
        unsafe {
            let _ = SetCapture(crate::overlay::hwnd());
        }
        self.captured.set(true);
    }

    /// 松开鼠标。失去捕获那一下（Cancel）不算松开，只把标记清掉
    fn release(&self, msg: Msg) {
        self.dragging.set(false);
        if self.captured.replace(false) && msg == Msg::Up {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    /// (x, y) 落在哪个控件上（底栏上的也算）。
    /// 底栏压在表单上面：落在底栏那一带只认「保存 / 取消」，滚到它们下面的表单控件点不着
    fn hit(&self, x: f32, y: f32, lay: &Layout) -> Option<Ctl> {
        let in_footer = y > lay.view.3;
        lay.ctl
            .iter()
            .find(|(c, r)| contains(*r, x, y) && matches!(c, Ctl::Save | Ctl::Cancel) == in_footer)
            .map(|(c, _)| *c)
    }

    /// 此刻的四个站点列表和它们的矩形
    fn editors(&self, lay: &Layout) -> [(&SiteList, Option<Rect>); 4] {
        [
            (&self.ua_sites, lay.rect(Ctl::UaSites)),
            (&self.whitelist, lay.rect(Ctl::Whitelist)),
            (&self.blacklist, lay.rect(Ctl::Blacklist)),
            (&self.adblock_whitelist, lay.rect(Ctl::AdblockWhitelist)),
        ]
    }

    fn on_move(&self, x: f32, y: f32, lay: &Layout) -> bool {
        // 借用先放掉再调 scrolled（见 clamp_scroll）
        let moved = self.scroll.borrow_mut().mouse(Msg::Move, x, y, lay.view, lay.content_h);
        let mut changed = self.scrolled(moved);
        if self.dragging.get() {
            self.drag_slider(x, lay);
            return true;
        }
        // 站点列表里悬停的「×」（底栏那一带不算，列表滚到别处去了也点不着）
        for (list, at) in self.editors(lay) {
            let hot = at
                .filter(|r| y <= lay.view.3 && contains(*r, x, y))
                .and_then(|r| list.close_at(x - r.0, y - r.1));
            changed |= list.set_hover(hot);
        }
        let hit = self.hit(x, y, lay);
        changed |= self.hover.replace(hit) != hit;
        changed
    }

    fn on_down(&self, x: f32, y: f32, lay: &Layout) -> bool {
        if self.scroll.borrow_mut().mouse(Msg::Down, x, y, lay.view, lay.content_h) {
            self.capture();
            return true;
        }
        // 站点列表：点在「×」上删那一个，点在别处焦点进输入处（底栏那一带不算）
        for (list, at) in self.editors(lay) {
            if let Some(r) = at.filter(|r| y <= lay.view.3 && contains(*r, x, y)) {
                match list.close_at(x - r.0, y - r.1) {
                    Some(i) => list.remove(i),
                    None => list.focus_input(),
                }
                return true;
            }
        }
        let Some(ctl) = self.hit(x, y, lay) else { return false };
        match ctl {
            Ctl::AutoSwitch
            | Ctl::NewTabLinks
            | Ctl::BookmarkBar
            | Ctl::BookmarkAutoHide
            | Ctl::AskDownload
            | Ctl::AdblockEnabled
            | Ctl::AdblockTypeImage
            | Ctl::AdblockTypeScript
            | Ctl::AdblockTypeMedia
            | Ctl::AdblockTypeOther
            | Ctl::AdblockTypeHide
            | Ctl::PersistCookies
            | Ctl::PersistLocalstorage
            | Ctl::HistoryEnabled
            | Ctl::BlacklistKeep => self.toggle(ctl),
            Ctl::Engine | Ctl::Cache | Ctl::Ua | Ctl::TabSleep => self.popup(ctl, lay.rect(ctl).unwrap_or_default()),
            Ctl::Slider => {
                self.dragging.set(true);
                self.capture();
                self.drag_slider(x, lay);
            }
            Ctl::Browse => self.browse(self.download_dir.get()),
            Ctl::DataBrowse => self.browse(self.data_dir.get()),
            Ctl::AdblockRules => edit_custom_rules(),
            Ctl::AdblockUpdate => self.update_rules(),
            Ctl::Save => self.save(),
            Ctl::Cancel => self.cancel(),
            // 输入框自己处理；站点列表在上面处理过了
            _ => {}
        }
        true
    }

    fn on_up(&self, msg: Msg, x: f32, y: f32, lay: &Layout) -> bool {
        let was_dragging = self.dragging.get();
        let moved = self.scroll.borrow_mut().mouse(msg, x, y, lay.view, lay.content_h);
        let scrolled = self.scrolled(moved);
        self.release(msg);
        was_dragging || scrolled
    }

    /// 手形光标：点得着的控件、站点列表、滚动条
    fn hand_at(&self, x: f32, y: f32, lay: &Layout) -> bool {
        if self.hit(x, y, lay).is_some() {
            return true;
        }
        let over_list = y <= lay.view.3 && self.editors(lay).iter().any(|(_, at)| at.is_some_and(|r| contains(r, x, y)));
        let over_bar = Scroll::thumb(lay.view, lay.content_h, self.scroll.borrow().offset()).is_some_and(|t| contains(t, x, y));
        over_list || over_bar
    }
}

// ---- 接进抽屉 ----

impl Panel for SettingsPanel {
    /// 每次打开抽屉都按设置重填一遍（上次没保存的改动不留），表单回到顶部
    fn open(&self) {
        self.load();
        self.scroll.borrow_mut().to_top();
        self.hover.set(None);
        self.place();
        crate::overlay::invalidate();
    }

    fn close(&self) {
        // 焦点还在输入框里的话先交还页面：藏起来的控件不能留着焦点
        if self.fields().iter().any(|f| f.focused()) {
            crate::window::focus_page();
        }
        for field in self.fields() {
            if field.is_valid() {
                field.show(false);
            }
        }
        self.ua_sites.hide();
        self.whitelist.hide();
        self.blacklist.hide();
        self.adblock_whitelist.hide();
        self.hover.set(None);
        self.dragging.set(false);
    }

    fn controls(&self, parent: HWND) {
        // 回车 = 保存，Esc = 取消；Tab 在各个输入框之间走
        let key: Rc<dyn Fn(Key) -> bool> = Rc::new(|key| match key {
            Key::Enter => {
                panel().save();
                true
            }
            Key::Escape => {
                panel().cancel();
                true
            }
        });
        let hooks = Hooks {
            key: Some(key),
            focus: Some(Rc::new(|_| crate::overlay::invalidate())),
            tab: Some(Rc::new(|back| panel().focus_field(back))),
            ..Hooks::default()
        };
        self.homepage.set(Field::create(parent, Scale(1.0), (0.0, 0.0, 0.0, 0.0), PX, false, hooks.clone()));
        self.download_dir.set(Field::create(parent, Scale(1.0), (0.0, 0.0, 0.0, 0.0), PX, false, hooks.clone()));
        self.data_dir.set(Field::create(parent, Scale(1.0), (0.0, 0.0, 0.0, 0.0), PX, false, hooks.clone()));
        self.adblock_subs.set(Field::create(parent, Scale(1.0), (0.0, 0.0, 0.0, 0.0), PX, false, hooks.clone()));
        self.ua_custom.set(Field::create(parent, Scale(1.0), (0.0, 0.0, 0.0, 0.0), PX, false, hooks));
        // 站点列表的输入控件带着回调，回调要能一直用到它们：从当前主窗口的静态面板实例上取
        panel().ua_sites.create(parent);
        panel().whitelist.create(parent);
        panel().blacklist.create(parent);
        panel().adblock_whitelist.create(parent);
    }

    fn resize(&self, body: Rect, s: Scale) {
        self.geom.set(Some((body, s)));
        self.place();
        self.clamp_scroll();
    }

    fn render(&self, c: &Canvas, s: Scale, body: Rect) {
        self.draw(c, s, body)
    }

    /// 鼠标事件。(x, y) 是浮层坐标，面板里用的是相对内容区左上角的
    fn mouse(&self, msg: Msg, x: f32, y: f32, body: Rect) -> bool {
        let lay = self.compute(body.2, body.3);
        let (x, y) = (x - body.0, y - body.1);
        match msg {
            Msg::Move => self.on_move(x, y, &lay),
            Msg::Down => self.on_down(x, y, &lay),
            Msg::Up | Msg::Cancel => self.on_up(msg, x, y, &lay),
            // 设置面板没有右键菜单
            Msg::Right => true,
            Msg::Leave => {
                let left = self.hover.replace(None).is_some();
                self.ua_sites.set_hover(None)
                    | self.whitelist.set_hover(None)
                    | self.blacklist.set_hover(None)
                    | self.adblock_whitelist.set_hover(None)
                    | left
            }
            Msg::Wheel(notches) => {
                // 鼠标下面是内容放不下的站点列表：先滚它
                for (list, at) in self.editors(&lay) {
                    if at.is_some_and(|r| contains(r, x, y)) && list.wheel(notches) {
                        return true;
                    }
                }
                let moved = self.scroll.borrow_mut().wheel(notches, lay.view.3, lay.content_h);
                self.scrolled(moved)
            }
        }
    }

    fn hand(&self, x: f32, y: f32, body: Rect) -> bool {
        let lay = self.compute(body.2, body.3);
        self.hand_at(x - body.0, y - body.1, &lay)
    }

    /// 输入控件问颜色
    fn colors(&self, hdc: HDC, control: HWND) -> Option<HBRUSH> {
        if self.fields().iter().any(|f| f.0 == control) {
            return fields::colors(hdc, control, WHITE);
        }
        self.ua_sites
            .colors(hdc, control)
            .or_else(|| self.whitelist.colors(hdc, control))
            .or_else(|| self.blacklist.colors(hdc, control))
            .or_else(|| self.adblock_whitelist.colors(hdc, control))
    }
}

impl SettingsPanel {
    /// 五个普通的输入框
    fn fields(&self) -> [Field; 5] {
        [self.homepage.get(), self.download_dir.get(), self.data_dir.get(), self.adblock_subs.get(), self.ua_custom.get()]
    }
}

// ---- 给自检程序用的入口（examples/settings_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 多窗口测试用：直接取指定主窗口的面板，不改变当前上下文
    pub fn for_window(id: isize) -> &'static SettingsPanel {
        panel_for(id)
    }

    /// 表单里的草稿
    pub fn form() -> Form {
        *panel().form.borrow()
    }

    /// 此刻的排版；抽屉没开着是 None
    pub fn layout() -> Option<Layout> {
        let (body, _) = panel().geom.get()?;
        Some(panel().compute(body.2, body.3))
    }

    /// 广告过滤的状态行折成的每一行，和它量出来的宽度（逻辑像素）：自检用来核对没有一行超出卡片
    pub fn status_lines() -> Option<Vec<(String, f32)>> {
        let lay = layout()?;
        let scale = panel().text_scale();
        Some(panel().status_lines(lay.status_ad.2).into_iter().map(|line| {
            let width = gfx::text_width(&line, Font::ui(PX * scale)) / scale;
            (line, width)
        }).collect())
    }

    /// 相当于点了一下复选框
    pub fn toggle(ctl: Ctl) {
        panel().toggle(ctl);
    }

    /// 相当于在下拉里选了第 `index` 项（不真弹菜单）
    pub fn select(ctl: Ctl, index: usize) {
        panel().select(ctl, index);
    }

    pub fn save() {
        panel().save();
    }

    pub fn cancel() {
        panel().cancel();
    }

    /// 输入框里的文字直接写进去 / 读出来（不经过键盘）
    pub fn set_field(ctl: Ctl, text: &str) {
        let _ = match ctl {
            Ctl::Homepage => panel().homepage.get().set_text(text),
            Ctl::DownloadDir => panel().download_dir.get().set_text(text),
            Ctl::DataDir => panel().data_dir.get().set_text(text),
            Ctl::AdblockSubs => panel().adblock_subs.get().set_text(text),
            Ctl::UaCustom => panel().ua_custom.get().set_text(text),
            _ => {}
        };
    }

    pub fn field_text(ctl: Ctl) -> String {
        match ctl {
            Ctl::DownloadDir => panel().download_dir.get().text(),
            Ctl::DataDir => panel().data_dir.get().text(),
            Ctl::AdblockSubs => panel().adblock_subs.get().text(),
            Ctl::UaCustom => panel().ua_custom.get().text(),
            _ => panel().homepage.get().text(),
        }
    }

    /// 输入控件此刻显示着没有（滚出滚动区的、没选「自定义版本」时的版本号都是藏着的）
    pub fn field_shown(ctl: Ctl) -> bool {
        match ctl {
            Ctl::DownloadDir => panel().download_dir.get().is_shown(),
            Ctl::DataDir => panel().data_dir.get().is_shown(),
            Ctl::AdblockSubs => panel().adblock_subs.get().is_shown(),
            Ctl::UaCustom => panel().ua_custom.get().is_shown(),
            _ => panel().homepage.get().is_shown(),
        }
    }

    /// 点「浏览…」时不弹对话框，直接当作选了这个目录（None = 恢复成真弹）
    pub fn auto_pick(path: Option<&str>) {
        AUTO_PICK.with(|a| a.set(path.map(str::to_string)));
    }

    /// 相当于点了一下下载目录的「浏览…」
    pub fn browse() {
        panel().browse(panel().download_dir.get());
    }

    /// 相当于点了一下数据目录的「浏览…」
    pub fn browse_data() {
        panel().browse(panel().data_dir.get());
    }

    /// 「数据目录」下面那一句说明此刻的文字（不是磁盘模式、抽屉没开：None）
    pub fn data_note() -> Option<&'static str> {
        layout()?;
        (panel().form.borrow().cache == 1).then(|| if panel().data_dir_broken.get() { DATA_WARN } else { DATA_NOTE })
    }

    /// 「数据目录」留空时输入框里的提示（默认目录在哪儿）
    pub fn data_placeholder() -> String {
        panel().data_placeholder.borrow().clone()
    }

    /// 相当于点了一下「更新规则」
    pub fn update_rules() {
        panel().update_rules();
    }

    /// 滑块右边的文字，比如「1 GB」
    pub fn slider_label() -> String {
        quota_label(panel().form.borrow().quota_mb)
    }

    /// 「磁盘缓存大小」此刻是多少（MB）
    pub fn quota_mb() -> u32 {
        panel().form.borrow().quota_mb
    }

    /// 磁盘缓存大小的滑块在不在（只有磁盘模式才有）
    pub fn slider_shown() -> bool {
        layout().is_some_and(|lay| lay.rect(Ctl::Slider).is_some())
    }

    // ---- 站点列表 ----

    fn list(ua: bool) -> &'static SiteList {
        if ua {
            &panel().ua_sites
        } else {
            &panel().whitelist
        }
    }

    /// 「兼容站点」（`ua` 为真）或「清理白名单」此刻的条目
    pub fn sites(ua: bool) -> Vec<String> {
        list(ua).value()
    }

    /// 直接把条目设成这些
    pub fn set_sites(ua: bool, items: &[&str]) {
        list(ua).set_value(items.iter().map(|s| s.to_string()).collect());
    }

    /// 直接把历史黑名单设成这些条目（第三个站点列表，和 UA / WL 分开）
    pub fn set_blacklist(items: &[&str]) {
        panel().blacklist.set_value(items.iter().map(|s| s.to_string()).collect());
    }

    pub fn blacklist() -> Vec<String> {
        panel().blacklist.value()
    }

    /// 历史黑名单的输入控件是否显示着
    pub fn blacklist_input_shown() -> bool {
        panel().blacklist.input_field().is_shown()
    }

    /// 直接把广告过滤白名单设成这些条目（第四个站点列表）
    pub fn set_adblock_whitelist(items: &[&str]) {
        panel().adblock_whitelist.set_value(items.iter().map(|s| s.to_string()).collect());
    }

    pub fn adblock_whitelist() -> Vec<String> {
        panel().adblock_whitelist.value()
    }

    /// 那个站点列表的输入控件显示着没有
    pub fn site_input_shown(ua: bool) -> bool {
        list(ua).input_field().is_shown()
    }

    /// 相当于在那个站点列表的输入处打了这段文字再回车
    pub fn type_sites(ua: bool, text: &str) {
        site_list::testing::type_text(list(ua), text);
    }

    /// 相当于在那个站点列表的输入处打了这段文字（还没回车）
    pub fn type_raw(ua: bool, text: &str) {
        site_list::testing::set_input(list(ua), text);
    }

    /// 相当于在那个站点列表的输入处按了一下退格
    pub fn backspace_sites(ua: bool) -> bool {
        site_list::testing::backspace(list(ua))
    }

    /// 输入处里此刻的文字
    pub fn site_input(ua: bool) -> String {
        site_list::testing::input_text(list(ua))
    }

    /// 硬设那个站点列表的输入处有没有焦点（None = 看输入控件自己的）
    pub fn focus_sites(ua: bool, on: Option<bool>) {
        site_list::testing::set_focus(list(ua), on);
    }

    /// 那个站点列表从第几行开始显示
    pub fn first_row(ua: bool) -> usize {
        site_list::testing::first_row(list(ua))
    }

    /// 悬停着的「×」是哪个标签的
    pub fn hover_sites(ua: bool) -> Option<usize> {
        site_list::testing::hover(list(ua))
    }

    /// 那个站点列表的输入控件该摆在浮层的哪儿（浮层坐标）：照排版算出来的位置
    pub fn site_input_spot(ua: bool) -> Option<(f32, f32, f32, f32)> {
        let (ox, oy) = origin()?;
        let at = layout()?.rect(if ua { Ctl::UaSites } else { Ctl::Whitelist })?;
        let input = site_list::testing::layout(list(ua))?.input;
        // 站点列表把输入控件摆在排版留出的位置里，上下各让 1 像素
        Some((ox + at.0 + input.0, oy + at.1 + input.1 + 1.0, input.2, input.3 - 2.0))
    }

    /// 那个站点列表的输入控件（子窗口）此刻实际摆在浮层的哪儿（浮层坐标）：和画的位置对不上就是没重摆
    pub fn site_input_rect(ua: bool) -> Option<(f32, f32, f32, f32)> {
        let field = list(ua).input_field();
        if !field.is_valid() {
            return None;
        }
        let overlay = crate::overlay::hwnd();
        let (mut r, mut at) = (RECT::default(), POINT::default());
        unsafe {
            let _ = GetWindowRect(field.0, &mut r);
            let _ = ClientToScreen(overlay, &mut at);
        }
        let s = Scale::for_window(overlay);
        Some((s.logical(r.left - at.x), s.logical(r.top - at.y), s.logical(r.right - r.left), s.logical(r.bottom - r.top)))
    }

    // ---- 坐标（浮层坐标），给自检往上面点鼠标用 ----

    /// 内容区的原点；抽屉没开着是 None
    fn origin() -> Option<(f32, f32)> {
        panel().geom.get().map(|(body, _)| (body.0, body.1))
    }

    fn center(r: Rect) -> (f32, f32) {
        (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0)
    }

    /// 一个控件的中心
    pub fn center_of(ctl: Ctl) -> Option<(f32, f32)> {
        let (ox, oy) = origin()?;
        layout()?.rect(ctl).map(|r| center((ox + r.0, oy + r.1, r.2, r.3)))
    }

    /// 某个站点列表里第 `i` 个标签的「×」的中心
    pub fn close_spot(ua: bool, i: usize) -> Option<(f32, f32)> {
        let (ox, oy) = origin()?;
        let r = layout()?.rect(if ua { Ctl::UaSites } else { Ctl::Whitelist })?;
        let chip = site_list::testing::layout(list(ua))?.chips.get(i)?.1;
        Some((ox + r.0 + chip.0 + chip.2 - 8.0, oy + r.1 + chip.1 + chip.3 / 2.0))
    }

    /// 把滑块拖到某个位置（0 最左、1 最右；发真实的鼠标消息）
    pub fn drag_slider(pos: f32) -> Option<()> {
        let (body, _) = panel().geom.get()?;
        let lay = panel().compute(body.2, body.3);
        let r = lay.rect(Ctl::Slider)?;
        let (y, inner) = (body.1 + r.1 + r.3 / 2.0, r.2 - THUMB * 2.0);
        let to = body.0 + r.0 + THUMB + inner * pos.clamp(0.0, 1.0);
        crate::overlay::testing::drag(body.0 + r.0 + THUMB + 1.0, y, to, y);
        Some(())
    }

    /// 表单卷上去的距离
    pub fn scroll_offset() -> f32 {
        panel().scroll.borrow().offset()
    }

    /// 滚动条滑块的矩形（浮层坐标）；内容不用滚就没有
    pub fn thumb() -> Option<(f32, f32, f32, f32)> {
        let lay = layout()?;
        let (ox, oy) = origin()?;
        Scroll::thumb(lay.view, lay.content_h, panel().scroll.borrow().offset()).map(|r| (ox + r.0, oy + r.1, r.2, r.3))
    }

    /// 悬停着的控件
    pub fn hover() -> Option<Ctl> {
        panel().hover.get()
    }

    /// 广告过滤卡片里那一行状态
    pub fn adblock_status() -> String {
        SettingsPanel::adblock_status()
    }

    /// 顶掉广告过滤状态行的文字（None = 恢复真状态）并重排：试「地址：原因」折成好几行时卡片够不够高
    pub fn force_status(text: Option<&str>) {
        *panel().forced_status.borrow_mut() = text.map(str::to_string);
        panel().relayout();
    }

    /// 此刻画在卡片里的文字和它们的位置（浮层坐标）：一行的、折行的说明、广告过滤的状态行。
    /// 和 `layout().ctl` 合起来就是卡片里的全部东西，自检用来核对都收在各自的卡片里
    pub fn texts() -> Vec<(String, (f32, f32, f32, f32))> {
        let (Some(lay), Some((ox, oy))) = (layout(), origin()) else { return Vec::new() };
        panel().texts(&lay).into_iter().map(|(text, r)| (text, (ox + r.0, oy + r.1, r.2, r.3))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_stack_below_each_other_with_their_gaps() {
        let gaps = [CARD_GAP, CARD_GAP, FORM_BOTTOM];
        let (ys, h) = stack_cards(&[100.0, 80.0, 50.0], &gaps);
        assert_eq!(ys, vec![16.0, 128.0, 220.0]);
        assert_eq!(h, 274.0);
    }

    #[test]
    fn taller_cards_push_the_rest_down() {
        let gaps = [CARD_GAP, CARD_GAP, FORM_BOTTOM];
        let (ys, h) = stack_cards(&[164.0, 80.0, 82.0], &gaps);
        assert_eq!(ys, vec![16.0, 192.0, 284.0]);
        assert_eq!(h, 370.0);
    }

    #[test]
    fn no_cards_leaves_only_the_top_margin() {
        assert_eq!(stack_cards(&[], &[]), (Vec::new(), FORM_TOP));
    }

    /// 卡片的高度就是「最低的那样东西 + 下边的留白」：控件在最低处留得多一点，说明在最低处留得少一点
    #[test]
    fn a_card_is_exactly_as_tall_as_its_lowest_content() {
        assert_eq!(CardContent::default().height(), CARD_BOTTOM);
        let mut c = CardContent::default();
        c.add(Ctl::Engine, (170.0, 36.0, 216.0, 26.0));
        assert_eq!(c.height(), 36.0 + 26.0 + CARD_BOTTOM);
        // 说明比控件低：卡片到说明的下沿为止
        c.text((14.0, 80.0, 300.0, 34.0));
        assert_eq!(c.height(), 80.0 + 34.0 + NOTE_BOTTOM);
        // 再加一段不那么低的文字，卡片不变
        c.text((14.0, 20.0, 300.0, 20.0));
        assert_eq!(c.height(), 80.0 + 34.0 + NOTE_BOTTOM);
        // 又加了一个更低的控件
        c.add(Ctl::Homepage, (170.0, 200.0, 216.0, 24.0));
        assert_eq!(c.height(), 200.0 + 24.0 + CARD_BOTTOM);
    }

    #[test]
    fn long_status_text_wraps_inside_the_card() {
        // 量字宽的换成「一个字符 10 宽」：折行的规则不用字体也能验
        let width_of = |t: &str| t.chars().count() as f32 * 10.0;
        assert_eq!(wrap_with("已加载 3 条", 200.0, width_of), vec!["已加载 3 条"]);
        // 一个比整行还长的地址：按字符硬拆，一行都不超过宽度，字符一个不少
        let url = "https://example.com/a-deliberately-long-subscription-address/rules.txt";
        let lines = wrap_with(url, 150.0, width_of);
        assert_eq!(lines.concat(), url);
        assert!(lines.iter().all(|l| l.len() <= 15 && !l.is_empty()), "{lines:?}");
        assert!(lines.len() > 1);
        // 「⚠ 地址：原因」：地址拆得开，汉字之间也拆得开，换出来的几行拼回去还是这段话
        let text = format!("⚠ {url}：由于目标计算机积极拒绝，无法连接。 (os error 10061)");
        let lines = wrap_with(&text, 150.0, width_of);
        assert!(lines.len() >= 3, "{lines:?}");
        assert!(lines.iter().all(|l| width_of(l) <= 150.0), "{lines:?}");
        let squashed = |s: &str| s.replace(' ', "");
        assert_eq!(squashed(&lines.concat()), squashed(&text));
        assert_eq!(wrap_with("", 150.0, width_of), Vec::<String>::new());
    }

    // ---- 排版规矩的检查：把各种状态都排一遍 ----

    /// 一轮排版检查的「状态」。抽屉最窄 440（窗口最窄 560 时它也这么宽），往宽了随便拉
    #[derive(Clone, Copy, Debug)]
    struct State {
        width: f32,
        /// 0 内存 / 1 磁盘
        cache: usize,
        /// 浏览器标识选了「自定义版本…」
        custom: bool,
        /// 四个站点列表各放几个短域名（折成 1 到 5 行）
        items: usize,
        /// 状态行是一句长出错（折成好几行）
        long_status: bool,
        /// 数据目录这次启动没用上，那一句说明换成更长的警告
        broken_dir: bool,
    }

    const PLAIN: State = State { width: 440.0, cache: 0, custom: false, items: 1, long_status: false, broken_dir: false };

    /// 更新出错时的状态行：一行放不下
    const LONG_STATUS: &str =
        "⚠ http://127.0.0.1:1/a-deliberately-long-subscription-address.example.com/rules.txt：由于目标计算机积极拒绝，无法连接。 (os error 10061)";

    /// 要扫的所有状态：宽度 × 缓存模式 × 自定义版本 × 站点列表的条数 ×（短状态、好目录 / 长状态、坏目录）
    fn states() -> Vec<State> {
        let mut out = Vec::new();
        for width in [440.0, 520.0, 700.0, 1100.0] {
            for cache in [0, 1] {
                for custom in [false, true] {
                    for items in [0, 1, 4, 9, 14, 30] {
                        out.push(State { width, cache, custom, items, long_status: false, broken_dir: false });
                        out.push(State { width, cache, custom, items, long_status: true, broken_dir: true });
                    }
                }
            }
        }
        out
    }

    /// 按状态摆好一个面板，排好版
    fn laid_out(s: State) -> (SettingsPanel, Layout) {
        let p = SettingsPanel::new();
        {
            let mut f = p.form.borrow_mut();
            f.cache = s.cache;
            f.ua = if s.custom { Preset::Custom(0).index() } else { 0 };
        }
        p.data_dir_broken.set(s.broken_dir);
        *p.forced_status.borrow_mut() = s.long_status.then(|| LONG_STATUS.to_string());
        // 站点列表按它将来的宽度折行：先摆到那么宽的地方
        let inner = s.width - CARD_X * 2.0 - CARD_PAD * 2.0;
        for list in [&p.ua_sites, &p.whitelist, &p.blacklist, &p.adblock_whitelist] {
            list.set_value((0..s.items).map(|i| format!("site{i}.example.com")).collect());
            list.move_to((0.0, 0.0, inner, 1000.0), Scale(1.0), (0.0, 0.0, inner, 1000.0));
        }
        let lay = p.compute(s.width, 900.0);
        (p, lay)
    }

    /// `r` 整个在 `card` 里
    fn within(r: Rect, card: Rect) -> bool {
        r.0 >= card.0 - 0.5 && r.0 + r.2 <= card.0 + card.2 + 0.5 && r.1 >= card.1 - 0.5 && r.1 + r.3 <= card.1 + card.3 + 0.5
    }

    /// 两个矩形有没有碰到
    fn overlap(a: Rect, b: Rect) -> bool {
        a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
    }

    /// 排版规矩一：每样东西都在自己的卡片里——控件、一行的文字、折行的说明，哪种状态都一样
    #[test]
    fn every_card_holds_its_own_content_whatever_the_state() {
        for s in states() {
            let (p, lay) = laid_out(s);
            for (ctl, r) in lay.ctl.iter().filter(|(c, _)| !matches!(c, Ctl::Save | Ctl::Cancel)) {
                assert!(lay.cards.iter().any(|card| within(*r, *card)), "{s:?}：{ctl:?} {r:?} 出了卡片");
            }
            for (text, r) in p.texts(&lay) {
                assert!(lay.cards.iter().any(|card| within(r, *card)), "{s:?}：「{text}」{r:?} 出了卡片");
            }
        }
    }

    /// 规矩一的另一半：卡片的底边正好在最低的那样东西下面。留白多了空一大块，少了就是文字顶出边框
    #[test]
    fn every_card_ends_right_below_its_lowest_content() {
        for s in states() {
            let (p, lay) = laid_out(s);
            let texts = p.texts(&lay);
            for (i, card) in lay.cards.iter().enumerate() {
                let (mut ctl, mut text): (f32, f32) = (0.0, 0.0);
                for (_, r) in lay.ctl.iter().filter(|(_, r)| within(*r, *card)) {
                    ctl = ctl.max(r.1 + r.3);
                }
                for (_, r) in texts.iter().filter(|(_, r)| within(*r, *card)) {
                    text = text.max(r.1 + r.3);
                }
                let pad = if text > ctl { NOTE_BOTTOM } else { CARD_BOTTOM };
                assert!(ctl > 0.0, "{s:?}：第 {i} 张卡片里没有控件");
                let bottom = card.1 + card.3;
                assert!(
                    (bottom - ctl.max(text) - pad).abs() < 0.5,
                    "{s:?}：第 {i} 张卡片的底边离最低的内容 {}，应该是 {}",
                    bottom - ctl.max(text),
                    pad
                );
            }
        }
    }

    /// 同一张卡片里谁也不压谁：控件和控件、控件和文字、文字和文字都不重叠。
    /// 以前「广告过滤白名单」下面的说明伸出了卡片、压到下一张卡片的顶边，这一条就该拦下
    #[test]
    fn nothing_in_a_card_overlaps_anything_else() {
        for s in states() {
            let (p, lay) = laid_out(s);
            let mut things: Vec<(String, Rect)> = lay.ctl.iter().filter(|(c, _)| !matches!(c, Ctl::Save | Ctl::Cancel)).map(|(c, r)| (format!("{c:?}"), *r)).collect();
            things.extend(p.texts(&lay));
            for a in 0..things.len() {
                for b in a + 1..things.len() {
                    let ((ta, ra), (tb, rb)) = (&things[a], &things[b]);
                    assert!(!overlap(*ra, *rb), "{s:?}：「{ta}」{ra:?} 压到了「{tb}」{rb:?}");
                }
            }
        }
    }

    /// 排版规矩二：文字在自己的矩形里放得下。折行的说明折出来的行数不超出矩形的高度（多出来的行画不出来）；
    /// 一行的文字不用截就放得下（截了信息就少了）。抽屉拉到最窄也得成立
    #[test]
    fn text_fits_the_rect_it_is_drawn_in() {
        crate::gfx::startup();
        let width_of = |t: &str, px: f32| gfx::text_width(t, Font::ui(px));
        for s in states() {
            let (p, lay) = laid_out(s);
            let form = *p.form.borrow();
            for (text, r) in p.notes(&lay) {
                let lines = wrap_with(text, r.2, |t| width_of(t, NOTE_PX));
                assert!(lines.len() as f32 * NOTE_LINE_H <= r.3 + 0.5, "{s:?}：说明「{text}」要折 {} 行，矩形只有 {} 高", lines.len(), r.3);
            }
            for line in p.lines(&lay, &form) {
                let w = width_of(&line.text, line.px);
                assert!(w <= line.at.2 + 0.5, "{s:?}：「{}」量出来 {w} 宽，矩形只有 {} 宽（要被截成「…」）", line.text, line.at.2);
            }
            for line in p.status_lines(lay.status_ad.2) {
                let w = width_of(&line, PX);
                assert!(w <= lay.status_ad.2 + 0.5, "{s:?}：状态行「{line}」量出来 {w} 宽，卡片里只有 {} 宽", lay.status_ad.2);
            }
        }
    }

    /// 哪张卡片里的东西多了，就只有它长高：磁盘模式多出数据目录那一块、状态行多折几行、站点列表多几行
    #[test]
    fn only_the_card_whose_content_grew_gets_taller() {
        let plain = laid_out(PLAIN).1;
        let others_unchanged = |lay: &Layout, grown: usize| {
            for i in 0..5 {
                if i != grown {
                    assert_eq!(lay.cards[i].3, plain.cards[i].3, "第 {i} 张卡片的内容没变，不该长高");
                }
            }
            // 表单长出来的正是这一张卡片长出来的
            let grew = lay.cards[grown].3 - plain.cards[grown].3;
            assert!((lay.content_h - plain.content_h - grew).abs() < 0.5);
        };
        let disk = laid_out(State { cache: 1, ..PLAIN }).1;
        assert_eq!(disk.cards[1].3, plain.cards[1].3 + DATA_SECTION_H);
        others_unchanged(&disk, 1);
        let long = laid_out(State { long_status: true, ..PLAIN }).1;
        assert!(long.status_lines >= 3, "测试用的状态行要折成不止一行（{}）", long.status_lines);
        assert_eq!(long.cards[3].3, plain.cards[3].3 + STATUS_LINE_H * (long.status_lines - 1) as f32);
        others_unchanged(&long, 3);
        // 只给「兼容站点」塞 14 条：只有浏览器标识卡长高，长出来的正是多出来的那几行
        let (p, _) = laid_out(PLAIN);
        p.ua_sites.set_value((0..14).map(|i| format!("site{i}.example.com")).collect());
        let lay = p.compute(PLAIN.width, 900.0);
        let more = site_list::height(p.ua_sites.rows()) - site_list::height(1);
        assert!(more > 0.0, "14 条要折成不止一行");
        assert_eq!(lay.cards[2].3, plain.cards[2].3 + more);
        others_unchanged(&lay, 2);
    }

    #[test]
    fn the_cache_slider_jumps_between_steps() {
        // 默认卡片里的滑块：130 宽
        let r = (170.0, 74.0, 130.0, 24.0);
        let inner = r.2 - THUMB * 2.0;
        // 每一档：由大小算出位置，由位置找回的还是这一档
        for (i, &mb) in QUOTA_STEPS.iter().enumerate() {
            let pos = slider_pos(mb);
            assert!((pos * (QUOTA_STEPS.len() - 1) as f32 - i as f32).abs() < 1e-3, "{mb} MB");
            let x = r.0 + THUMB + inner * pos;
            assert_eq!(QUOTA_STEPS[SettingsPanel::step_at(x, r)], mb);
        }
        // 拖出两头：停在端点那一档
        assert_eq!(SettingsPanel::step_at(-100.0, r), 0);
        assert_eq!(SettingsPanel::step_at(10_000.0, r), QUOTA_STEPS.len() - 1);
        // 设置里的数不在档位上（旧版本按内存百分比存的）：拇指停在最近的档位，文字照旧写这个数
        assert_eq!(QUOTA_STEPS[quota_step(100)], 128);
        assert_eq!(slider_pos(100), slider_pos(128));
        assert_eq!(quota_label(100), "100 MB");
    }

    #[test]
    fn the_cache_slider_only_exists_in_disk_mode() {
        let p = SettingsPanel::new();
        let lay = p.compute(440.0, 700.0);
        assert!(lay.rect(Ctl::Slider).is_none(), "内存模式：缓存在内存里，由页面引擎自适应，没有滑块");
        // 那一行换成说明：在控件列里，右缘贴卡片的右边距
        let note = lay.note_cache;
        assert!((note.0 - lay.cards[1].0 - CARD_CTRL_X).abs() < 0.5 && (note.2 - 216.0).abs() < 0.5);
        assert!((lay.cards[1].0 + lay.cards[1].2 - CARD_PAD - note.0 - note.2).abs() < 0.5);
        // 内存模式下「下载目录」的位置，等下和磁盘模式比
        let dir_before = lay.rect(Ctl::DownloadDir);
        // 切到磁盘模式：滑块出现在「缓存模式」的下一行，不和「数据目录」重叠，右边的文字在它右边
        p.select(Ctl::Cache, 1);
        let lay = p.compute(440.0, 700.0);
        let (slider, mode) = (lay.rect(Ctl::Slider).unwrap(), lay.rect(Ctl::Cache).unwrap());
        assert!(slider.1 >= mode.1 + mode.3);
        assert!(slider.1 + slider.3 <= lay.rect(Ctl::DataDir).unwrap().1 + 0.5);
        assert!(lay.slider_label.0 >= slider.0 + slider.2);
        assert!((slider.0 - lay.cards[1].0 - CARD_CTRL_X).abs() < 0.5);
        // 拖到中间：落在正中的那一档
        p.drag_slider(slider.0 + THUMB + (slider.2 - THUMB * 2.0) * 0.5, &lay);
        assert_eq!(p.form.borrow().quota_mb, QUOTA_STEPS[(QUOTA_STEPS.len() - 1) / 2]);
        // 切回内存：滑块收起，数留着（设置里还是它），「下载目录」回到原位
        p.select(Ctl::Cache, 0);
        let lay = p.compute(440.0, 700.0);
        assert!(lay.rect(Ctl::Slider).is_none());
        assert_eq!(lay.rect(Ctl::DownloadDir), dir_before);
        assert_eq!(p.form.borrow().quota_mb, QUOTA_STEPS[(QUOTA_STEPS.len() - 1) / 2]);
    }

    /// 数据目录那一行（输入框 + 「浏览…」+ 一句说明）只在磁盘模式下有，夹在滑块和下载目录之间
    #[test]
    fn the_data_dir_row_sits_between_the_slider_and_the_download_dir() {
        let p = SettingsPanel::new();
        let memory = p.compute(440.0, 700.0);
        assert!(memory.rect(Ctl::DataDir).is_none() && memory.rect(Ctl::DataBrowse).is_none(), "内存模式没有磁盘缓存，不出数据目录");
        p.select(Ctl::Cache, 1);
        let lay = p.compute(440.0, 700.0);
        let (data, browse, download) = (lay.rect(Ctl::DataDir).unwrap(), lay.rect(Ctl::DataBrowse).unwrap(), lay.rect(Ctl::DownloadDir).unwrap());
        let (slider, note) = (lay.rect(Ctl::Slider).unwrap(), lay.note_data);
        // 自上而下：滑块、数据目录、说明、下载目录，谁也不压谁
        assert!(data.1 >= slider.1 + slider.3);
        assert!(note.1 >= data.1 + data.3 && note.1 >= browse.1 + browse.3);
        assert!(download.1 >= note.1 + note.3);
        // 和下载目录那一行同样的摆法：输入框在控件列里，「浏览…」贴卡片的右缘、压不着输入框
        let dl_browse = lay.rect(Ctl::Browse).unwrap();
        assert_eq!((data.0, data.2), (download.0, download.2));
        assert_eq!((browse.0, browse.2, browse.3), (dl_browse.0, dl_browse.2, dl_browse.3));
        assert!(browse.0 >= data.0 + data.2);
        assert!((lay.cards[1].0 + lay.cards[1].2 - CARD_PAD - browse.0 - browse.2).abs() < 0.5);
        // 说明从卡片的左边距起，和别的说明对齐
        assert!((note.0 - lay.cards[1].0 - CARD_PAD).abs() < 0.5);
        // 这一行底下的各行整体下移一块，卡片跟着长高，再往下的卡片也跟着下移
        assert!((download.1 - memory.rect(Ctl::DownloadDir).unwrap().1 - DATA_SECTION_H).abs() < 0.5);
        assert!((lay.rect(Ctl::AskDownload).unwrap().1 - memory.rect(Ctl::AskDownload).unwrap().1 - DATA_SECTION_H).abs() < 0.5);
        assert!((lay.cards[1].3 - memory.cards[1].3 - DATA_SECTION_H).abs() < 0.5);
        assert!((lay.cards[2].1 - memory.cards[2].1 - DATA_SECTION_H).abs() < 0.5);
        assert!((lay.content_h - memory.content_h - DATA_SECTION_H).abs() < 0.5);
        // 「每次下载前询问保存位置」还在卡片里
        let ask = lay.rect(Ctl::AskDownload).unwrap();
        assert!(ask.1 + ask.3 <= lay.cards[1].1 + lay.cards[1].3);
    }

    #[test]
    fn a_field_rolled_out_of_view_is_hidden_and_one_on_the_edge_is_cut() {
        let view = (0.0, 0.0, 440.0, 600.0);
        assert_eq!(inside((10.0, 20.0, 100.0, 24.0), view), Some((10.0, 20.0, 100.0, 24.0)));
        // 下沿压着滚动区的底：只露出里面的 10 像素
        assert_eq!(inside((10.0, 590.0, 100.0, 24.0), view), Some((10.0, 590.0, 100.0, 10.0)));
        // 露出来的不到 8 像素、或者整个在外面：藏起来
        assert_eq!(inside((10.0, 595.0, 100.0, 24.0), view), None);
        assert_eq!(inside((10.0, 650.0, 100.0, 24.0), view), None);
    }

    #[test]
    fn cards_follow_the_drawer_width_and_controls_line_up() {
        let p = SettingsPanel::new();
        let (w, h) = (440.0, 656.0);
        let lay = p.compute(w, h);
        assert!(lay.cards.iter().all(|c| (c.2 - 400.0).abs() < 0.5), "{:?}", lay.cards);
        // 控件列的左缘是 170，右缘到卡片右缘都是 14
        for ctl in [Ctl::Engine, Ctl::Homepage, Ctl::Cache, Ctl::Ua] {
            let r = lay.rect(ctl).unwrap();
            assert!((r.0 - lay.cards[0].0 - CARD_CTRL_X).abs() < 0.5, "{ctl:?}: {r:?}");
            assert!((lay.cards[0].0 + lay.cards[0].2 - CARD_PAD - (r.0 + r.2)).abs() < 0.5, "{ctl:?}: {r:?}");
        }
        // 订阅地址长：输入框不占 170 的控件列，左缘 86，默认卡片里宽 300；标签右缘离它 8
        let subs = lay.rect(Ctl::AdblockSubs).unwrap();
        assert!((subs.0 - lay.cards[3].0 - SUBS_CTRL_X).abs() < 0.5);
        assert!((subs.2 - 300.0).abs() < 0.5);
        assert!((lay.label_subs.0 + lay.label_subs.2 + 8.0 - subs.0).abs() < 0.5);
        // 四个站点列表铺满卡片宽度（左右各 14），1 行时 24 高
        for (ctl, card) in [(Ctl::UaSites, &lay.cards[2]), (Ctl::Blacklist, &lay.cards[4]), (Ctl::Whitelist, &lay.cards[4]), (Ctl::AdblockWhitelist, &lay.cards[3])] {
            let r = lay.rect(ctl).unwrap();
            assert!((r.0 - card.0 - CARD_PAD).abs() < 0.5 && (card.0 + card.2 - CARD_PAD - r.0 - r.2).abs() < 0.5);
            assert_eq!(r.3, 24.0);
        }
        assert_eq!(lay.content_h, 1443.0);
        // 拉宽到 700：卡片 660，站点列表 632
        let wide = p.compute(700.0, h);
        assert!(wide.cards.iter().all(|c| (c.2 - 660.0).abs() < 0.5));
        assert_eq!(wide.rect(Ctl::UaSites).unwrap().2, 632.0);
        assert_eq!(wide.rect(Ctl::UaSites).unwrap().0, CARD_X + CARD_PAD);
        assert_eq!(wide.rect(Ctl::AdblockSubs).unwrap().2, 560.0);
        // 缩回去：和原来一模一样
        assert_eq!(p.compute(w, h), lay);
    }

    #[test]
    fn the_footer_sticks_to_the_bottom_and_the_form_scrolls_above_it() {
        let p = SettingsPanel::new();
        let lay = p.compute(440.0, 700.0);
        assert_eq!(lay.rect(Ctl::Save), Some((340.0, 659.0, 80.0, 30.0)));
        assert_eq!(lay.rect(Ctl::Cancel), Some((252.0, 659.0, 80.0, 30.0)));
        assert_eq!(lay.view, (0.0, 0.0, 440.0, 648.0));
        assert!(lay.content_h > lay.view.3, "表单比滚动区高，能上下滚");
        // 抽屉变矮 200：底栏跟着上移，滚动区矮 200，表单本身不变
        let short = p.compute(440.0, 500.0);
        assert_eq!(short.rect(Ctl::Save).unwrap().1, 459.0);
        assert_eq!(short.view.3, 448.0);
        assert_eq!(short.content_h, lay.content_h);
        assert_eq!(short.cards, lay.cards);
    }

    #[test]
    fn the_custom_version_field_takes_space_from_the_popup() {
        let p = SettingsPanel::new();
        assert!(p.compute(440.0, 700.0).rect(Ctl::UaCustom).is_none());
        p.form.borrow_mut().ua = Preset::Custom(0).index();
        let lay = p.compute(440.0, 700.0);
        let (popup, custom) = (lay.rect(Ctl::Ua).unwrap(), lay.rect(Ctl::UaCustom).unwrap());
        // 下拉右缘 = 版本号输入框左缘 − 8，不重叠
        assert!((popup.0 + popup.2 + 8.0 - custom.0).abs() < 0.5);
        assert!((lay.cards[2].0 + lay.cards[2].2 - CARD_PAD - (custom.0 + custom.2)).abs() < 0.5);
    }

    #[test]
    fn bookmark_bar_switches_share_a_row_without_overlapping() {
        let p = SettingsPanel::new();
        let lay = p.compute(440.0, 700.0);
        let (a, b) = (lay.rect(Ctl::BookmarkBar).unwrap(), lay.rect(Ctl::BookmarkAutoHide).unwrap());
        assert_eq!(a.1, b.1);
        assert!(b.0 >= a.0 + a.2);
        assert!(b.0 + b.2 <= lay.cards[0].0 + lay.cards[0].2 - CARD_PAD + 0.5);
    }

    #[test]
    fn a_switched_off_switch_does_not_toggle() {
        let p = SettingsPanel::new();
        p.toggle(Ctl::BookmarkAutoHide);
        assert!(!p.form.borrow().bookmark_auto_hide, "收藏栏没显示时「自动隐藏」点不动");
        p.toggle(Ctl::BookmarkBar);
        p.toggle(Ctl::BookmarkAutoHide);
        assert!(p.form.borrow().bookmark_auto_hide);
    }

    /// 后台标签休眠是隐私卡里的一个下拉：和别的控件列对齐，选项从 5 分钟到 24 小时再到永不休眠
    #[test]
    fn the_sleep_time_popup_sits_in_the_control_column() {
        let p = SettingsPanel::new();
        let lay = p.compute(440.0, 700.0);
        let r = lay.rect(Ctl::TabSleep).unwrap();
        assert!((r.0 - lay.cards[4].0 - CARD_CTRL_X).abs() < 0.5, "{r:?}");
        assert!((lay.cards[4].0 + lay.cards[4].2 - CARD_PAD - (r.0 + r.2)).abs() < 0.5, "{r:?}");
        // 说明在它下面，不压着下面的复选框
        assert!(lay.note_sleep.1 >= r.1 + r.3);
        assert!(lay.rect(Ctl::PersistCookies).unwrap().1 >= lay.note_sleep.1 + lay.note_sleep.3);
        // 选「永不休眠」写进草稿；再选回第一档 5 分钟
        p.select(Ctl::TabSleep, lite_core::tab_sleep::choice_index(lite_core::tab_sleep::NEVER));
        assert_eq!(p.form.borrow().tab_sleep_minutes, lite_core::tab_sleep::NEVER);
        p.select(Ctl::TabSleep, 0);
        assert_eq!(p.form.borrow().tab_sleep_minutes, lite_core::tab_sleep::MIN_MINUTES);
    }

    #[test]
    fn selecting_past_the_last_item_lands_on_the_last_one() {
        let p = SettingsPanel::new();
        p.select(Ctl::Engine, 7);
        assert_eq!(p.form.borrow().engine, 1);
        p.select(Ctl::Ua, 99);
        assert_eq!(p.form.borrow().ua, Preset::Custom(0).index());
    }

    /// 表单卷上去了、有控件正好滚到底栏下面：点「保存 / 取消」不能被那个控件挡住
    #[test]
    fn footer_buttons_win_clicks_when_the_form_scrolls_behind_them() {
        let p = SettingsPanel::new();
        let mut overlapping = 0;
        for offset in [0.0, 100.0, 200.0, 300.0, 400.0, 500.0, 600.0, 700.0, 800.0, 900.0] {
            let lay0 = p.compute(440.0, 700.0);
            p.scroll.borrow_mut().jump(offset, lay0.view.3, lay0.content_h);
            let lay = p.compute(440.0, 700.0);
            let save = lay.rect(Ctl::Save).unwrap();
            let (sx, sy) = (save.0 + save.2 / 2.0, save.1 + save.3 / 2.0);
            if lay.ctl.iter().any(|(c, r)| !matches!(c, Ctl::Save | Ctl::Cancel) && contains(*r, sx, sy)) {
                overlapping += 1;
            }
            assert_eq!(p.hit(sx, sy, &lay), Some(Ctl::Save), "scroll offset {offset}");
            // 底栏那一带里、底栏按钮以外的地方也点不到滚到下面的表单控件
            assert_eq!(p.hit(lay.cards[4].0, sy, &lay), None, "scroll offset {offset}");
        }
        assert!(overlapping > 0, "用例要覆盖到「表单控件正好滚到保存按钮下面」的情况");
    }

    /// 把设置页离屏画成 PNG（人工核对排版）：
    ///   cargo test -p shell-windows --lib -- --ignored render_settings_preview --nocapture
    #[test]
    #[ignore]
    fn render_settings_preview() {
        use crate::drawer;
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        crate::gfx::startup();
        let p = SettingsPanel::new();
        p.form.borrow_mut().auto_switch = true;
        p.form.borrow_mut().bookmark_bar = true;
        p.form.borrow_mut().bookmark_auto_hide = true;
        // 磁盘模式，滑块才画得出来
        p.form.borrow_mut().cache = 1;
        p.form.borrow_mut().quota_mb = 1536;
        p.form.borrow_mut().ua = Preset::Custom(0).index();
        p.form.borrow_mut().history_enabled = true;
        p.scroll.borrow_mut().jump(0.0, 1.0, f32::INFINITY);
        p.ua_sites.set_value(
            ["atcoder.jp", "example.com", "*.github.com", "a-very-long-domain-name-for-checking-ellipsis.example.org"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        );
        p.whitelist.set_value((0..14).map(|i| format!("site{i}.example.com")).collect());
        p.blacklist.set_value(["ads.example.com", "*.tracker.example"].iter().map(|s| s.to_string()).collect());
        p.form.borrow_mut().blacklist_keep = true;
        // 数据目录留空：输入框里是默认目录的提示
        p.data_placeholder.replace(r"默认：C:\Users\me\AppData\Local\X1Browser\webview2".into());
        site_list::testing::set_focus(&p.ua_sites, Some(true));

        let (w, h) = (1240, 1620);
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, h).expect("离屏画布");
        unsafe {
            ReleaseDC(None, screen);
        }
        c.clear(gfx::rgb(0xE8, 0xEA, 0xED));
        // (左边, 宽, 表单卷上去多少, 缓存模式)：前两幅磁盘模式画出滑块，最后一幅内存模式、窄卡片，看那一行的说明
        for (x, width, scroll, cache) in [(8.0, 440.0, 0.0, 1), (464.0, 440.0, 760.0, 1), (920.0, 312.0, 300.0, 0)] {
            p.form.borrow_mut().cache = cache;
            let top = 8.0;
            c.fill_at(x as i32, top as i32, width as i32, h - 16, WHITE);
            drawer::render_header(&c, Scale(1.0), x, top, width, drawer::Drawer::Settings.title(), false, None, false);
            let body = (x, top + drawer::HEADER_H, width, h as f32 - 16.0 - drawer::HEADER_H);
            p.scroll.borrow_mut().jump(scroll, body.3 - FOOTER_H, f32::INFINITY);
            p.resize(body, Scale(1.0));
            p.draw(&c, Scale(1.0), body);
        }
        let path = std::env::temp_dir().join("lite-settings-preview.png");
        let saved = c.save_png(&path.to_string_lossy());
        eprintln!("预览图: {}", path.display());
        assert!(saved);
    }
}
