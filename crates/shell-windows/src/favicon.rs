//! 网站图标：标签页的图标 + 站点图标库（收藏夹 / 收藏栏 / 历史共用）。
//! 取图、缓存、落盘的规则和 macOS 版是同一份代码（`lite_core::icons`）；这里只有 Windows 自己才做得了的
//! 几件事（见 [`Native`]）：下载（后台线程）、图片解码与归一化（GDI+）、在页面里跑脚本读声明的图标地址、
//! 界面重画。下载只把字节送进跨线程队列，解码与界面更新都在主线程 poll 里完成。
//!
//! 页面的请求不借它的登录态（不带 Cookie），也不走广告过滤——取图标是壳自己的事

use crate::gfx::{self, Image};
use crate::shell::{self, with_shell};
use crate::window;
use lite_core::icons::{
    self, deliver, Events, IconCache, Platform, SiteState, TabEvent, TabRef, Ticket, ICON_SCRIPT, MAX_ICON_BYTES,
    MAX_PNG_BYTES, REQUEST_TIMEOUT,
};
use std::cell::RefCell;
use std::rc::Rc;

/// 取图标用的用户代理：像个浏览器就行，有的 CDN 拦不认识的客户端
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 X1Browser/0.1";

/// 界面用的图标：落盘用的 PNG（32×32）+ 它解码出来的图片
pub type Icon = icons::Icon<Image>;

/// Windows 上图标引擎要的几样东西
struct Native;

thread_local! {
    static CACHE: RefCell<IconCache<Native>> = RefCell::new(IconCache::new());
    /// 自检用：不联网，下载改由它应答
    static OFFLINE: RefCell<Option<Rc<dyn Fn(&str) -> Option<Vec<u8>>>>> = RefCell::new(None);
}

fn cache<R>(f: impl FnOnce(&mut IconCache<Native>) -> R) -> R {
    CACHE.with_borrow_mut(f)
}

impl Platform for Native {
    type Image = Image;

    /// 下载到的图片统一成 32×32 的 PNG（等比缩放、居中；多帧的取最合适的一帧）。
    /// 这样落盘的每条都很小，界面拿到的也都是 16 逻辑像素的图片
    fn normalize(bytes: &[u8]) -> Option<Vec<u8>> {
        if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
            return None;
        }
        let png = gfx::normalize_png(bytes, icons::CANVAS_PX)?;
        (png.len() <= MAX_PNG_BYTES).then_some(png)
    }

    fn image(png: &[u8]) -> Option<Image> {
        Image::from_png(png)
    }

    fn download(ticket: Ticket, url: String) {
        if let Some(handler) = OFFLINE.with_borrow(|slot| slot.as_ref().map(Rc::clone)) {
            let bytes = handler(&url);
            deliver(ticket, url, bytes);
            return;
        }
        std::thread::spawn(move || {
            let bytes = crate::http::get(&url, USER_AGENT, REQUEST_TIMEOUT, MAX_ICON_BYTES)
                .ok()
                .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_ICON_BYTES);
            deliver(ticket, url, bytes);
        });
    }

    fn history_enabled() -> bool {
        with_shell(|sh| sh.prefs.borrow().history_enabled).unwrap_or(true)
    }

    fn is_bookmarked(site: &str) -> bool {
        with_shell(|sh| sh.site_is_bookmarked(site)).unwrap_or(false)
    }
}

// ============ 标签页 ============

/// 导航提交：清掉上一页的图标。这个站点以前取到过图标的话先用着，
/// 页面加载完再按页面声明的更新
pub fn reset(tab: &Rc<shell::Tab>, page_url: &str) {
    tab.favicon_generation.set(tab.favicon_generation.get().wrapping_add(1));
    *tab.favicon.borrow_mut() = None;
    tab.favicon_url.borrow_mut().clear();
    tab.favicon_loading.set(false);
    let known = cache(|c| c.tab_reset(TabRef { id: tab.id, generation: tab.favicon_generation.get() }, page_url));
    if let Some(icon) = known {
        *tab.favicon.borrow_mut() = Some(icon);
    }
}

/// 页面的 DOM 刚就绪：页面已经声明了图标就现在取，不等整页加载完——图多、脚本重的站
/// （GitHub、YouTube 这类）load 事件来得晚，等它图标要晚好几秒。页面还没声明的这回不试根目录的
pub fn load_declared(tab: &Rc<shell::Tab>, wv: &crate::webview::WebView) {
    ask_page(IconCache::tab_dom_ready, tab, wv);
}

/// 页面加载完：这次导航还没取到图标的话再来一回——有的页面是脚本后面才把 <link rel=icon> 加上去的，
/// 有的站只有根目录的 /favicon.ico。取没取过由引擎记着，这里不用判断
pub fn load(tab: &Rc<shell::Tab>, wv: &crate::webview::WebView) {
    ask_page(IconCache::tab_loaded, tab, wv);
}

/// 请引擎安排一次取图；它说要，就去页面里读声明的图标地址交给它
fn ask_page(trigger: fn(&mut IconCache<Native>, TabRef, &str) -> bool, tab: &Rc<shell::Tab>, wv: &crate::webview::WebView) {
    let this = TabRef { id: tab.id, generation: tab.favicon_generation.get() };
    // 已经在取了、这次导航已经取过、不是网页：引擎没什么要做的
    if !cache(|c| trigger(c, this, &wv.source())) {
        return;
    }
    tab.favicon_loading.set(true);
    let started = wv.eval_script(ICON_SCRIPT, {
        let tab = tab.clone();
        move |json| {
            let declared = unquote(&json);
            // 引擎说这回不取了（只是 DOM 就绪那回、页面又还没声明）：把「正在取」去掉
            if !cache(|c| c.tab_declared(this, &declared)) {
                tab.favicon_loading.set(false);
            }
        }
    });
    // 页面引擎已经不可用：不留「正在取」的状态
    if !started {
        cache(|c| c.tab_cancel(this));
        tab.favicon_loading.set(false);
    }
}

// ============ 主线程轮询 ============

/// 主线程轮询：解码图片、更新标签与站点图标、给排队的站点发请求
pub fn poll() {
    apply(cache(IconCache::poll));
}

/// 引擎这一圈的结果落到界面上：哪些标签的图标有了、站点的图标变没变
fn apply(events: Events<Image>) {
    let Events { sites_changed, tabs } = events;
    let had_tabs = !tabs.is_empty();
    if had_tabs {
        with_shell(|sh| {
            for event in tabs {
                match event {
                    TabEvent::Icon { tab, icon, url } => {
                        let Some(target) = sh.tab_by_id(tab.id) else { continue };
                        // 标签已经换过页面：这张是给上一页取的
                        if target.favicon_generation.get() != tab.generation {
                            continue;
                        }
                        *target.favicon.borrow_mut() = Some(icon);
                        *target.favicon_url.borrow_mut() = url;
                        target.favicon_loading.set(false);
                    }
                    TabEvent::Finished { tab } => {
                        if let Some(target) = sh.tab_by_id(tab.id) {
                            if target.favicon_generation.get() == tab.generation {
                                target.favicon_loading.set(false);
                            }
                        }
                    }
                }
            }
        });
    }
    // 标签栏要重画；站点记录变没变（同一站点的另一个标签先取到了）不影响这一次
    if sites_changed || had_tabs {
        notify_sites_changed();
    }
}

// ============ 给界面用的接口 ============

/// 这条网址所在站点的图标。还没有就排队去取，本次返回 None（界面先画地球）
pub fn site_icon(page_url: &str) -> Option<Rc<Icon>> {
    cache(|c| c.site_icon(page_url))
}

/// 清空历史 / 关闭历史记录后调用：磁盘与内存里只留下 `keep` 认可的站点
pub fn retain_sites(keep: impl Fn(&str) -> bool) {
    cache(|c| c.retain_sites(keep));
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

// ============ 自检接口（examples 用）。正常运行的代码不碰这里 ============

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
            cache(|c| {
                c.debug_begin_tab_fetch(
                    TabRef { id: tab.id, generation: tab.favicon_generation.get() },
                    page_url,
                    icon_url,
                )
            })
        })
        .unwrap_or(false)
    }

    /// 删掉磁盘上的图标库并清空内存（每个场景从零开始）
    pub fn reset() -> Result<(), String> {
        cache(|c| c.reset_store())
    }

    /// 清掉内存里的站点与库句柄（磁盘不动），相当于重新启动后的第一次读取
    pub fn forget_memory() {
        cache(|c| c.forget_memory());
    }

    /// 离屏预览用：不建也不读真实的图标库（内存里有什么就用什么）
    pub fn no_disk() {
        cache(|c| c.no_disk());
    }

    /// 某条网址所在站点的状态（loading / failed / ready）；没听说过是 None。不会触发取图
    pub fn site_state(page_url: &str) -> Option<&'static str> {
        cache(|c| c.debug_site_state(page_url)).map(|state| match state {
            SiteState::Loading => "loading",
            SiteState::Failed => "failed",
            SiteState::Ready => "ready",
        })
    }

    /// 磁盘图标库里现有的站点，最近写入的在前
    pub fn stored_sites() -> Vec<String> {
        cache(|c| c.debug_stored_sites())
    }

    /// 图标库文件的位置（自检与排错用）；库打不开是 None
    pub fn store_path() -> Option<std::path::PathBuf> {
        cache(|c| c.debug_store_path())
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

    /// 纯色 16×16 RGBA PNG，当「网站图标」用（离屏预览里看得见；透明的测试图会让人误以为没画）
    pub fn solid_png(rgb: [u8; 3]) -> Vec<u8> {
        icons::solid_png(rgb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
