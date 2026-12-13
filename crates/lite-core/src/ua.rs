//! 浏览器标识（User-Agent）。
//!
//! 系统 WebView（WKWebView / WebKitGTK）默认报的是 Safari 形态的 UA，而不少站点
//! （bilibili、各类在线评测系统）只认 Chromium 系版本号，看到 Safari 就按"版本过低"
//! 处理甚至拒绝服务——所以壳默认把自己声明成 Chrome。
//!
//! 标识由用户在设置里选（[`Preset`]）。各选项的"最新稳定版"版本号不写死，从两个来源
//! 取较新者，随时间自动保持最新：
//!   1. 本机已安装的同款浏览器的真实版本（随其自动更新）；
//!   2. 按发布节奏（Chrome / Edge / Firefox 都是每 4 周一个主版本）从基准日推算。

use std::time::{SystemTime, UNIX_EPOCH};

/// 发布节奏基准：(已知稳定版主版本, 发布日距 1970-01-01 的天数)。
/// Chrome 130 稳定版发布于 2024-10-15；Firefox 131 发布于 2024-10-01。
/// Edge 与 Chrome 同版本号、同步发版，共用 Chrome 的基准。
const CHROMIUM: (u64, u64) = (130, 20011);
const FIREFOX: (u64, u64) = (131, 19997);
/// 每 28 天一个主版本
const DAYS_PER_MAJOR: u64 = 28;

/// Chrome / Edge 在 macOS 上的平台段（Apple Silicon 上 Chrome 也报 Intel）
pub const MAC_PLATFORM: &str = "Macintosh; Intel Mac OS X 10_15_7";

/// Chrome / Edge 在 Windows 上的平台段
pub const WINDOWS_PLATFORM: &str = "Windows NT 10.0; Win64; x64";

/// 本机平台的 Chrome / Edge 平台段
pub const PLATFORM: &str = if cfg!(target_os = "macos") { MAC_PLATFORM } else { WINDOWS_PLATFORM };

/// 默认使用系统 WebView 标识的站点（UA 伪装成 Chrome 会让 Cloudflare Turnstile 判失败）
pub const DEFAULT_SYSTEM_UA_SITES: &str = "atcoder.jp";

fn host_of(url: &str) -> Option<String> {
    let rest = url.trim().split("://").nth(1).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn normalize_site(site: &str) -> Option<String> {
    let rest = site.trim().split("://").nth(1).unwrap_or(site);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    let host = host.trim_start_matches("*.").trim_start_matches('.').trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// 当前 URL 是否命中「兼容站点」列表（每行/空格/逗号分隔；支持子域名）
pub fn url_needs_system_ua(url: &str, sites: &str) -> bool {
    let Some(host) = host_of(url) else { return false };
    sites
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter_map(normalize_site)
        .any(|site| host == site || host.ends_with(&format!(".{site}")))
}

/// 设置文件里各预设的名字，顺序即设置窗口下拉的顺序
const PRESET_KEYS: [&str; 5] = ["chrome", "edge", "firefox", "system", "custom"];

/// 浏览器标识预设
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    /// Chrome 稳定版（默认）
    Chrome,
    /// Edge 稳定版（与 Chrome 同版本号）
    Edge,
    /// Firefox 稳定版
    Firefox,
    /// 不伪装，用系统 WebView 自己的 UA
    System,
    /// 自定义 Chrome 主版本号（0 = 未填，按最新稳定版）
    Custom(u32),
}

impl Preset {
    /// 设置文件里的名字（自定义的版本号另存）
    pub fn key(&self) -> &'static str {
        match self {
            Preset::Chrome => "chrome",
            Preset::Edge => "edge",
            Preset::Firefox => "firefox",
            Preset::System => "system",
            Preset::Custom(_) => "custom",
        }
    }

    /// 从设置文件的名字还原；认不出的名字按默认（Chrome）处理
    pub fn from_key(key: &str, custom_major: u32) -> Preset {
        Self::from_index(index_of_key(key), custom_major)
    }

    /// 设置窗口下拉里的序号
    pub fn index(&self) -> usize {
        index_of_key(self.key())
    }

    pub fn from_index(index: usize, custom_major: u32) -> Preset {
        match PRESET_KEYS.get(index).copied().unwrap_or("chrome") {
            "edge" => Preset::Edge,
            "firefox" => Preset::Firefox,
            "system" => Preset::System,
            "custom" => Preset::Custom(custom_major),
            _ => Preset::Chrome,
        }
    }
}

fn index_of_key(key: &str) -> usize {
    PRESET_KEYS.iter().position(|k| *k == key).unwrap_or(0)
}

/// 是否是设置文件里合法的预设名
pub fn is_preset_key(key: &str) -> bool {
    PRESET_KEYS.contains(&key)
}

/// 本机已安装的各浏览器主版本（没装为 None），由壳读取后传入
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Installed {
    pub chrome: Option<u32>,
    pub edge: Option<u32>,
    pub firefox: Option<u32>,
}

/// 从版本号字符串取主版本（"158.0.8127.38" → 158）；不是以数字开头则 None
pub fn parse_major(version: &str) -> Option<u32> {
    version.trim().split('.').next()?.parse().ok()
}

/// 今天距 1970-01-01 的天数
fn today_epoch_day() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0)
}

/// 按发布节奏推算今天的主版本
fn by_schedule(base: (u64, u64), today: u64) -> u64 {
    base.0 + today.saturating_sub(base.1) / DAYS_PER_MAJOR
}

/// 推算值与已安装版本取较新者：本机的浏览器长期没更新不会被它拖旧；一个都没装就只看推算
fn newest(base: (u64, u64), today: u64, installed: [Option<u32>; 2]) -> u32 {
    let installed = installed.into_iter().flatten().map(u64::from).max().unwrap_or(0);
    by_schedule(base, today).max(installed) as u32
}

/// Chrome / Edge 当前稳定版主版本（两者同版本号，装了任一都算"已安装"）
pub fn latest_chromium_major(installed: &Installed, today: u64) -> u32 {
    newest(CHROMIUM, today, [installed.chrome, installed.edge])
}

/// Firefox 当前稳定版主版本
pub fn latest_firefox_major(installed: &Installed, today: u64) -> u32 {
    newest(FIREFOX, today, [installed.firefox, None])
}

/// Chrome 形态的 UA。`platform` 形如 [`MAC_PLATFORM`]
pub fn chrome_user_agent(platform: &str, major: u32) -> String {
    format!(
        "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) \
         Chrome/{major}.0.0.0 Safari/537.36"
    )
}

/// Edge 形态的 UA：Chrome 的 UA 之后多一段 Edg/版本
pub fn edge_user_agent(platform: &str, major: u32) -> String {
    format!("{chrome} Edg/{major}.0.0.0", chrome = chrome_user_agent(platform, major))
}

/// Firefox 形态的 UA
pub fn firefox_user_agent(major: u32) -> String {
    if cfg!(target_os = "macos") {
        format!(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:{major}.0) \
             Gecko/20100101 Firefox/{major}.0"
        )
    } else {
        format!(
            "Mozilla/5.0 ({WINDOWS_PLATFORM}; rv:{major}.0) \
             Gecko/20100101 Firefox/{major}.0"
        )
    }
}

/// 「不伪装」一项的标题：各平台的系统 WebView 不同（macOS 是 Safari/WebKit，Windows 是 Edge WebView2）
pub fn system_preset_title() -> &'static str {
    if cfg!(target_os = "windows") {
        "Edge WebView2（系统原生标识）"
    } else {
        "Safari（系统原生标识）"
    }
}

/// 某个预设对应的 UA；None = 不伪装（用系统 WebView 默认的 UA）
pub fn resolve(preset: Preset, installed: &Installed, today: u64) -> Option<String> {
    match preset {
        Preset::Chrome => {
            Some(chrome_user_agent(PLATFORM, latest_chromium_major(installed, today)))
        }
        Preset::Edge => Some(edge_user_agent(PLATFORM, latest_chromium_major(installed, today))),
        Preset::Firefox => Some(firefox_user_agent(latest_firefox_major(installed, today))),
        Preset::System => None,
        Preset::Custom(major) => {
            let major = if major == 0 { latest_chromium_major(installed, today) } else { major };
            Some(chrome_user_agent(PLATFORM, major))
        }
    }
}

/// 设置窗口下拉各项的标题，顺序同下拉。带上当前能声明的版本号，让用户看得见选的是哪一版
pub fn preset_titles(installed: &Installed, today: u64) -> Vec<String> {
    let chromium = latest_chromium_major(installed, today);
    vec![
        format!("Chrome 稳定版 {chromium}"),
        format!("Edge 稳定版 {chromium}"),
        format!("Firefox 稳定版 {}", latest_firefox_major(installed, today)),
        system_preset_title().to_string(),
        "自定义版本…".into(),
    ]
}

/// 当前时刻的 [`resolve`]（供壳调用）
pub fn resolve_now(preset: Preset, installed: &Installed) -> Option<String> {
    resolve(preset, installed, today_epoch_day())
}

/// 当前时刻的 [`preset_titles`]（供壳调用）
pub fn preset_titles_now(installed: &Installed) -> Vec<String> {
    preset_titles(installed, today_epoch_day())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 北京时间 2026-12-02 凌晨对应 UTC 2026-12-01，距 1970-01-01 第 20788 天
    const EPOCH_DAY_2026_12_02: u64 = 20788;

    #[test]
    fn major_from_version_string() {
        assert_eq!(parse_major("158.0.8127.38"), Some(158));
        assert_eq!(parse_major("130"), Some(130));
        assert_eq!(parse_major(" 158.0 "), Some(158));
        assert_eq!(parse_major(""), None);
        assert_eq!(parse_major("abc"), None);
        assert_eq!(parse_major("158a.1"), None);
    }

    #[test]
    fn schedule_follows_four_week_cadence() {
        // 基准日当天起 27 天内都还是 130，第 28 天进入 131
        assert_eq!(by_schedule(CHROMIUM, 20011), 130);
        assert_eq!(by_schedule(CHROMIUM, 20011 + 27), 130);
        assert_eq!(by_schedule(CHROMIUM, 20011 + 28), 131);
        assert_eq!(by_schedule(CHROMIUM, 20011 + 28 * 10), 140);
        // 时钟早于基准日也不会倒退
        assert_eq!(by_schedule(CHROMIUM, 0), 130);
    }

    #[test]
    fn newer_of_installed_and_schedule() {
        // 2026-12-02：按节奏 Chromium 是 157、Firefox 是 159
        assert_eq!(latest_chromium_major(&Installed::default(), EPOCH_DAY_2026_12_02), 157);
        assert_eq!(latest_firefox_major(&Installed::default(), EPOCH_DAY_2026_12_02), 159);
        // 本机浏览器更新（158）→ 用本机的；装的是 Edge 也算
        assert_eq!(newest(CHROMIUM, EPOCH_DAY_2026_12_02, [Some(158), None]), 158);
        assert_eq!(newest(CHROMIUM, EPOCH_DAY_2026_12_02, [None, Some(158)]), 158);
        // 本机浏览器很久没更新 → 不被它拖旧
        assert_eq!(newest(CHROMIUM, EPOCH_DAY_2026_12_02, [Some(120), None]), 157);
    }

    #[test]
    fn user_agent_shapes() {
        assert_eq!(
            chrome_user_agent(MAC_PLATFORM, 158),
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36"
        );
        assert!(edge_user_agent(MAC_PLATFORM, 158).ends_with("Safari/537.36 Edg/158.0.0.0"));
        // Firefox 的平台段跟着编译目标走
        let ff_platform = if cfg!(target_os = "macos") {
            "Macintosh; Intel Mac OS X 10.15"
        } else {
            WINDOWS_PLATFORM
        };
        assert_eq!(
            firefox_user_agent(159),
            format!("Mozilla/5.0 ({ff_platform}; rv:159.0) Gecko/20100101 Firefox/159.0")
        );
        // 本机平台的 Chrome 标识：Windows 上不能还报 Mac
        if cfg!(target_os = "windows") {
            assert!(chrome_user_agent(PLATFORM, 158).contains("(Windows NT 10.0; Win64; x64)"));
        }
    }

    #[test]
    fn resolve_each_preset() {
        let mut installed = Installed { chrome: Some(158), edge: None, firefox: None };
        let chrome = resolve(Preset::Chrome, &installed, EPOCH_DAY_2026_12_02).unwrap();
        assert!(chrome.contains("Chrome/158.0.0.0"));
        // Edge 与 Chrome 同版本号，UA 带 Edg 段
        let edge = resolve(Preset::Edge, &installed, EPOCH_DAY_2026_12_02).unwrap();
        assert!(edge.contains("Chrome/158.0.0.0") && edge.ends_with("Edg/158.0.0.0"));
        // Firefox 没装 → 按节奏
        let ff = resolve(Preset::Firefox, &installed, EPOCH_DAY_2026_12_02).unwrap();
        assert!(ff.ends_with("Firefox/159.0"));
        // 不伪装
        assert_eq!(resolve(Preset::System, &installed, EPOCH_DAY_2026_12_02), None);
        // 自定义：填了用填的；没填（0）按最新稳定版
        let custom = resolve(Preset::Custom(120), &installed, EPOCH_DAY_2026_12_02).unwrap();
        assert!(custom.contains("Chrome/120.0.0.0"));
        let blank = resolve(Preset::Custom(0), &installed, EPOCH_DAY_2026_12_02).unwrap();
        assert_eq!(blank, chrome);
        // 一个浏览器都没装也拿得到版本号
        installed.chrome = None;
        let any = resolve(Preset::Chrome, &installed, EPOCH_DAY_2026_12_02).unwrap();
        assert!(any.contains("Chrome/157.0.0.0"));
    }

    #[test]
    fn preset_titles_carry_versions() {
        let titles = preset_titles(&Installed::default(), EPOCH_DAY_2026_12_02);
        assert_eq!(
            titles,
            [
                "Chrome 稳定版 157",
                "Edge 稳定版 157",
                "Firefox 稳定版 159",
                system_preset_title(),
                "自定义版本…",
            ]
        );
    }

    #[test]
    fn preset_key_and_index_roundtrip() {
        for major in [0, 120] {
            for key in PRESET_KEYS {
                let p = Preset::from_key(key, major);
                assert_eq!(p.key(), key);
                assert_eq!(p.index(), index_of_key(key));
                assert_eq!(Preset::from_index(p.index(), major), p);
            }
        }
        assert_eq!(Preset::from_key("custom", 120), Preset::Custom(120));
        // 认不出的名字/越界序号 → 默认 Chrome
        assert_eq!(Preset::from_key("netscape", 120), Preset::Chrome);
        assert_eq!(Preset::from_index(99, 120), Preset::Chrome);
        assert_eq!(Preset::Chrome.index(), 0);
    }

    #[test]
    fn real_clock_matches_calendar() {
        // 用真实时钟核对"天数换算"没写错：写错的话这里会退回到 130 一带。
        // 版本号随时间单调不减，所以这个下界以后一直成立。
        assert!(latest_chromium_major(&Installed::default(), today_epoch_day()) >= 157);
    }
}

#[cfg(test)]
mod site_tests {
    use super::*;

    #[test]
    fn system_ua_sites_match_hosts() {
        let sites = "atcoder.jp, example.com;foo.test";
        assert!(url_needs_system_ua("https://atcoder.jp/login", sites));
        assert!(url_needs_system_ua("https://abc.atcoder.jp/x", sites));
        assert!(url_needs_system_ua("http://example.com:8080/a", sites));
        assert!(url_needs_system_ua("https://foo.test/", sites));
        assert!(!url_needs_system_ua("https://notatcoder.jp/", sites));
        assert!(!url_needs_system_ua("https://example.com.evil.test/", sites));
        assert!(!url_needs_system_ua("about:blank", sites));
        // 支持 *.example.org 写法
        assert!(url_needs_system_ua("https://a.example.org/", "*.example.org"));
    }
}
