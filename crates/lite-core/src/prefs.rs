//! 用户设置（settings.ini，内容整体加密存储——homepage 也是网址，
//! 不落明文；加密为 XOR+base64 防扫描，非密码学强度）。
//! 迁自原 shell.rs 的 Prefs；之后新增的字段只追加键，旧版本读到会忽略。

pub const SEARCH_BING: &str = "https://cn.bing.com/search?q=";
pub const SEARCH_BAIDU: &str = "https://www.baidu.com/s?wd=";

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
    /// 缓存后端：memory（隐私模式，重启清空） / disk（保留登录态）
    pub cache_backend: String,
    /// 内存缓存配额（MB），超限触发按站点 LRU 驱逐
    pub cache_quota_mb: u32,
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
    /// 后台标签休眠（30 分钟没看的标签释放页面进程）
    pub tab_sleep_enabled: bool,
    /// 广告过滤规则订阅地址（空格分隔）
    pub adblock_subscriptions: String,
    /// 显示横向收藏栏（隐藏不删数据）
    pub bookmark_bar_visible: bool,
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
            ask_download_path: true,
            download_dir: crate::paths::downloads_dir().to_string_lossy().to_string(),
            ua_preset: "chrome".into(),
            ua_custom_major: 0,
            adblock_enabled: true,
            tab_sleep_enabled: true,
            adblock_subscriptions: crate::adblock::DEFAULT_SUBSCRIPTIONS.to_string(),
            bookmark_bar_visible: true,
        }
    }
}

impl Prefs {
    fn path() -> std::path::PathBuf {
        crate::paths::config_dir().join("settings.ini")
    }

    pub fn load() -> Self {
        let mut p = Prefs::default();
        let Ok(raw) = std::fs::read_to_string(Prefs::path()) else { return p };
        // 新格式 LSET1: 加密体；无前缀 = 旧明文（兼容读取，立即转存加密）
        let plain = if let Some(body) = raw.strip_prefix("LSET1:") {
            crate::crypto::decrypt_ini(body).unwrap_or_default()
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
                            // 64MB–2TB：支持大内存机器按物理内存百分比分配（最高 80%）
                            if (64..=2097152).contains(&n) { p.cache_quota_mb = n; }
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
                    "tab_sleep_enabled" => {
                        p.tab_sleep_enabled = v.trim() != "false"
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
        p
    }

    pub fn save(&self) {
        let plain = format!(
            "auto_switch_new_tab={}\nsearch_engine={}\nhomepage={}\ntab_min_width={}\ntab_max_width={}\ncache_backend={}\ncache_quota_mb={}\nask_download_path={}\ndownload_dir={}\nua_preset={}\nua_custom_major={}\nadblock_enabled={}\ntab_sleep_enabled={}\nadblock_subscriptions={}\nbookmark_bar_visible={}\n",
            self.auto_switch_new_tab, self.search_engine, self.homepage,
            self.tab_min_width, self.tab_max_width, self.cache_backend, self.cache_quota_mb,
            self.ask_download_path, self.download_dir, self.ua_preset, self.ua_custom_major,
            self.adblock_enabled, self.tab_sleep_enabled, self.adblock_subscriptions,
            self.bookmark_bar_visible
        );
        let enc = format!("LSET1:{}", crate::crypto::encrypt_ini(&plain));
        let _ = std::fs::write(Prefs::path(), enc);
    }

    pub fn search_prefix(&self) -> &'static str {
        if self.search_engine == "baidu" {
            SEARCH_BAIDU
        } else {
            SEARCH_BING
        }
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
        p.save();
        let q = Prefs::load();
        assert_eq!(q.homepage, "https://example.org/");
        assert_eq!(q.cache_backend, "disk");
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