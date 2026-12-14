//! 内存缓存模式下的 Cookie 持久化：把 WKHTTPCookieStore 里的 Cookie 导出成
//! 用 AES-256-CBC+HMAC 加密的 `cookies.enc`（0600），下次启动时再灌回去。
//!
//! 只持久化 Cookie（登录态），页面缓存仍然只在内存里。开关见设置里的
//! 「内存模式也保存 Cookie」。Cookie 里可能有会话令牌，所以整份文件加密。

use lite_core::secure;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{
    NSData, NSDictionary, NSHTTPCookie, NSHTTPCookiePropertyKey, NSMutableArray, NSSet,
    NSPropertyListFormat, NSPropertyListMutabilityOptions, NSPropertyListSerialization, NSString,
};
use objc2_web_kit::{
    WKHTTPCookieStore, WKHTTPCookieStoreObserver, WKWebsiteDataRecord, WKWebsiteDataStore,
    WKWebsiteDataTypeCookies, WKWebsiteDataTypeLocalStorage,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn retain_store(store: &WKWebsiteDataStore) -> Retained<WKWebsiteDataStore> {
    unsafe { Retained::retain(store as *const _ as *mut _) }.expect("retain store")
}

fn path() -> PathBuf {
    lite_core::paths::config_dir().join("cookies.enc")
}

fn enabled() -> bool {
    // 只对内存缓存模式有意义：磁盘模式下 WebKit 自己会把 Cookie 持久化，
    // 再导入导出反而可能用旧文件覆盖新登录态（磁盘模式的清除走 enforce_disk_policy）。
    // 开关关掉但白名单非空时仍要工作：白名单域一律持久化，不受开关影响。
    crate::shell::with_shell(|sh| {
        let p = sh.prefs.borrow();
        p.cache_backend != "disk" && (p.persist_cookies || !p.clear_whitelist.trim().is_empty())
    })
    .unwrap_or(false)
}

/// 当前 prefs 快照（导出/导入按三档策略过滤用）
fn prefs_snapshot() -> lite_core::prefs::Prefs {
    crate::shell::with_shell(|sh| sh.prefs.borrow().clone()).unwrap_or_default()
}

thread_local! {
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static LAST_WRITE: Cell<Option<Instant>> = const { Cell::new(None) };
    static OBSERVER: RefCell<Option<Retained<CookieObserver>>> = const { RefCell::new(None) };
}

// ============ Cookie 观察者 ============

pub struct ObserverIvars;

define_class! {
    #[unsafe(super(objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ObserverIvars]
    struct CookieObserver;

    impl CookieObserver {
        #[unsafe(method(cookiesDidChangeInCookieStore:))]
        unsafe fn cookies_changed(&self, _store: &WKHTTPCookieStore) {
            DIRTY.with(|d| d.set(true));
        }
    }

    unsafe impl NSObjectProtocol for CookieObserver {}
    unsafe impl WKHTTPCookieStoreObserver for CookieObserver {}
}

impl CookieObserver {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = CookieObserver::alloc(mtm).set_ivars(ObserverIvars);
        unsafe { msg_send![super(this), init] }
    }
}

/// 开始监听 Cookie 变化（重复调用无副作用）
pub fn start(store: &WKWebsiteDataStore) {
    if !enabled() {
        return;
    }
    OBSERVER.with(|o| {
        if o.borrow().is_some() {
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        let observer = CookieObserver::new(mtm);
        let proto = ProtocolObject::from_ref(&*observer);
        unsafe { store.httpCookieStore().addObserver(proto) };
        *o.borrow_mut() = Some(observer);
    });
}

// ============ 导入 / 导出 ============

fn data_to_vec(data: &NSData) -> Vec<u8> {
    let len = data.length();
    let mut out = vec![0u8; len];
    if len > 0 {
        if let Some(ptr) = std::ptr::NonNull::new(out.as_mut_ptr() as *mut c_void) {
            unsafe { data.getBytes_length(ptr, len) };
        }
    }
    out
}

fn write_file(bytes: &[u8]) {
    let _ = std::fs::write(path(), bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path(), std::fs::Permissions::from_mode(0o600));
    }
}

/// 把当前 Cookie 加密写盘（在 getAllCookies 回调里调用）
fn save_cookies(cookies: &objc2_foundation::NSArray<NSHTTPCookie>) {
    if !enabled() {
        return;
    }
    let arr = NSMutableArray::<NSDictionary<NSHTTPCookiePropertyKey, AnyObject>>::array();
    let prefs = prefs_snapshot();
    for cookie in cookies.iter() {
        // 三档策略：黑名单不落盘、白名单一律存、常规域跟开关
        if !prefs.persist_policy(&cookie.domain().to_string()).0 {
            continue;
        }
        if let Some(props) = cookie.properties() {
            arr.addObject(&props);
        }
    }
    let root: &AnyObject = unsafe { &*(Retained::as_ptr(&arr) as *const AnyObject) };
    let data = unsafe {
        NSPropertyListSerialization::dataWithPropertyList_format_options_error(
            root,
            NSPropertyListFormat::BinaryFormat_v1_0,
            0,
        )
    };
    let Ok(data) = data else { return };
    let plain = data_to_vec(&data);
    if plain.len() > 2 * 1024 * 1024 {
        return; // Cookie 数量异常时不写盘
    }
    let Ok(key) = secure::load_or_create_key() else { return };
    write_file(&key.encrypt(&plain));
}

fn pump(seconds: f64) {
    unsafe {
        let run_loop: Retained<AnyObject> = msg_send![objc2::class!(NSRunLoop), currentRunLoop];
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: Retained<AnyObject> =
            msg_send![objc2::class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

/// 启动时把磁盘上的 Cookie 灌回内存数据存储。最多等 2 秒，失败不影响启动。
pub fn import_blocking(store: &WKWebsiteDataStore) {
    if !enabled() {
        return;
    }
    let Ok(bytes) = std::fs::read(path()) else { return };
    if bytes.len() > 4 * 1024 * 1024 {
        return; // 异常大的文件不处理，避免启动卡住
    }
    let Ok(key) = secure::load_or_create_key() else { return };
    let Some(plain) = key.decrypt(&bytes) else { return };
    let data = unsafe {
        NSData::dataWithBytes_length(plain.as_ptr() as *const c_void, plain.len())
    };
    let plist = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListMutabilityOptions(0),
            std::ptr::null_mut(),
        )
    };
    let Ok(obj) = plist else { return };
    // 文件由本应用加密写入并校验过 HMAC，根节点是「Cookie 属性字典」数组
    let dicts = unsafe {
        &*(Retained::as_ptr(&obj)
            as *const objc2_foundation::NSArray<
                objc2_foundation::NSDictionary<NSHTTPCookiePropertyKey, AnyObject>,
            >)
    };
    let mut cookies = Vec::new();
    let prefs = prefs_snapshot();
    for props in dicts.iter() {
        if let Some(cookie) = unsafe { NSHTTPCookie::cookieWithProperties(&props) } {
            // 旧文件里可能还有如今已关开关/已进黑名单的域：导入时按当前策略再滤一遍
            if !prefs.persist_policy(&cookie.domain().to_string()).0 {
                continue;
            }
            cookies.push(cookie);
        }
    }
    if cookies.is_empty() {
        return;
    }
    let pending = Rc::new(Cell::new(cookies.len()));
    for cookie in cookies.iter() {
        let p = pending.clone();
        let block = block2::RcBlock::new(move || {
            p.set(p.get().saturating_sub(1));
        });
        unsafe {
            store
                .httpCookieStore()
                .setCookie_completionHandler(&cookie, Some(&block));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while pending.get() > 0 && Instant::now() < deadline {
        pump(0.02);
    }
}

/// 主线程轮询：Cookie 变化后延迟 1 秒合并写盘
pub fn poll(store: &WKWebsiteDataStore) {
    if !enabled() {
        DIRTY.with(|d| d.set(false));
        return;
    }
    if !DIRTY.with(|d| d.get()) {
        return;
    }
    if let Some(last) = LAST_WRITE.with(|l| l.get()) {
        if last.elapsed() < Duration::from_secs(1) {
            return;
        }
    }
    DIRTY.with(|d| d.set(false));
    LAST_WRITE.with(|l| l.set(Some(Instant::now())));
    let store = retain_store(store);
    let block = block2::RcBlock::new(
        move |cookies: std::ptr::NonNull<objc2_foundation::NSArray<NSHTTPCookie>>| {
            let cookies = unsafe { cookies.as_ref() };
            save_cookies(cookies);
        },
    );
    unsafe { store.httpCookieStore().getAllCookies(&block) };
}

/// 退出前同步写一次（最多等 1 秒）
pub fn flush_blocking(store: &WKWebsiteDataStore) {
    if !enabled() {
        return;
    }
    let done = Rc::new(Cell::new(false));
    let d = done.clone();
    let block = block2::RcBlock::new(
        move |cookies: std::ptr::NonNull<objc2_foundation::NSArray<NSHTTPCookie>>| {
            let cookies = unsafe { cookies.as_ref() };
            save_cookies(cookies);
            d.set(true);
        },
    );
    unsafe { store.httpCookieStore().getAllCookies(&block) };
    let deadline = Instant::now() + Duration::from_secs(1);
    while !done.get() && Instant::now() < deadline {
        pump(0.02);
    }
}

/// 删除磁盘上的 Cookie 文件（设置里关掉持久化时调用）
pub fn clear_persisted() {
    let _ = std::fs::remove_file(path());
    DIRTY.with(|d| d.set(false));
}

/// 清空 Cookie 和磁盘文件（“清除 Cookie”按钮）。
/// 清理白名单内的域名保留（含 `*.example.com` 子域名），避免被强制登出常用站点。
/// 删除匹配规则（黑名单域名）的 Cookie；用于「不保留黑名单 Cookie」
pub fn purge_matching(store: &WKWebsiteDataStore, rules: &[String]) {
    if rules.is_empty() {
        return;
    }
    let rules = rules.to_vec();
    let s2 = retain_store(store);
    let pending = Rc::new(Cell::new(0usize));
    let listed = Rc::new(Cell::new(false));
    let block = {
        let pending = pending.clone();
        let listed = listed.clone();
        block2::RcBlock::new(
            move |cookies: std::ptr::NonNull<objc2_foundation::NSArray<NSHTTPCookie>>| {
                let cookies = unsafe { cookies.as_ref() };
                let mut n = 0usize;
                for cookie in cookies.iter() {
                    if !lite_core::whitelist::host_allowed(&cookie.domain().to_string(), &rules) {
                        continue;
                    }
                    n += 1;
                    let pd = pending.clone();
                    let done = block2::RcBlock::new(move || {
                        pd.set(pd.get().saturating_sub(1));
                    });
                    unsafe {
                        s2.httpCookieStore()
                            .deleteCookie_completionHandler(&cookie, Some(&done));
                    }
                }
                pending.set(n);
                listed.set(true);
            },
        )
    };
    unsafe { store.httpCookieStore().getAllCookies(&block) };
    let deadline = Instant::now() + Duration::from_secs(1);
    while !listed.get() && Instant::now() < deadline {
        pump(0.02);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while pending.get() > 0 && Instant::now() < deadline {
        pump(0.02);
    }
    flush_blocking(store);
}

pub fn clear_all(store: &WKWebsiteDataStore) {
    clear_persisted();
    let rules = crate::shell::with_shell(|sh| {
        lite_core::whitelist::parse(&sh.prefs.borrow().clear_whitelist)
    })
    .unwrap_or_default();
    let s2 = retain_store(store);
    let pending = Rc::new(Cell::new(0usize));
    let listed = Rc::new(Cell::new(false));
    let block = {
        let pending = pending.clone();
        let listed = listed.clone();
        block2::RcBlock::new(
            move |cookies: std::ptr::NonNull<objc2_foundation::NSArray<NSHTTPCookie>>| {
                let cookies = unsafe { cookies.as_ref() };
                let mut n = 0usize;
                for cookie in cookies.iter() {
                    if lite_core::whitelist::host_allowed(&cookie.domain().to_string(), &rules) {
                        continue;
                    }
                    n += 1;
                    let pd = pending.clone();
                    let done = block2::RcBlock::new(move || {
                        pd.set(pd.get().saturating_sub(1));
                    });
                    unsafe {
                        s2.httpCookieStore()
                            .deleteCookie_completionHandler(&cookie, Some(&done));
                    }
                }
                pending.set(n);
                listed.set(true);
            },
        )
    };
    unsafe { store.httpCookieStore().getAllCookies(&block) };
    // 删除是异步的：等它们完成（各最多 1 秒），再把白名单剩余的 Cookie 写回磁盘
    let deadline = Instant::now() + Duration::from_secs(1);
    while !listed.get() && Instant::now() < deadline {
        pump(0.02);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while pending.get() > 0 && Instant::now() < deadline {
        pump(0.02);
    }
    flush_blocking(store);
}

/// 磁盘模式：WebKit 自己把 Cookie/localStorage 落盘，对「策略不允许持久化」的域
/// （黑名单、或开关关掉的常规域）按数据类型删除其记录；白名单不受影响。
/// 启动 / 退出 / 设置保存时调用；有界等待，失败不阻塞启动退出。
/// 说明：磁盘模式下会话期间 WebKit 仍会临时写盘，清除发生在这些时机点。
pub fn enforce_disk_policy(store: &WKWebsiteDataStore) {
    let prefs = prefs_snapshot();
    if prefs.cache_backend != "disk" {
        return;
    }
    let s2 = retain_store(store);
    let listed = Rc::new(Cell::new(false));
    let pending = Rc::new(Cell::new(0usize));
    let fetch = {
        let listed = listed.clone();
        let pending = pending.clone();
        let s3 = s2.clone();
        block2::RcBlock::new(
            move |records: std::ptr::NonNull<objc2_foundation::NSArray<WKWebsiteDataRecord>>| {
                let records = unsafe { records.as_ref() };
                let mut c_recs: Vec<Retained<WKWebsiteDataRecord>> = Vec::new();
                let mut l_recs: Vec<Retained<WKWebsiteDataRecord>> = Vec::new();
                for r in records.iter() {
                    let host = unsafe { r.displayName() }.to_string();
                    let (c, l) = prefs.persist_policy(&host);
                    if !c {
                        c_recs.push(r.clone());
                    }
                    if !l {
                        l_recs.push(r.clone());
                    }
                }
                let mut n = 0usize;
                if !c_recs.is_empty() {
                    n += 1;
                }
                if !l_recs.is_empty() {
                    n += 1;
                }
                pending.set(n);
                listed.set(true);
                if !c_recs.is_empty() {
                    let p = pending.clone();
                    let done = block2::RcBlock::new(move || {
                        p.set(p.get().saturating_sub(1));
                    });
                    let set_arr = NSMutableArray::<NSString>::array();
                    let arr = NSMutableArray::<WKWebsiteDataRecord>::array();
                    unsafe {
                        set_arr.addObject(WKWebsiteDataTypeCookies);
                        for r in c_recs {
                            arr.addObject(&r);
                        }
                        let set = NSSet::setWithArray(&set_arr);
                        s3.removeDataOfTypes_forDataRecords_completionHandler(&set, &arr, &done);
                    }
                }
                if !l_recs.is_empty() {
                    let p = pending.clone();
                    let done = block2::RcBlock::new(move || {
                        p.set(p.get().saturating_sub(1));
                    });
                    let set_arr = NSMutableArray::<NSString>::array();
                    let arr = NSMutableArray::<WKWebsiteDataRecord>::array();
                    unsafe {
                        set_arr.addObject(WKWebsiteDataTypeLocalStorage);
                        for r in l_recs {
                            arr.addObject(&r);
                        }
                        let set = NSSet::setWithArray(&set_arr);
                        s3.removeDataOfTypes_forDataRecords_completionHandler(&set, &arr, &done);
                    }
                }
            },
        )
    };
    let types_arr = NSMutableArray::<NSString>::array();
    unsafe {
        types_arr.addObject(WKWebsiteDataTypeCookies);
        types_arr.addObject(WKWebsiteDataTypeLocalStorage);
    }
    let types = NSSet::setWithArray(&types_arr);
    unsafe { store.fetchDataRecordsOfTypes_completionHandler(&types, &fetch) };
    let deadline = Instant::now() + Duration::from_secs(2);
    while !listed.get() && Instant::now() < deadline {
        pump(0.02);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while pending.get() > 0 && Instant::now() < deadline {
        pump(0.02);
    }
}
