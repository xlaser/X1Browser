//! 内存模式下的 Cookie 持久化：把 WebView2 Cookie 管理器里的 Cookie 导出成
//! 用 AES-256-CBC+HMAC 加密的 cookies.enc，下次启动时再灌回去。
//!
//! 只持久化 Cookie（登录态），页面缓存仍然只在内存里。开关见设置里的
//! 「内存模式加密保存 Cookie」。Cookie 里可能有会话令牌，所以整份文件加密。
//!
//! WebView2 没有「Cookie 变了」的通知：页面每收到一个响应就记一笔（只有响应头才能带 Set-Cookie），
//! 之后 1 秒内没有新响应就把所有 Cookie 取出来，和上次写盘的不一样才重写。
//! 所有标签共用一份 Cookie 管理器，从任意一个建好的页面引擎上取；一个标签都没有时没得可存。
//!
//! 文件格式（小端）：魔数 `LBC1`、u32 条数，然后每条依次是四个字符串（u32 字节数 + UTF-8：
//! 名、值、域、路径）、f64 过期时刻、u8 标志位（bit0 仅 HTTP、bit1 仅 HTTPS、bit2 会话）、i32 SameSite

use crate::shell::with_shell;
use lite_core::secure;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use webview2_com::{take_pwstr, GetCookiesCompletedHandler};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, PostQuitMessage, TranslateMessage, MSG, PM_REMOVE, WM_QUIT,
};

/// 格式变了就换掉：旧文件读不出来时当作没有
const MAGIC: [u8; 4] = *b"LBC1";
const MAX_PLAIN_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
/// 响应之后等这么久再写盘：接连到来的响应合并成一次
const MERGE: Duration = Duration::from_secs(1);
/// 等页面引擎回话最多这么久：到点就不等了，该做的照做（别让第一个标签一直空白）
const WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, PartialEq, Debug)]
struct Cookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    /// 过期时刻（Unix 秒）；会话 Cookie 的这个值没有意义
    expires: f64,
    http_only: bool,
    secure: bool,
    session: bool,
    /// COREWEBVIEW2_COOKIE_SAME_SITE_KIND_*
    same_site: i32,
}

thread_local! {
    /// 自上次写盘以来可能有 Cookie 变了：第一次标脏的时刻
    static DIRTY_SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    /// 上次写盘的内容；和它一样就不重写
    static SAVED: RefCell<Option<Vec<Cookie>>> = const { RefCell::new(None) };
    /// 有一次「取出所有 Cookie」还没回来
    static BUSY: Cell<Option<Instant>> = const { Cell::new(None) };
    /// 正在把磁盘上的 Cookie 灌回去，灌完才发排队的加载；记的是开始的时刻
    static IMPORTING: Cell<Option<Instant>> = const { Cell::new(None) };
    /// 灌回期间建好的标签：它们的加载等灌完一起发
    static WAITERS: RefCell<Vec<(u64, String)>> = const { RefCell::new(Vec::new()) };
    /// 这次运行里灌过了（或者用不着灌）
    static IMPORTED: Cell<bool> = const { Cell::new(false) };
}

// ============ 文件格式 ============

fn put_text(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
}

fn encode(cookies: &[Cookie]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&(cookies.len() as u32).to_le_bytes());
    for cookie in cookies {
        for text in [&cookie.name, &cookie.value, &cookie.domain, &cookie.path] {
            put_text(&mut out, text);
        }
        out.extend_from_slice(&cookie.expires.to_le_bytes());
        out.push(u8::from(cookie.http_only) | (u8::from(cookie.secure) << 1) | (u8::from(cookie.session) << 2));
        out.extend_from_slice(&cookie.same_site.to_le_bytes());
    }
    out
}

/// 顺序读字节的小游标：读不够就是 None
struct Reader<'a> {
    rest: &'a [u8],
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.rest.len() < n {
            return None;
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<String> {
        let len = self.u32()? as usize;
        String::from_utf8(self.take(len)?.to_vec()).ok()
    }
}

/// 一条 Cookie 最少占的字节数：四个空串的长度（16）+ 过期时刻（8）+ 标志位（1）+ SameSite（4）
const MIN_COOKIE_BYTES: usize = 29;

fn decode(bytes: &[u8]) -> Option<Vec<Cookie>> {
    let mut reader = Reader { rest: bytes };
    if reader.take(4)? != MAGIC {
        return None;
    }
    let count = reader.u32()? as usize;
    // 条数和文件大小对不上（数据坏了）：别照着它去申请内存
    if count > bytes.len() / MIN_COOKIE_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let (name, value, domain, path) = (reader.text()?, reader.text()?, reader.text()?, reader.text()?);
        let expires = f64::from_le_bytes(reader.take(8)?.try_into().ok()?);
        let flags = *reader.take(1)?.first()?;
        out.push(Cookie {
            name,
            value,
            domain,
            path,
            expires,
            http_only: flags & 1 != 0,
            secure: flags & 2 != 0,
            session: flags & 4 != 0,
            same_site: reader.u32()? as i32,
        });
    }
    // 后面还跟着东西就不是这个格式
    if !reader.rest.is_empty() {
        return None;
    }
    Some(out)
}

/// 取出来的顺序每次都可能不一样：按（域、路径、名）排好，前后两次才比得出「变没变」
fn sorted(mut cookies: Vec<Cookie>) -> Vec<Cookie> {
    cookies.sort_by(|a, b| (&a.domain, &a.path, &a.name).cmp(&(&b.domain, &b.path, &b.name)));
    cookies
}

// ============ 设置与文件 ============

fn enabled() -> bool {
    // 只对内存缓存模式有意义：磁盘模式下 WebView2 自己会把 Cookie 持久化，
    // 再导入导出反而可能用旧文件覆盖新登录态。
    with_shell(|sh| {
        let p = sh.prefs.borrow();
        p.persist_cookies && p.cache_backend != "disk"
    })
    .unwrap_or(false)
}

fn path() -> PathBuf {
    lite_core::paths::config_dir().join("cookies.enc")
}

/// 磁盘上的 Cookie；文件没有、读不出、解不开（换了机器的数据密钥、文件坏了）都是空的
fn load() -> Vec<Cookie> {
    let Ok(bytes) = std::fs::read(path()) else {
        return Vec::new();
    };
    // 异常大的文件不处理，避免启动卡住
    if bytes.len() > MAX_FILE_BYTES {
        return Vec::new();
    }
    secure::load_or_create_key()
        .ok()
        .and_then(|key| key.decrypt(&bytes))
        .and_then(|plain| decode(&plain))
        .unwrap_or_default()
}

fn write(cookies: &[Cookie]) {
    let plain = encode(cookies);
    if plain.len() > MAX_PLAIN_BYTES {
        return; // Cookie 数量异常时不写盘
    }
    let Ok(key) = secure::load_or_create_key() else {
        return;
    };
    // 先写临时文件再改名：写到一半断电也不会留下半份
    let (file, temp) = (path(), path().with_extension("enc.tmp"));
    if std::fs::write(&temp, key.encrypt(&plain)).is_ok() {
        let _ = std::fs::rename(&temp, &file);
    }
}

/// 取出来的 Cookie 和上次写盘的不一样才写
fn save(cookies: Vec<Cookie>) {
    let same = SAVED.with_borrow(|saved| saved.as_ref() == Some(&cookies));
    if !same && enabled() {
        write(&cookies);
    }
    SAVED.with_borrow_mut(|saved| *saved = Some(cookies));
}

// ============ Cookie 管理器 ============

/// 所有页面共用的 Cookie 管理器：找任意一个建好的页面引擎要。一个标签都没有时是 None
fn manager() -> Option<ICoreWebView2CookieManager> {
    with_shell(|sh| {
        sh.tabs
            .borrow()
            .iter()
            .find_map(|tab| tab.webview.borrow().as_ref().and_then(|wv| wv.cookie_manager().ok()))
    })
    .flatten()
}

fn read_cookie(cookie: &ICoreWebView2Cookie) -> Option<Cookie> {
    unsafe {
        let (mut name, mut value, mut domain, mut path) = (PWSTR::null(), PWSTR::null(), PWSTR::null(), PWSTR::null());
        let (mut http_only, mut secure, mut session) = (BOOL::default(), BOOL::default(), BOOL::default());
        let (mut expires, mut same_site) = (0.0f64, COREWEBVIEW2_COOKIE_SAME_SITE_KIND(0));
        cookie.Name(&mut name).ok()?;
        cookie.Value(&mut value).ok()?;
        cookie.Domain(&mut domain).ok()?;
        cookie.Path(&mut path).ok()?;
        cookie.Expires(&mut expires).ok()?;
        cookie.SameSite(&mut same_site).ok()?;
        cookie.IsHttpOnly(&mut http_only).ok()?;
        cookie.IsSecure(&mut secure).ok()?;
        cookie.IsSession(&mut session).ok()?;
        Some(Cookie {
            name: take_pwstr(name),
            value: take_pwstr(value),
            domain: take_pwstr(domain),
            path: take_pwstr(path),
            expires,
            http_only: http_only.as_bool(),
            secure: secure.as_bool(),
            session: session.as_bool(),
            same_site: same_site.0,
        })
    }
}

fn read_list(list: &ICoreWebView2CookieList) -> Vec<Cookie> {
    let mut out = Vec::new();
    unsafe {
        let mut count = 0u32;
        if list.Count(&mut count).is_err() {
            return out;
        }
        for i in 0..count {
            if let Ok(cookie) = list.GetValueAtIndex(i) {
                out.extend(read_cookie(&cookie));
            }
        }
    }
    out
}

/// 取出全部 Cookie，回话时交给 `done`（主线程，排好序）。
/// 返回 false = 没发出去（没有页面引擎，或者上一次还没回来）
fn fetch_all(done: impl FnOnce(Vec<Cookie>) + 'static) -> bool {
    let Some(manager) = manager() else {
        return false;
    };
    if BUSY.with(Cell::get).is_some() {
        return false;
    }
    BUSY.with(|busy| busy.set(Some(Instant::now())));
    let handler = GetCookiesCompletedHandler::create(Box::new(move |result, list| {
        BUSY.with(|busy| busy.set(None));
        // 取失败就当这次没发生：别拿一份空的把磁盘上的备份冲掉
        if result.is_ok() {
            if let Some(list) = list {
                done(sorted(read_list(&list)));
            }
        }
        Ok(())
    }));
    if unsafe { manager.GetCookies(PCWSTR::null(), &handler) }.is_ok() {
        true
    } else {
        BUSY.with(|busy| busy.set(None));
        false
    }
}

fn add(manager: &ICoreWebView2CookieManager, cookie: &Cookie) -> bool {
    let (name, value, domain, path) = (crate::win::wide(&cookie.name), crate::win::wide(&cookie.value), crate::win::wide(&cookie.domain), crate::win::wide(&cookie.path));
    unsafe {
        let Ok(made) = manager.CreateCookie(PCWSTR(name.as_ptr()), PCWSTR(value.as_ptr()), PCWSTR(domain.as_ptr()), PCWSTR(path.as_ptr()))
        else {
            return false;
        };
        // 会话 Cookie 不设过期时刻：设了就成了持久 Cookie
        if !cookie.session {
            let _ = made.SetExpires(cookie.expires);
        }
        let _ = made.SetIsHttpOnly(cookie.http_only);
        let _ = made.SetIsSecure(cookie.secure);
        let _ = made.SetSameSite(COREWEBVIEW2_COOKIE_SAME_SITE_KIND(cookie.same_site));
        manager.AddOrUpdateCookie(&made).is_ok()
    }
}

/// 按（名、域、路径）删：这三样合起来正好是一条 Cookie
fn delete(manager: &ICoreWebView2CookieManager, cookie: &Cookie) -> bool {
    let (name, domain, path) = (crate::win::wide(&cookie.name), crate::win::wide(&cookie.domain), crate::win::wide(&cookie.path));
    unsafe {
        manager.DeleteCookiesWithDomainAndPath(PCWSTR(name.as_ptr()), PCWSTR(domain.as_ptr()), PCWSTR(path.as_ptr())).is_ok()
    }
}

// ============ 启动时灌回 ============

/// 一个标签的页面引擎建好了，马上要加载排队的地址：先把磁盘上的 Cookie 灌回去，
/// 灌完再加载，第一个页面就带着登录态。返回 true = 这次加载先记着，灌完由这里发出去。
/// 灌回期间别的标签也建好了的话，它们的加载一起等
pub fn hold_load(tab_id: u64, url: String) -> bool {
    if IMPORTED.with(Cell::get) || !enabled() {
        return false;
    }
    WAITERS.with_borrow_mut(|waiters| waiters.push((tab_id, url)));
    if IMPORTING.with(Cell::get).is_some() {
        return true;
    }
    IMPORTING.with(|importing| importing.set(Some(Instant::now())));
    // 这次运行只灌一次：之后的标签直接加载
    IMPORTED.with(|imported| imported.set(true));
    let cookies = sorted(load());
    // 刚灌进去的就是磁盘上那一份：不变就不用再写一遍
    SAVED.with_borrow_mut(|saved| *saved = Some(cookies.clone()));
    let manager = manager();
    let mut added = 0;
    if let Some(manager) = &manager {
        for cookie in &cookies {
            added += usize::from(add(manager, cookie));
        }
    }
    if added == 0 {
        release();
        return true;
    }
    // 再取一次 Cookie 当栅栏：回话到达时前面加进去的都已经生效，然后才去加载页面
    let later = Rc::new(release);
    let done = later.clone();
    if !fetch_all(move |_| done()) {
        release();
    }
    true
}

/// 灌回结束（或者等不下去了）：把记着的加载发出去。晚到的回话再调一次也没有东西可发
fn release() {
    IMPORTING.with(|importing| importing.set(None));
    let waiters = WAITERS.with_borrow_mut(std::mem::take);
    with_shell(|sh| {
        for (id, url) in waiters {
            if let Some(tab) = sh.tab_by_id(id) {
                sh.load_when_ready(&tab, &url);
            }
        }
    });
}

// ============ 运行期间 ============

/// 页面收到了一个响应：Cookie 可能变了（只有响应头才能带 Set-Cookie）。
/// 接连到来的响应合并成一次写盘
pub fn touch() {
    if enabled() {
        DIRTY_SINCE.with(|since| {
            if since.get().is_none() {
                since.set(Some(Instant::now()));
            }
        });
    }
}

fn mark_clean() {
    DIRTY_SINCE.with(|since| since.set(None));
}

/// 主线程轮询：标脏之后满 1 秒就取出来比一比；灌回等得太久、取 Cookie 的回话丢了，也在这里收场
pub fn poll() {
    if IMPORTING.with(Cell::get).is_some_and(|since| since.elapsed() > WAIT) {
        release();
    }
    // 回话没来（比如取的路上最后一个标签关了）：别让后面的一次都发不出去
    if BUSY.with(Cell::get).is_some_and(|since| since.elapsed() > WAIT) {
        BUSY.with(|busy| busy.set(None));
    }
    if !enabled() {
        mark_clean();
        return;
    }
    let Some(since) = DIRTY_SINCE.with(Cell::get) else {
        return;
    };
    if since.elapsed() < MERGE {
        return;
    }
    DIRTY_SINCE.with(|since| since.set(None));
    fetch_all(save);
}

/// 退出前把 Cookie 写一次（最多等 1 秒）。要在页面引擎还活着的时候调用
pub fn flush_blocking() {
    if !enabled() {
        return;
    }
    // 上一次还没回来的话先等它：同时只发一个
    pump_until(Instant::now() + Duration::from_secs(1), || BUSY.with(Cell::get).is_none());
    let done = Rc::new(Cell::new(false));
    let flag = done.clone();
    if !fetch_all(move |cookies| {
        save(cookies);
        flag.set(true);
    }) {
        return;
    }
    pump_until(Instant::now() + Duration::from_secs(1), || done.get());
    mark_clean();
}

/// 跑一小会儿消息循环，让页面引擎的回话有机会到达：`done` 成立或者到点就回来。
/// 碰到 WM_QUIT 不处理，退出去再放回去：外层的消息循环还要靠它收场
/// （localStorage 的收尾也用它，见 localstore.rs）
pub(crate) fn pump_until(deadline: Instant, mut done: impl FnMut() -> bool) {
    let (mut quit, mut msg) = (false, MSG::default());
    while !done() && Instant::now() < deadline {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    quit = true;
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if done() {
                    break;
                }
            }
        }
        if !done() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if quit {
        unsafe { PostQuitMessage(0) };
    }
}

/// 删除磁盘上的 Cookie 文件（设置里关掉持久化时调用）
pub fn clear_persisted() {
    let _ = std::fs::remove_file(path());
    SAVED.with_borrow_mut(|saved| *saved = None);
    mark_clean();
}

/// 设置里的开关换了：打开就把当前的 Cookie 马上写一次，关掉就删掉磁盘上的备份
pub fn set_enabled(on: bool) {
    if on {
        touch();
        flush_blocking();
    } else {
        clear_persisted();
    }
}

/// 只删除黑名单里的域名的 Cookie（设置保存「历史黑名单」且不保留 Cookie 时调用）。
/// 其它域名的 Cookie 保留；持久化开着时，磁盘备份改写成删完剩下的那一份
pub fn purge_matching(rules: &[String]) {
    if rules.is_empty() {
        return;
    }
    let rules = rules.to_vec();
    let _ = fetch_all(move |cookies| {
        if let Some(manager) = manager() {
            for cookie in cookies.iter().filter(|cookie| lite_core::whitelist::host_allowed(&cookie.domain, &rules)) {
                let _ = delete(&manager, cookie);
            }
        }
        save(cookies.into_iter().filter(|cookie| !lite_core::whitelist::host_allowed(&cookie.domain, &rules)).collect());
    });
}

/// 清空 Cookie（「清除 Cookie」按钮）：清理白名单内的域名保留（含 `*.example.com` 子域名），
/// 避免被强制登出常用站点。磁盘上的备份先删；删完后把白名单留下的重新写回去。
/// `done` 在做完（或者做不下去）之后调用（主线程）
pub fn clear_all(done: impl FnOnce() + 'static) {
    clear_persisted();
    let rules = Rc::new(with_shell(|sh| lite_core::whitelist::parse(&sh.prefs.borrow().clear_whitelist)).unwrap_or_default());
    let finish = once(done);
    clear_round(rules, finish, 0);
}

/// 清除最多试几轮：删是异步的，取回来的列表可能比删除生效早，没删干净就再来一轮
const CLEAR_ROUNDS: usize = 6;

fn clear_round(rules: Rc<Vec<String>>, finish: Rc<dyn Fn()>, round: usize) {
    let last = round + 1 >= CLEAR_ROUNDS;
    let (again, done) = (finish.clone(), finish.clone());
    let started = fetch_all(move |cookies| {
        // 白名单外的这回都删掉；下一轮取回来它们还在的话说明删除还没生效
        let doomed: Vec<Cookie> = cookies
            .iter()
            .filter(|cookie| !lite_core::whitelist::host_allowed(&cookie.domain, &rules))
            .cloned()
            .collect();
        if let Some(manager) = manager() {
            for cookie in &doomed {
                let _ = delete(&manager, cookie);
            }
        }
        if doomed.is_empty() || last {
            // 留下的（白名单里的）重新写回磁盘
            save(cookies);
            call(&done);
        } else {
            clear_round(rules, again, round + 1);
        }
    });
    if !started {
        call(&finish);
    }
}

/// 调一下，但不交出所有权（`Rc<dyn Fn()>` 直接当函数调要把它移走）
fn call(f: &Rc<dyn Fn()>) {
    f();
}

/// 只做一次的收尾：回话和超时谁先到谁做，后来的那一次什么都不发生
fn once(done: impl FnOnce() + 'static) -> Rc<dyn Fn()> {
    let done = RefCell::new(Some(done));
    Rc::new(move || {
        let taken = done.borrow_mut().take();
        if let Some(done) = taken {
            done();
        }
    })
}

// ============ 自检接口（examples 用） ============

pub mod testing {
    use super::*;

    thread_local! {
        /// 上一次取回来的 Cookie（「名=值 @域」）
        static LAST: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }

    fn names(cookies: &[Cookie]) -> Vec<String> {
        cookies.iter().map(|c| format!("{}={} @{}", c.name, c.value, c.domain)).collect()
    }

    /// 此刻内存里的 Cookie，每条「名=值 @域」（排好序）。取不到（没有页面引擎、页面引擎没回话）是 None。
    /// 会等页面引擎回话，最多 1 秒
    pub fn snapshot() -> Option<Vec<String>> {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        if !fetch_all(move |cookies| {
            LAST.with_borrow_mut(|slot| *slot = Some(names(&cookies)));
            flag.set(true);
        }) {
            return None;
        }
        pump_until(Instant::now() + Duration::from_secs(1), || done.get());
        done.get().then(|| LAST.with_borrow(|slot| slot.clone())).flatten()
    }

    /// 磁盘上那份备份的原始字节（核对里面只有密文）；文件不在是 None
    pub fn file() -> Option<Vec<u8>> {
        std::fs::read(path()).ok()
    }

    /// 备份里解出来的 Cookie，每条「名=值 @域」；文件不在、解不开都是空的
    pub fn stored() -> Vec<String> {
        names(&load())
    }

    /// 备份文件的位置（自检与排错用）
    pub fn path() -> PathBuf {
        super::path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str, domain: &str, path: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: path.into(),
            expires: 1_800_000_000.5,
            http_only: true,
            secure: false,
            session: false,
            same_site: 2,
        }
    }

    #[test]
    fn cookies_round_trip_through_the_file_format() {
        let mut cookies = vec![
            cookie("sid", "abc=def;ghi", ".example.com", "/"),
            cookie("主题", "值 with 中文 😀", "127.0.0.1", "/a/b"),
            cookie("empty", "", "", ""),
        ];
        cookies[1].session = true;
        cookies[1].expires = -1.0;
        assert_eq!(decode(&encode(&cookies)), Some(cookies));
    }

    #[test]
    fn damaged_files_are_not_cookies() {
        let good = encode(&[cookie("sid", "v", "example.com", "/")]);
        // 换了格式、被截断、条数对不上、后面多出东西：都当没有，不会读出半条
        assert_eq!(decode(b"LBC2\0\0\0\0"), None);
        assert_eq!(decode(&good), Some(vec![cookie("sid", "v", "example.com", "/")]));
        for cut in 0..good.len() {
            assert_eq!(decode(&good[..cut]), None, "截到 {cut} 字节");
        }
        let mut extra = good.clone();
        extra.push(0);
        assert_eq!(decode(&extra), None);
        let mut huge = MAGIC.to_vec();
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&huge), None);
        assert_eq!(decode(&[]), None);
    }

    #[test]
    fn cookies_are_compared_in_a_fixed_order() {
        let a = cookie("a", "1", "example.com", "/");
        let b = cookie("b", "2", "example.com", "/");
        let c = cookie("c", "3", "other.com", "/");
        assert_eq!(sorted(vec![c.clone(), b.clone(), a.clone()]), vec![a.clone(), b.clone(), c.clone()]);
        // 同一份内容换个顺序取回来，和上次写盘的一样
        let first = sorted(vec![a.clone(), c.clone()]);
        let again = sorted(vec![c, a]);
        assert_eq!(first, again);
    }
}
