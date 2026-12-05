//! 标签 favicon：页面声明优先，/favicon.ico 兜底。
//! 网络回调只把字节送进跨线程队列；NSImage 解码与标签更新都在主线程 poll 里完成。
//! 每个请求带稳定标签 ID + 导航代次，旧导航、已关闭标签的晚到结果直接丢弃。

use crate::shell::{with_shell, Tab};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send, AnyThread};
use objc2_app_kit::NSImage;
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSString, NSURLRequest, NSURLRequestCachePolicy,
    NSURLResponse, NSURLSession, NSURL,
};
use objc2_web_kit::WKWebView;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;
const REQUEST_TIMEOUT_SECS: f64 = 10.0;

/// 只返回 URL 字符串，不把图片二进制拖进 WebKit 的 JavaScript 桥。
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

struct Outcome {
    tab_id: u64,
    generation: u64,
    url: String,
    fallback: Option<String>,
    bytes: Option<Vec<u8>>,
}

fn outcomes() -> &'static Mutex<Vec<Outcome>> {
    static OUTCOMES: OnceLock<Mutex<Vec<Outcome>>> = OnceLock::new();
    OUTCOMES.get_or_init(|| Mutex::new(Vec::new()))
}

thread_local! {
    /// ephemeral：缓存和 Cookie 都只留在本会话内存里，不写磁盘，也不借用其它应用的登录态。
    static SESSION: RefCell<Option<Retained<NSURLSession>>> = const { RefCell::new(None) };
}

pub fn reset(tab: &Rc<Tab>) {
    tab.favicon_generation
        .set(tab.favicon_generation.get().wrapping_add(1));
    *tab.favicon.borrow_mut() = None;
    tab.favicon_url.borrow_mut().clear();
    tab.favicon_loading.set(false);
}

pub fn load(tab: &Rc<Tab>, webview: &WKWebView) {
    if tab.favicon_loading.get() {
        return;
    }
    tab.favicon_loading.set(true);
    let generation = tab.favicon_generation.get();
    let tab_id = tab.id;
    let Some(page_url) = (unsafe { webview.URL() }) else {
        finish(tab_id, generation);
        return;
    };
    let fallback = fallback_url(&page_url);
    let block = RcBlock::new(move |value: *mut AnyObject, _error: *mut NSError| {
        if !is_current(tab_id, generation) {
            return;
        }
        let declared = if value.is_null() {
            String::new()
        } else {
            unsafe { &*(value as *const NSString) }.to_string()
        };
        let declared = declared.trim();
        let declared = if http_url(declared).is_some() {
            Some(declared.to_string())
        } else {
            None
        };
        let (url, fallback) = match declared {
            Some(url) => {
                let next_fallback = fallback
                    .as_ref()
                    .filter(|fallback| *fallback != &url)
                    .cloned();
                (url, next_fallback)
            }
            None => match fallback.clone() {
                Some(url) => (url, None),
                None => {
                    finish(tab_id, generation);
                    return;
                }
            },
        };
        download(tab_id, generation, url, fallback);
    });
    unsafe {
        webview
            .evaluateJavaScript_completionHandler(&NSString::from_str(ICON_SCRIPT), Some(&block));
    }
}

/// 主线程轮询：解码图片、按 ID 找标签，必要时发起唯一一次默认图标回退。
pub fn poll() {
    let pending = {
        let Ok(mut outcomes) = outcomes().lock() else {
            return;
        };
        std::mem::take(&mut *outcomes)
    };
    for outcome in pending {
        let mut retry = None;
        with_shell(|sh| {
            let Some(tab) = sh
                .tabs
                .borrow()
                .iter()
                .find(|tab| tab.id == outcome.tab_id)
                .cloned()
            else {
                return;
            };
            if tab.favicon_generation.get() != outcome.generation {
                return;
            }
            let image = outcome.bytes.as_deref().and_then(decode_image);
            if let Some(image) = image {
                *tab.favicon.borrow_mut() = Some(image);
                *tab.favicon_url.borrow_mut() = outcome.url;
                tab.favicon_loading.set(false);
                sh.tabbar.setNeedsDisplay(true);
            } else if let Some(fallback) = outcome.fallback {
                retry = Some(fallback);
            } else {
                tab.favicon_loading.set(false);
            }
        });
        if let Some(fallback) = retry {
            download(outcome.tab_id, outcome.generation, fallback, None);
        }
    }
}

fn download(tab_id: u64, generation: u64, url: String, fallback: Option<String>) {
    let Some(nsurl) = http_url(&url) else {
        finish(tab_id, generation);
        return;
    };
    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &nsurl,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        REQUEST_TIMEOUT_SECS,
    );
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
            let outcome = Outcome {
                tab_id,
                generation,
                url: url.clone(),
                fallback: fallback.clone(),
                bytes,
            };
            if let Ok(mut outcomes) = outcomes().lock() {
                outcomes.push(outcome);
            }
        },
    );
    let task = unsafe { favicon_session().dataTaskWithRequest_completionHandler(&request, &block) };
    task.resume();
}

fn favicon_session() -> Retained<NSURLSession> {
    SESSION.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let config =
                objc2_foundation::NSURLSessionConfiguration::ephemeralSessionConfiguration();
            config.setTimeoutIntervalForRequest(REQUEST_TIMEOUT_SECS);
            config.setTimeoutIntervalForResource(REQUEST_TIMEOUT_SECS + 5.0);
            *slot = Some(NSURLSession::sessionWithConfiguration(&config));
        }
        slot.as_ref().unwrap().clone()
    })
}

fn decode_image(bytes: &[u8]) -> Option<Retained<NSImage>> {
    let data = NSData::with_bytes(bytes);
    NSImage::initWithData(NSImage::alloc(), &data)
}

fn is_current(tab_id: u64, generation: u64) -> bool {
    with_shell(|sh| {
        sh.tabs
            .borrow()
            .iter()
            .any(|tab| tab.id == tab_id && tab.favicon_generation.get() == generation)
    })
    .unwrap_or(false)
}

fn finish(tab_id: u64, generation: u64) {
    with_shell(|sh| {
        if let Some(tab) = sh.tabs.borrow().iter().find(|tab| tab.id == tab_id) {
            if tab.favicon_generation.get() == generation {
                tab.favicon_loading.set(false);
            }
        }
    });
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

fn fallback_url(page_url: &NSURL) -> Option<String> {
    let scheme = page_url.scheme()?.to_string().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let url =
        NSURL::URLWithString_relativeToURL(&NSString::from_str("/favicon.ico"), Some(page_url))?;
    let url = url.absoluteString()?.to_string();
    http_url(&url)?;
    Some(url)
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
