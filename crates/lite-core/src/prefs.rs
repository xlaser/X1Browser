//! 用户设置（settings.ini，内容整体加密存储——homepage 也是网址，
//! 不落明文；加密为 XOR+base64 防扫描，非密码学强度）。
//! 迁自原 shell.rs 的 Prefs；之后新增的字段只追加键，旧版本读到会忽略。
//! 内存里的设置整个进程只有一份（[`SharedPrefs`]），所有窗口共用；别在窗口里各读一份。

pub const SEARCH_BING: &str = "https://cn.bing.com/search?q=";
pub const SEARCH_BAIDU: &str = "https://www.baidu.com/s?wd=";

use std::cell::RefCell;
use std::rc::Rc;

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
    /// 缓存模式：memory（隐私模式，缓存在内存里，重启清空） / disk（缓存落盘，保留登录态）
    pub cache_backend: String,
    /// 磁盘缓存的上限（MB），只对 disk 模式有意义：Windows 壳把它交给页面引擎（见 [`crate::cache`]）。
    /// 内存模式的缓存在内存里，由页面引擎自适应。Linux 壳的内存模式另拿它当内存盘的上限
    pub cache_quota_mb: u32,
    /// 页面引擎的数据目录（Windows 上是 WebView2 的用户数据目录：磁盘模式下的缓存和站点数据都在里面，
    /// 不想放系统盘就换到别的盘）。空 = 默认位置（[`crate::paths::cache_dir`]），怎么解析、用不了怎么办见
    /// [`crate::paths::engine_data_dir`]。只有 Windows 壳用它
    pub engine_data_dir: String,
    /// 每次下载前询问保存位置（false = 直接存默认目录）
    pub ask_download_path: bool,
    /// 默认下载目录（未开启询问时使用）
    pub download_dir: String,
    /// 浏览器标识预设（见 ua::Preset）：chrome / edge / firefox / system / custom
    pub ua_preset: String,
    /// 自定义标识的 Chrome 主版本号（ua_preset == "custom" 时生效；0 = 未填，按最新稳定版）
    pub ua_custom_major: u32,
    /// 启用广告过滤
    pub adblock_enabled: bool,
    /// 广告过滤的类型开关：哪些请求类型参与过滤、元素隐藏开不开（见 [`crate::adblock::FilterTypes`]）
    pub adblock_types: crate::adblock::FilterTypes,
    /// 广告过滤白名单：这些站点整个不过滤（域名，空格分隔；`*.` 开头含子域名）
    pub adblock_whitelist: String,
    /// 后台标签休眠的时长（分钟）：[`crate::tab_sleep::NEVER`]（0）= 永不休眠，其余是
    /// [`crate::tab_sleep::CHOICES`] 里的档位（5 分钟～24 小时）。默认 30 分钟。
    /// 旧版的 `tab_sleep_enabled=false` 读进来算「永不休眠」，存盘时两个键都写
    pub tab_sleep_minutes: i32,
    /// 广告过滤规则订阅地址（空格分隔）
    pub adblock_subscriptions: String,
    /// 显示横向收藏栏（隐藏不删数据）
    pub bookmark_bar_visible: bool,
    /// 内存缓存模式下也把 Cookie 加密保存到磁盘（重启后保持登录）
    pub persist_cookies: bool,
    /// localStorage 持久化开关（只作用于常规域名；白名单一律持久化、黑名单一律不落盘）
    pub persist_localstorage: bool,
    /// 记录浏览历史（地址与标题加密存 SQLite）
    pub history_enabled: bool,
    /// 历史抽屉的「合并相同网站」开关（按站点归组、子域名归主域）。
    /// 抽屉上的开关不在设置抽屉里、没有「保存」那一步：点了就记进设置文件，下次打开还是这样
    pub history_merge_sites: bool,
    /// 点击收藏/地址栏回车时在新标签页打开（保留当前页面）
    pub new_tab_links: bool,
    /// 使用系统 WebView 标识的兼容站点（空格/逗号分隔）
    pub ua_system_sites: String,
    /// 各抽屉宽度（每个抽屉独立，最小宽度在壳里限制）
    /// 收藏栏自动隐藏（悬停展开、离开收起）；关闭则常显并占据布局空间
    pub bookmark_bar_auto_hide: bool,
    /// 清理白名单（域名，空格分隔；*. 开头含子域名）
    pub clear_whitelist: String,
    /// 黑名单：其中域名永远不记录/保留历史
    pub blacklist: String,
    /// 是否保留黑名单域名的 Cookie（用户可选）
    pub blacklist_keep_cookies: bool,
    pub drawer_downloads_w: i32,
    pub drawer_bookmarks_w: i32,
    pub drawer_history_w: i32,
    pub drawer_settings_w: i32,
    pub drawer_stats_w: i32,
    pub drawer_scripts_w: i32,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            auto_switch_new_tab: true,
            search_engine: "bing".into(),
            homepage: crate::url::START_URL.into(),
            tab_min_width: 110,
            tab_max_width: 450,
            cache_backend: "memory".into(),
            cache_quota_mb: 1024,
            engine_data_dir: String::new(),
            ask_download_path: true,
            download_dir: crate::paths::downloads_dir().to_string_lossy().to_string(),
            ua_preset: "chrome".into(),
            ua_custom_major: 0,
            adblock_enabled: true,
            adblock_types: crate::adblock::FilterTypes::all(),
            adblock_whitelist: String::new(),
            tab_sleep_minutes: crate::tab_sleep::DEFAULT_MINUTES,
            adblock_subscriptions: crate::adblock::DEFAULT_SUBSCRIPTIONS.to_string(),
            bookmark_bar_visible: true,
            persist_cookies: true,
            persist_localstorage: true,
            history_enabled: true,
            history_merge_sites: false,
            new_tab_links: false,
            ua_system_sites: crate::ua::DEFAULT_SYSTEM_UA_SITES.to_string(),
            bookmark_bar_auto_hide: true,
            clear_whitelist: String::new(),
            blacklist: String::new(),
            blacklist_keep_cookies: false,
            drawer_downloads_w: 440,
            drawer_bookmarks_w: 440,
            drawer_history_w: 440,
            drawer_settings_w: 440,
            drawer_stats_w: 440,
            // 脚本抽屉带代码编辑区，默认宽一点
            drawer_scripts_w: 480,
        }
    }
}

impl Prefs {
    /// 历史黑名单的规则列表（`*.example.com` 含子域）。两个壳共用同一份解析
    pub fn blacklist_rules(&self) -> Vec<String> {
        crate::whitelist::parse(&self.blacklist)
    }

    /// 这个地址该不该记进历史：开关、内部页、黑名单三处规则都收在这里，
    /// macOS / Windows 的记录路径只调这一个判定，避免一端漏掉黑名单
    pub fn should_record_history(&self, url: &str) -> bool {
        self.history_enabled
            && !url.is_empty()
            && url != crate::url::START_URL
            && !url.starts_with("data:")
            && !url.starts_with("about:")
            && !crate::whitelist::url_allowed(url, &self.blacklist_rules())
    }

    fn path() -> std::path::PathBuf {
        crate::paths::config_dir().join("settings.ini")
    }

    pub fn load() -> Self {
        let mut p = Prefs::default();
        let Ok(raw) = std::fs::read_to_string(Prefs::path()) else { return p };
        // 新格式 LSET1: 加密体；无前缀 = 旧明文（兼容读取，读完转存加密）
        let (plain, legacy_plain) = match raw.strip_prefix("LSET1:") {
            Some(body) => (crate::crypto::decrypt_ini(body).unwrap_or_default(), false),
            None => (raw, true),
        };
        // 休眠时长：新键 tab_sleep_minutes 优先；只有旧键 tab_sleep_enabled 时按旧开关换算
        // （关掉 = 永不休眠，开着 = 默认时长）。两个键写在文件里哪一行先不管，读完再定
        let mut sleep_minutes: Option<i32> = None;
        let mut sleep_enabled: Option<bool> = None;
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
                            // 64 MB – 2 TB
                            if (64..=2097152).contains(&n) { p.cache_quota_mb = n; }
                        }
                    }
                    "engine_data_dir" => {
                        // 路径里可以带等号：上面按第一个等号切开，这里拿到的已经是完整的路径
                        p.engine_data_dir = v.trim().to_string();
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
                    "ua_preset" => {
                        // 认不出的预设名忽略，保持默认
                        let v = v.trim();
                        if crate::ua::is_preset_key(v) {
                            p.ua_preset = v.to_string();
                        }
                    }
                    "adblock_enabled" => {
                        p.adblock_enabled = v.trim() != "false"
                    }
                    "adblock_types" => {
                        p.adblock_types = crate::adblock::FilterTypes::from_list(v.trim())
                    }
                    "adblock_whitelist" => {
                        p.adblock_whitelist = v.trim().to_string()
                    }
                    "tab_sleep_enabled" => {
                        sleep_enabled = Some(v.trim() != "false")
                    }
                    "tab_sleep_minutes" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if crate::tab_sleep::is_choice(n) {
                                sleep_minutes = Some(n);
                            }
                        }
                    }
                    "adblock_subscriptions" => {
                        let s = v.trim();
                        if !s.is_empty() {
                            p.adblock_subscriptions = s.to_string();
                        }
                    }
                    "bookmark_bar_visible" => {
                        p.bookmark_bar_visible = v.trim() != "false"
                    }
                    "persist_localstorage" => {
                        p.persist_localstorage = v.trim() != "false"
                    }
                    "persist_cookies" => {
                        p.persist_cookies = v.trim() != "false"
                    }
                    "history_enabled" => {
                        p.history_enabled = v.trim() != "false"
                    }
                    "history_merge_sites" => {
                        p.history_merge_sites = v.trim() == "true"
                    }
                    "new_tab_links" => {
                        p.new_tab_links = v.trim() == "true"
                    }
                    "ua_system_sites" => {
                        p.ua_system_sites = v.trim().to_string()
                    }
                    "clear_whitelist" => {
                        p.clear_whitelist = v.trim().to_string()
                    }
                    "blacklist" => {
                        p.blacklist = v.trim().to_string()
                    }
                    "blacklist_keep_cookies" => {
                        p.blacklist_keep_cookies = v.trim() == "true"
                    }
                    "bookmark_bar_auto_hide" => {
                        p.bookmark_bar_auto_hide = v.trim() == "true"
                    }
                    "drawer_downloads_w" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if (280..=5000).contains(&n) { p.drawer_downloads_w = n; }
                        }
                    }
                    "drawer_bookmarks_w" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if (280..=5000).contains(&n) { p.drawer_bookmarks_w = n; }
                        }
                    }
                    "drawer_history_w" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if (280..=5000).contains(&n) { p.drawer_history_w = n; }
                        }
                    }
                    "drawer_settings_w" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if (280..=5000).contains(&n) { p.drawer_settings_w = n; }
                        }
                    }
                    "drawer_stats_w" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if (280..=5000).contains(&n) { p.drawer_stats_w = n; }
                        }
                    }
                    "drawer_scripts_w" => {
                        if let Ok(n) = v.trim().parse::<i32>() {
                            if (280..=5000).contains(&n) { p.drawer_scripts_w = n; }
                        }
                    }
                    "ua_custom_major" => {
                        if let Ok(n) = v.trim().parse::<u32>() {
                            // 版本号至少为 1；上限只防手滑多敲几位
                            if (1..=9999).contains(&n) {
                                p.ua_custom_major = n;
                            }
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
        p.tab_sleep_minutes = match (sleep_minutes, sleep_enabled) {
            (Some(minutes), _) => minutes,
            (None, Some(false)) => crate::tab_sleep::NEVER,
            (None, _) => crate::tab_sleep::DEFAULT_MINUTES,
        };
        // 旧明文文件含 homepage URL 明文，读完就换成加密的。要按读进来的值存：
        // 早先在读之前就存，写回盘的是默认值，用户自己的设置被盖掉
        if legacy_plain {
            p.save();
        }
        p
    }

    pub fn save(&self) {
        let plain = format!(
            "auto_switch_new_tab={}\nsearch_engine={}\nhomepage={}\ntab_min_width={}\ntab_max_width={}\ncache_backend={}\ncache_quota_mb={}\nask_download_path={}\ndownload_dir={}\nua_preset={}\nua_custom_major={}\nadblock_enabled={}\ntab_sleep_enabled={}\nadblock_subscriptions={}\nbookmark_bar_visible={}\npersist_cookies={}\npersist_localstorage={}\nhistory_enabled={}\nnew_tab_links={}\nua_system_sites={}\nclear_whitelist={}\nblacklist={}\nblacklist_keep_cookies={}\nbookmark_bar_auto_hide={}\ndrawer_downloads_w={}\ndrawer_bookmarks_w={}\ndrawer_history_w={}\ndrawer_settings_w={}\ndrawer_stats_w={}\ndrawer_scripts_w={}\nhistory_merge_sites={}\nengine_data_dir={}\ntab_sleep_minutes={}\nadblock_types={}\nadblock_whitelist={}\n",
            self.auto_switch_new_tab, self.search_engine, self.homepage,
            self.tab_min_width, self.tab_max_width, self.cache_backend, self.cache_quota_mb,
            self.ask_download_path, self.download_dir, self.ua_preset, self.ua_custom_major,
            self.adblock_enabled, self.tab_sleep_minutes > crate::tab_sleep::NEVER, self.adblock_subscriptions,
            self.bookmark_bar_visible, self.persist_cookies, self.persist_localstorage, self.history_enabled,
            self.new_tab_links, self.ua_system_sites, self.clear_whitelist, self.blacklist, self.blacklist_keep_cookies, self.bookmark_bar_auto_hide,
            self.drawer_downloads_w, self.drawer_bookmarks_w, self.drawer_history_w,
            self.drawer_settings_w, self.drawer_stats_w, self.drawer_scripts_w, self.history_merge_sites,
            self.engine_data_dir, self.tab_sleep_minutes, self.adblock_types.to_list(), self.adblock_whitelist
        );
        let enc = format!("LSET1:{}", crate::crypto::encrypt_ini(&plain));
        let _ = std::fs::write(Prefs::path(), enc);
    }

    /// 三档持久化策略，返回 (cookies, localStorage)：
    /// 黑名单域一律不落盘；白名单域一律持久化（不受开关与清理影响）；
    /// 其余常规域跟随两个开关。入参可以是 URL 或裸域名。
    pub fn persist_policy(&self, url_or_host: &str) -> (bool, bool) {
        let host = crate::whitelist::url_host(url_or_host);
        if host.is_empty() {
            return (false, false);
        }
        let bl = crate::whitelist::parse(&self.blacklist);
        if crate::whitelist::host_allowed(&host, &bl) {
            return (false, false);
        }
        let wl = crate::whitelist::parse(&self.clear_whitelist);
        if crate::whitelist::host_allowed(&host, &wl) {
            return (true, true);
        }
        (self.persist_cookies, self.persist_localstorage)
    }

    pub fn search_prefix(&self) -> &'static str {
        if self.search_engine == "baidu" {
            SEARCH_BAIDU
        } else {
            SEARCH_BING
        }
    }
}

/// 整个进程共用的一份设置：设置文件只有一个，内存里也只留这一份，所有窗口一起用。
/// 要是每个窗口各读一份，谁后保存谁就把别的窗口改过的项写回旧值——窗口 A 改了一项设置，
/// 早先打开、手里还是旧设置的窗口 B 一保存，A 的改动就没了。
///
/// 用法和 `RefCell<Prefs>` 一样（`borrow()` / `borrow_mut()`）。[`SharedPrefs::shared`] 第一次调用时读设置文件，
/// 之后拿到的都是同一份。两个壳的界面都在主线程上，所以它只按线程记一份
#[derive(Clone)]
pub struct SharedPrefs(Rc<RefCell<Prefs>>);

thread_local! {
    static SHARED: RefCell<Option<Rc<RefCell<Prefs>>>> = const { RefCell::new(None) };
}

impl SharedPrefs {
    /// 进程里共用的那一份；还没有就现在读设置文件
    pub fn shared() -> Self {
        SharedPrefs(SHARED.with(|slot| {
            slot.borrow_mut()
                .get_or_insert_with(|| Rc::new(RefCell::new(Prefs::load())))
                .clone()
        }))
    }

    pub fn borrow(&self) -> std::cell::Ref<'_, Prefs> {
        self.0.borrow()
    }

    pub fn borrow_mut(&self) -> std::cell::RefMut<'_, Prefs> {
        self.0.borrow_mut()
    }

    /// 自检用：忘掉共用的那一份（不写盘），下一次 [`Self::shared`] 重新读文件。
    /// 换了数据目录之后要先调它，不然拿到的还是原来那个目录的设置
    #[doc(hidden)]
    pub fn forget() {
        SHARED.with(|slot| *slot.borrow_mut() = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_roundtrip() {
        let _home = crate::paths::test_support::TempHome::new("prefs");
        let mut p = Prefs::default();
        p.homepage = "https://example.org/".into();
        p.cache_backend = "disk".into();
        p.bookmark_bar_visible = false;
        p.new_tab_links = true;
        p.ua_system_sites = "atcoder.jp example.com".into();
        p.bookmark_bar_auto_hide = false;
        p.drawer_downloads_w = 520;
        p.drawer_bookmarks_w = 360;
        p.drawer_history_w = 610;
        p.drawer_settings_w = 440;
        p.drawer_stats_w = 480;
        p.history_merge_sites = true;
        p.engine_data_dir = r"D:\X1Browser Data=1\页面".into();
        p.tab_sleep_minutes = 720;
        p.save();
        let q = Prefs::load();
        assert_eq!(q.homepage, "https://example.org/");
        assert_eq!(q.cache_backend, "disk");
        assert_eq!(q.engine_data_dir, r"D:\X1Browser Data=1\页面", "路径原样存取：空格、等号、中文都在");
        assert!(!q.bookmark_bar_visible);
        assert!(q.new_tab_links);
        assert_eq!(q.ua_system_sites, "atcoder.jp example.com");
        assert!(!q.bookmark_bar_auto_hide);
        assert_eq!(q.drawer_downloads_w, 520);
        assert_eq!(q.drawer_bookmarks_w, 360);
        assert_eq!(q.drawer_history_w, 610);
        assert_eq!(q.drawer_settings_w, 440);
        assert_eq!(q.drawer_stats_w, 480);
        assert!(q.history_merge_sites);
        assert_eq!(q.tab_sleep_minutes, 720);
    }

    /// 后台标签休眠时长：默认 30 分钟；旧版只有开关的 key 时按开关换算（关 = 永不休眠）；
    /// 新键在就按新键；认不出的值忽略
    #[test]
    fn tab_sleep_minutes_defaults_and_migrates_the_old_switch() {
        let _home = crate::paths::test_support::TempHome::new("prefs-tab-sleep");
        let path = crate::paths::config_dir().join("settings.ini");
        let write = |plain: &str| std::fs::write(&path, format!("LSET1:{}", crate::crypto::encrypt_ini(plain))).unwrap();
        assert_eq!(Prefs::load().tab_sleep_minutes, 30, "没有设置文件：默认 30 分钟");

        write("tab_sleep_enabled=false\n");
        assert_eq!(Prefs::load().tab_sleep_minutes, crate::tab_sleep::NEVER, "旧版关掉开关 = 永不休眠");
        write("tab_sleep_enabled=true\n");
        assert_eq!(Prefs::load().tab_sleep_minutes, 30, "旧版开着开关 = 默认 30 分钟");
        write("tab_sleep_enabled=false\ntab_sleep_minutes=15\n");
        assert_eq!(Prefs::load().tab_sleep_minutes, 15, "新键优先于旧键");
        write("tab_sleep_minutes=0\n");
        assert_eq!(Prefs::load().tab_sleep_minutes, crate::tab_sleep::NEVER);
        write("tab_sleep_minutes=7\n");
        assert_eq!(Prefs::load().tab_sleep_minutes, 30, "不是档位：保持默认");

        let mut p = Prefs::load();
        p.tab_sleep_minutes = crate::tab_sleep::NEVER;
        p.save();
        assert_eq!(Prefs::load().tab_sleep_minutes, crate::tab_sleep::NEVER, "永不休眠能存下来");
        p.tab_sleep_minutes = 1440;
        p.save();
        assert_eq!(Prefs::load().tab_sleep_minutes, 1440, "24 小时能存下来");
    }

    /// 广告过滤的类型开关和白名单：默认全开、白名单为空；关掉的类型和站点列表都能存下来
    #[test]
    fn adblock_types_and_whitelist_round_trip() {
        let _home = crate::paths::test_support::TempHome::new("prefs-adblock-controls");
        let p = Prefs::load();
        assert!(p.adblock_types.is_all(), "没有设置文件：所有类型都过滤");
        assert!(p.adblock_whitelist.is_empty());

        let mut p = Prefs::load();
        p.adblock_types = crate::adblock::FilterTypes::from_list("script,media,hide");
        p.adblock_whitelist = "bilibili.com *.example.org".into();
        p.save();
        let q = Prefs::load();
        assert_eq!(q.adblock_types.to_list(), "script,media,hide");
        assert_eq!(q.adblock_whitelist, "bilibili.com *.example.org");

        p.adblock_types = crate::adblock::FilterTypes::none();
        p.save();
        assert_eq!(Prefs::load().adblock_types, crate::adblock::FilterTypes::none(), "全关也能存回来");

        // 旧版设置文件没有这两个键：按默认（全开、无白名单）
        let plain = "adblock_enabled=true\n";
        let path = crate::paths::config_dir().join("settings.ini");
        std::fs::write(path, format!("LSET1:{}", crate::crypto::encrypt_ini(plain))).unwrap();
        let q = Prefs::load();
        assert!(q.adblock_types.is_all());
        assert!(q.adblock_whitelist.is_empty());
    }

    /// 「合并相同网站」：旧版 settings.ini 没有这一项 → 关；写了就以写着的为准
    #[test]
    fn history_merge_switch_is_off_unless_the_file_says_otherwise() {
        let _home = crate::paths::test_support::TempHome::new("prefs-history-merge");
        assert!(!Prefs::load().history_merge_sites, "还没有设置文件：关");

        let plain = "history_merge_sites=false\n";
        let path = crate::paths::config_dir().join("settings.ini");
        std::fs::write(path, format!("LSET1:{}", crate::crypto::encrypt_ini(plain))).unwrap();
        assert!(!Prefs::load().history_merge_sites);

        let mut p = Prefs::load();
        p.history_merge_sites = true;
        p.save();
        assert!(Prefs::load().history_merge_sites);
    }

    /// 设置是所有窗口共用的一份：一处改了、存了盘，别处拿到的也是新值；后保存的不会把先前的改动盖回去
    #[test]
    fn settings_are_shared_by_every_window_in_the_process() {
        let _home = crate::paths::test_support::TempHome::new("prefs-shared");
        SharedPrefs::forget();
        // 两个窗口各自「建壳」
        let (a, b) = (SharedPrefs::shared(), SharedPrefs::shared());
        a.borrow_mut().history_merge_sites = true;
        a.borrow().save();
        // B 手里没有一份旧设置：它存的盘带着 A 的改动
        assert!(b.borrow().history_merge_sites, "B 读到的已经是 A 改的值");
        b.borrow_mut().new_tab_links = true;
        b.borrow().save();
        let on_disk = Prefs::load();
        assert!(on_disk.history_merge_sites, "A 改的还在：没被 B 的保存盖回去");
        assert!(on_disk.new_tab_links);
        // 后建的窗口接着用进程里这一份；忘掉之后才重新读盘
        assert!(SharedPrefs::shared().borrow().new_tab_links);
        SharedPrefs::forget();
        assert!(SharedPrefs::shared().borrow().history_merge_sites, "重新读盘：A、B 存的都在");
    }

    #[test]
    fn history_recording_honours_the_switch_internal_pages_and_blacklist() {
        let mut p = Prefs::default();
        assert!(p.should_record_history("https://example.com/a"));
        assert!(!p.should_record_history(""));
        assert!(!p.should_record_history(crate::url::START_URL));
        assert!(!p.should_record_history("data:text/html,x"));
        assert!(!p.should_record_history("about:blank"));
        p.blacklist = "example.com *.test.org".into();
        assert!(!p.should_record_history("https://example.com/a"));
        assert!(!p.should_record_history("https://a.test.org/"));
        assert!(!p.should_record_history("https://test.org/"));
        assert!(p.should_record_history("https://other.example/"));
        assert_eq!(p.blacklist_rules(), vec!["example.com", "*.test.org"]);
        p.history_enabled = false;
        assert!(!p.should_record_history("https://other.example/"));
    }

    /// 旧版明文 settings.ini：读进来的是用户自己的值，转存加密后盘上也还是这些值
    #[test]
    fn legacy_plaintext_settings_are_reencrypted_with_their_own_values() {
        let _home = crate::paths::test_support::TempHome::new("prefs-legacy");
        let path = crate::paths::config_dir().join("settings.ini");
        std::fs::write(
            &path,
            "homepage=https://example.org/legacy\nsearch_engine=baidu\nbookmark_bar_visible=false\n",
        )
        .unwrap();

        let p = Prefs::load();
        assert_eq!(p.homepage, "https://example.org/legacy");
        assert_eq!(p.search_engine, "baidu");
        assert!(!p.bookmark_bar_visible);

        // 盘上已经是加密的，而且装的是刚读进来的值——不是默认值
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.starts_with("LSET1:"), "明文要立即转存加密");
        assert!(!raw.contains("example.org"));
        let q = Prefs::load();
        assert_eq!(q.homepage, "https://example.org/legacy");
        assert_eq!(q.search_engine, "baidu");
        assert!(!q.bookmark_bar_visible);
    }

    #[test]
    fn ua_fields_roundtrip_and_old_files_default_to_chrome() {
        let _home = crate::paths::test_support::TempHome::new("prefs-ua");
        // 旧版 settings.ini 没有这两项 → 默认 Chrome、未填自定义版本
        let mut p = Prefs::load();
        assert_eq!(p.ua_preset, "chrome");
        assert_eq!(p.ua_custom_major, 0);

        p.ua_preset = "custom".into();
        p.ua_custom_major = 120;
        p.save();
        let q = Prefs::load();
        assert_eq!(q.ua_preset, "custom");
        assert_eq!(q.ua_custom_major, 120);

        // 认不出的预设名、离谱的版本号：忽略，保持默认
        let plain = "ua_preset=netscape\nua_custom_major=99999\n";
        let path = crate::paths::config_dir().join("settings.ini");
        std::fs::write(path, format!("LSET1:{}", crate::crypto::encrypt_ini(plain))).unwrap();
        let r = Prefs::load();
        assert_eq!(r.ua_preset, "chrome");
        assert_eq!(r.ua_custom_major, 0);
    }
}