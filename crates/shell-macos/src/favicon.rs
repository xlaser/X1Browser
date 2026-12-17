//! 网站图标：标签页的图标 + 站点图标库（收藏夹 / 收藏栏 / 历史共用）。
//! 取图、缓存、落盘的规则和 Windows 版是同一份代码（`lite_core::icons`）；这里只有 macOS 自己才做得了的
//! 几件事（见 [`Native`]）：下载（NSURLSession）、图片解码与归一化（NSImage）、在页面里跑脚本读声明的
//! 图标地址、界面重画。网络回调只把字节送进跨线程队列；解码与界面更新都在主线程 poll 里完成。
//! 标签页的每个请求带稳定标签 ID + 导航代次，旧导航、已关闭标签的晚到结果直接丢弃。
//!
//! 站点图标按站点（scheme://host[:port]）缓存：内存里一份，磁盘上 icons.db 一份（加密）。
//! 页面的请求不借它的登录态：下载用的是不写盘、不带 Cookie 的会话

use crate::shell::{with_shell, Tab};
use block2::RcBlock;
use lite_core::icons::{
    self, deliver, Events, IconCache, Platform, SiteState, TabEvent, TabRef, Ticket, CANVAS_PX, ICON_SCRIPT,
    MAX_ICON_BYTES, MAX_PNG_BYTES, REQUEST_TIMEOUT,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send, AnyThread};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSHTTPURLResponse, NSPoint, NSRect, NSSize, NSString, NSURL,
    NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
};
use objc2_web_kit::WKWebView;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// 缓存里的图片按这个点尺寸使用（标签栏、列表、收藏栏、菜单都是 16pt）
pub const ICON_PT: f64 = 16.0;

/// macOS 上图标引擎要的几样东西
struct Native;

thread_local! {
    /// ephemeral：缓存和 Cookie 都只留在本会话内存里，不写磁盘，也不借用其它应用的登录态。
    static SESSION: RefCell<Option<Retained<NSURLSession>>> = const { RefCell::new(None) };
    /// 自检用：不联网，下载改由它应答
    static OFFLINE: RefCell<Option<Rc<dyn Fn(&str) -> Option<Vec<u8>>>>> = RefCell::new(None);
    static CACHE: RefCell<IconCache<Native>> = RefCell::new(IconCache::new());
}

fn cache<R>(f: impl FnOnce(&mut IconCache<Native>) -> R) -> R {
    CACHE.with(|slot| f(&mut slot.borrow_mut()))
}

impl Platform for Native {
    type Image = Retained<NSImage>;

    /// 下载到的图片统一成 32×32 的 PNG（等比缩放、居中）。
    /// 这样落盘的每条都很小，界面拿到的也都是 16pt 的图片
    fn normalize(bytes: &[u8]) -> Option<Vec<u8>> {
        if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
            return None;
        }
        let canvas_px = CANVAS_PX as f64;
        let data = NSData::with_bytes(bytes);
        let source = NSImage::initWithData(NSImage::alloc(), &data)?;
        let size = source.size();
        // 超大尺寸的图不碰（解码会占很多内存）
        if !(size.width > 0.0 && size.height > 0.0 && size.width <= 4096.0 && size.height <= 4096.0) {
            return None;
        }
        // 等比缩放后正好填满画布的短边：小图也放大（16×16 的图标不放大只有 8pt），大图缩小
        let scale = canvas_px / size.width.max(size.height);
        let w = (size.width * scale).round().max(1.0);
        let h = (size.height * scale).round().max(1.0);
        let canvas = NSImage::imageWithSize_flipped_drawingHandler(
            NSSize::new(canvas_px, canvas_px),
            false,
            &RcBlock::new(move |_: NSRect| {
                source.drawInRect(NSRect::new(
                    NSPoint::new(((canvas_px - w) / 2.0).floor(), ((canvas_px - h) / 2.0).floor()),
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
        Some(png)
    }

    /// PNG 字节 → 16pt 的图片（位图是 32px，Retina 下清晰）
    fn image(png: &[u8]) -> Option<Retained<NSImage>> {
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png))?;
        image.setSize(NSSize::new(ICON_PT, ICON_PT));
        Some(image)
    }

    fn download(ticket: Ticket, url: String) {
        if let Some(handler) = OFFLINE.with(|slot| slot.borrow().as_ref().map(Rc::clone)) {
            let bytes = handler(&url);
            deliver(ticket, url, bytes);
            return;
        }
        let Some(nsurl) = http_url(&url) else {
            deliver(ticket, url, None);
            return;
        };
        let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
            &nsurl,
            NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
            REQUEST_TIMEOUT.as_secs_f64(),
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
                deliver(ticket.clone(), outcome_url.clone(), bytes);
            },
        );
        let task =
            unsafe { favicon_session().dataTaskWithRequest_completionHandler(&request, &block) };
        task.resume();
    }

    fn history_enabled() -> bool {
        with_shell(|sh| sh.prefs.borrow().history_enabled).unwrap_or(true)
    }

    fn is_bookmarked(site: &str) -> bool {
        with_shell(|sh| sh.site_is_bookmarked(site)).unwrap_or(false)
    }
}

// ============ 标签页 ============

/// 页面此刻的地址
fn page_address(web_view: &WKWebView) -> String {
    (unsafe { web_view.URL() })
        .and_then(|url| url.absoluteString())
        .map(|url| url.to_string())
        .unwrap_or_default()
}

/// 导航提交：清掉上一页的图标。这个站点以前取到过图标的话先用着，
/// 页面加载完再按页面声明的更新
pub fn reset(tab: &Rc<Tab>, web_view: &WKWebView) {
    tab.favicon_generation.set(tab.favicon_generation.get().wrapping_add(1));
    *tab.favicon.borrow_mut() = None;
    tab.favicon_url.borrow_mut().clear();
    tab.favicon_loading.set(false);
    // 首次导航提交也要能预填：这里同步完成一次读库，之后仍只使用内存缓存。
    let this = TabRef { id: tab.id, generation: tab.favicon_generation.get() };
    let known = cache(|c| c.tab_reset(this, &page_address(web_view)));
    if let Some(icon) = known {
        *tab.favicon.borrow_mut() = Some(icon.image().clone());
    }
}

/// 页面加载完：读页面声明的图标地址，取一张给这个标签。
/// 声明的取不到再试站点根目录的 /favicon.ico；都没有就保持没有图标
pub fn load(tab: &Rc<Tab>, web_view: &WKWebView) {
    let this = TabRef { id: tab.id, generation: tab.favicon_generation.get() };
    // 已经在取了、这次导航已经取过、不是网页：引擎没什么要做的
    if !cache(|c| c.tab_loaded(this, &page_address(web_view))) {
        return;
    }
    tab.favicon_loading.set(true);
    let block = RcBlock::new(move |value: *mut AnyObject, _error: *mut NSError| {
        let declared = if value.is_null() {
            String::new()
        } else {
            unsafe { &*(value as *const NSString) }.to_string()
        };
        cache(|c| c.tab_declared(this, &declared));
    });
    unsafe {
        web_view
            .evaluateJavaScript_completionHandler(&NSString::from_str(ICON_SCRIPT), Some(&block));
    }
}

// ============ 主线程轮询 ============

/// 主线程轮询：更新标签与站点图标、给排队的站点发请求
pub fn poll() {
    apply(cache(IconCache::poll));
}

/// 引擎这一圈的结果落到界面上：哪些标签的图标有了、站点的图标变没变
fn apply(events: Events<Retained<NSImage>>) {
    let Events { sites_changed, tabs } = events;
    let had_tabs = !tabs.is_empty();
    if had_tabs {
        with_shell(|sh| {
            for event in tabs {
                match event {
                    TabEvent::Icon { tab, icon, url } => {
                        let Some(target) = sh.tabs.borrow().iter().find(|t| t.id == tab.id).cloned() else {
                            continue;
                        };
                        // 标签已经换过页面：这张是给上一页取的
                        if target.favicon_generation.get() != tab.generation {
                            continue;
                        }
                        *target.favicon.borrow_mut() = Some(icon.image().clone());
                        *target.favicon_url.borrow_mut() = url;
                        target.favicon_loading.set(false);
                        sh.tabbar.setNeedsDisplay(true);
                    }
                    TabEvent::Finished { tab } => {
                        if let Some(target) = sh.tabs.borrow().iter().find(|t| t.id == tab.id).cloned() {
                            if target.favicon_generation.get() == tab.generation {
                                target.favicon_loading.set(false);
                            }
                        }
                    }
                }
            }
        });
    }
    if sites_changed {
        notify_sites_changed();
    }
}

// ============ 给界面用的接口 ============

/// 这条网址所在站点的图标。还没有就排队去取，本次返回 None（界面先画地球）
pub fn site_icon(page_url: &str) -> Option<Retained<NSImage>> {
    cache(|c| c.site_icon(page_url)).map(|icon| icon.image().clone())
}

/// 同 `site_icon`，但没有图标时给地球：收藏栏和菜单要靠它占住位置，
/// 图标到了以后宽度才不会变
pub fn site_icon_or_globe(page_url: &str) -> Retained<NSImage> {
    site_icon(page_url).unwrap_or_else(crate::tabbar::default_favicon)
}

/// 清空历史 / 关闭历史记录后调用：磁盘与内存里只留下 `keep` 认可的站点
pub fn retain_sites(keep: impl Fn(&str) -> bool) {
    cache(|c| c.retain_sites(keep));
    notify_sites_changed();
}

fn notify_sites_changed() {
    crate::history_panel::icons_changed();
    crate::bookmarks_panel::icons_changed();
    with_shell(|sh| sh.update_bookmark_bar_icons());
}

// ============ 下载与解码 ============

fn favicon_session() -> Retained<NSURLSession> {
    SESSION.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let config =
                objc2_foundation::NSURLSessionConfiguration::ephemeralSessionConfiguration();
            config.setTimeoutIntervalForRequest(REQUEST_TIMEOUT.as_secs_f64());
            config.setTimeoutIntervalForResource(REQUEST_TIMEOUT.as_secs_f64() + 5.0);
            *slot = Some(NSURLSession::sessionWithConfiguration(&config));
        }
        slot.as_ref().unwrap().clone()
    })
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

/// 自检用：让当前标签经正式下载通道取一张图标，不经过网络或 WebView 脚本
#[allow(dead_code)]
pub fn debug_begin_tab_fetch(page_url: &str, icon_url: &str) -> bool {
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

/// 自检用：删掉磁盘上的图标库并清空内存（每个场景从零开始）
#[allow(dead_code)]
pub fn debug_reset() -> Result<(), String> {
    cache(|c| c.reset_store())
}

/// 自检用：清掉内存里的站点与库句柄（磁盘不动），相当于重新启动后的第一次读取
#[allow(dead_code)]
pub fn debug_forget_memory() {
    cache(|c| c.forget_memory());
}

/// 自检用：某条网址所在站点的状态（loading / failed / ready）；没听说过是 None。不会触发取图
#[allow(dead_code)]
pub fn debug_site_state(page_url: &str) -> Option<&'static str> {
    cache(|c| c.debug_site_state(page_url)).map(|state| match state {
        SiteState::Loading => "loading",
        SiteState::Failed => "failed",
        SiteState::Ready => "ready",
    })
}

/// 自检用：磁盘图标库里现有的站点，最近写入的在前
#[allow(dead_code)]
pub fn debug_stored_sites() -> Vec<String> {
    cache(|c| c.debug_stored_sites())
}

/// 图标库文件的位置（自检与排错用）
#[allow(dead_code)]
pub fn debug_store_path() -> Option<PathBuf> {
    cache(|c| c.debug_store_path())
}

/// 自检用：纯色 16×16 RGBA PNG，当「网站图标」用（离屏预览里看得见；透明的测试图会让人误以为没画）
#[allow(dead_code)]
pub fn debug_solid_png(rgb: [u8; 3]) -> Vec<u8> {
    icons::solid_png(rgb)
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
    fn solid_png_has_the_png_signature_and_size() {
        let png = debug_solid_png([0x1A, 0x73, 0xE8]);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&png[16..24], &[0, 0, 0, 16, 0, 0, 0, 16]);
        assert!(png.len() < MAX_PNG_BYTES);
    }
}
