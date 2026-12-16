//! 程序自己发的 HTTP 请求（订阅规则、网站图标）：WinHTTP、同步，放在后台线程里调用。
//! 只认 http / https；不带 Cookie（图标的请求不借页面的登录态）；重定向按 WinHTTP 的默认策略跟随。
//!
//! 代理跟着系统设置走，和页面引擎一样。WinHTTP 的「默认代理」只认注册表里的手动代理，不认「自动配置脚本」
//! （PAC）——系统用 PAC 时它照旧直连，该走代理的站点全连不上（页面却开得好好的）。所以每个请求先看一眼
//! 当前用户的代理配置：配了脚本就按脚本决定这个地址走不走代理，再把结果贴到请求上；
//! 脚本让走代理却连不上（代理软件没开之类），退回直连再试一次

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, GlobalFree, HGLOBAL};
use windows::Win32::Networking::WinHttp::*;

/// "https://host:port/path?x" → (是不是 https, 主机, 端口, 路径带查询串)
fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (scheme, rest) = url.split_once("://").ok_or("无效的地址")?;
    let https = match scheme {
        "https" => true,
        "http" => false,
        _ => return Err("无效的地址".to_string()),
    };
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    // 帐号信息不要；片段不要
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let path = path.split('#').next().unwrap_or(path);
    let default = if https { 443 } else { 80 };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().unwrap_or(default)),
        None => (authority, default),
    };
    Ok((https, host.trim_matches(['[', ']']).to_string(), port, path.to_string()))
}

/// WinHTTP 的错误码 → 一句人话
fn describe(code: u32) -> String {
    const NAME_NOT_RESOLVED: u32 = 12007;
    const TIMEOUT: u32 = 12002;
    const CANNOT_CONNECT: u32 = 12029;
    const SECURE_FAILURE: u32 = 12175;
    match code {
        NAME_NOT_RESOLVED => "找不到服务器".to_string(),
        TIMEOUT => "连接超时".to_string(),
        CANNOT_CONNECT => "连不上服务器".to_string(),
        SECURE_FAILURE => "安全连接失败（证书不对）".to_string(),
        other => format!("下载失败（{other}）"),
    }
}

/// 哪一步没成
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    /// WinHTTP 的某一步出错：哪一步、错误码
    WinHttp(&'static str, u32),
    /// 服务器回的状态码不是 2xx
    Status(u32),
    /// 响应体超过上限
    TooLarge(u32),
}

impl Failure {
    fn say(self) -> String {
        match self {
            Failure::WinHttp(step, code) => format!("{step}：{}", describe(code)),
            Failure::Status(status) => format!("服务器回了 {status}"),
            Failure::TooLarge(size) => format!("太大了（{size} 字节）"),
        }
    }

    /// 是不是「没连上」：连接超时、连不上、连接被断、连接被重置。
    /// 经代理出去没连上时，值得退回直连再试一次；证书不对、服务器回了 404 这些不算
    fn could_not_connect(self) -> bool {
        const TIMEOUT: u32 = 12002;
        const CANNOT_CONNECT: u32 = 12029;
        const CONNECTION_ERROR: u32 = 12030;
        const CONNECTION_RESET: u32 = 12031;
        matches!(self, Failure::WinHttp(_, TIMEOUT | CANNOT_CONNECT | CONNECTION_ERROR | CONNECTION_RESET))
    }
}

/// windows 库把 WinHTTP 的错误包成 HRESULT：低 16 位才是原来的错误码
fn code_of(error: windows::core::Error) -> u32 {
    error.code().0 as u32 & 0xFFFF
}

/// GET 一个地址，读回整个响应体。只认 http / https；状态码不是 2xx、响应体超过 `max_bytes` 都算失败
pub fn get(url: &str, agent: &str, timeout: Duration, max_bytes: usize) -> Result<Vec<u8>, String> {
    let (https, host, port, path) = split_url(url)?;
    let (agent, host, verb, path) = (crate::win::wide(agent), crate::win::wide(&host), crate::win::wide("GET"), crate::win::wide(&path));
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    unsafe {
        // 手动代理（注册表里的 ProxyEnable / ProxyServer）WinHTTP 自己认；自动配置脚本见 autoproxy
        let session = WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return Err(describe(GetLastError().0));
        }
        let _ = WinHttpSetTimeouts(session, ms, ms, ms, ms);
        let connect = WinHttpConnect(session, PCWSTR(host.as_ptr()), port, 0);
        let script = autoproxy(session, url);
        let result = send(connect, https, &verb, &path, script.as_ref().map(|script| &script.info), max_bytes);
        // 脚本让走代理、代理却没连上（代理软件没开之类）：退回直连再试一次。
        // 脚本本来就是让直连的，失败就是直连失败，不重试
        let result = match (result, script.as_ref().map(|script| script.via_proxy)) {
            (Err(failure), Some(true)) if failure.could_not_connect() => {
                eprintln!("经代理连不上 {url}（{}），改直连再试一次", failure.say());
                send(connect, https, &verb, &path, None, max_bytes)
            }
            other => other.0,
        };
        if let Some(script) = script {
            free_proxy_info(script.info);
        }
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        result.map_err(Failure::say)
    }
}

/// 同 [`get`]，响应体按 UTF-8 文本读
pub fn get_text(url: &str, agent: &str, timeout: Duration, max_bytes: usize) -> Result<String, String> {
    get(url, agent, timeout, max_bytes).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// 开一个请求、贴上走法、发出去、读回整个响应体
unsafe fn send(
    connect: *mut c_void,
    https: bool,
    verb: &[u16],
    path: &[u16],
    proxy: Option<&WINHTTP_PROXY_INFO>,
    max_bytes: usize,
) -> Result<Vec<u8>, Failure> {
    let flags = if https { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
    let request = WinHttpOpenRequest(connect, PCWSTR(verb.as_ptr()), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags);
    if let Some(proxy) = proxy {
        let bytes = std::slice::from_raw_parts(
            proxy as *const WINHTTP_PROXY_INFO as *const u8,
            std::mem::size_of::<WINHTTP_PROXY_INFO>(),
        );
        let applied = WinHttpSetOption(Some(request), WINHTTP_OPTION_PROXY, Some(bytes));
        if let Err(error) = applied {
            let _ = WinHttpCloseHandle(request);
            return Err(Failure::WinHttp("给请求设代理失败", code_of(error)));
        }
    }
    let result = receive(request, max_bytes);
    let _ = WinHttpCloseHandle(request);
    result
}

/// 发请求、读回整个响应
unsafe fn receive(request: *mut c_void, max_bytes: usize) -> Result<Vec<u8>, Failure> {
    let step = |step: &'static str| Failure::WinHttp(step, GetLastError().0);
    if request.is_null() {
        return Err(step("建不出请求"));
    }
    WinHttpSendRequest(request, None, None, 0, 0, 0).map_err(|error| Failure::WinHttp("发送请求失败", code_of(error)))?;
    WinHttpReceiveResponse(request, std::ptr::null_mut())
        .map_err(|error| Failure::WinHttp("等不到响应", code_of(error)))?;
    let number = |query: u32| -> u32 {
        let (mut value, mut len) = (0u32, 4u32);
        let _ = WinHttpQueryHeaders(request, query | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut value as *mut u32 as *mut c_void), &mut len, std::ptr::null_mut());
        value
    };
    let status = number(WINHTTP_QUERY_STATUS_CODE);
    if !(200..300).contains(&status) {
        return Err(Failure::Status(status));
    }
    let content_length = number(WINHTTP_QUERY_CONTENT_LENGTH);
    if content_length as usize > max_bytes {
        return Err(Failure::TooLarge(content_length));
    }
    // 知道该读多少：读够了就不管连接是怎么收场的（有的服务器发完就把连接生硬地掐掉）
    let enough = |bytes: &Vec<u8>| content_length > 0 && bytes.len() as u32 >= content_length;
    let mut bytes = Vec::new();
    loop {
        if enough(&bytes) {
            break;
        }
        let mut avail = 0u32;
        if WinHttpQueryDataAvailable(request, &mut avail).is_err() {
            if enough(&bytes) {
                break;
            }
            return Err(step("读响应失败"));
        }
        if avail == 0 {
            break;
        }
        // 不知道总长的时候只认已经读到的：超过上限就停
        if bytes.len() + avail as usize > max_bytes {
            return Err(Failure::TooLarge(bytes.len() as u32 + avail));
        }
        let mut buf = vec![0u8; avail as usize];
        let mut read = 0u32;
        if WinHttpReadData(request, buf.as_mut_ptr().cast(), avail, &mut read).is_err() {
            if enough(&bytes) {
                break;
            }
            return Err(step("读响应失败"));
        }
        bytes.extend_from_slice(&buf[..read as usize]);
    }
    Ok(bytes)
}

// ---- 代理 ----

/// 自动配置脚本一时用不了（代理软件没开、脚本下载不下来）：这段时间里当它没有，不让每个请求都先卡一轮
const AUTOPROXY_RETRY_AFTER: Duration = Duration::from_secs(30);

/// 上一次问脚本是什么时候失败的；None = 没失败过（或者后来又用上了）
static AUTOPROXY_FAILED_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// 自动配置脚本对一个地址的裁决
struct Script {
    /// 贴到请求上的代理信息（脚本说直连时是「不走代理」）；里面的字符串用完要还
    info: WINHTTP_PROXY_INFO,
    /// 脚本让这个地址走代理
    via_proxy: bool,
}

/// 这个地址经哪里走：系统配了自动配置脚本的，问脚本。返回的代理信息贴到请求上，用完要还
/// （见 [`free_proxy_info`]）。没配脚本、或者脚本刚才还用不了：None，按直连走
unsafe fn autoproxy(session: *mut c_void, url: &str) -> Option<Script> {
    let script = auto_config_url()?;
    if autoproxy_gave_up() {
        return None;
    }
    let (url, script) = (crate::win::wide(url), crate::win::wide(&script));
    let mut options = WINHTTP_AUTOPROXY_OPTIONS {
        dwFlags: WINHTTP_AUTOPROXY_CONFIG_URL,
        dwAutoDetectFlags: 0,
        lpszAutoConfigUrl: PCWSTR(script.as_ptr()),
        lpvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        // 脚本服务器要登录就当脚本用不了：不替用户把本机的登录凭据交出去
        fAutoLogonIfChallenged: false.into(),
    };
    let mut info = WINHTTP_PROXY_INFO::default();
    match WinHttpGetProxyForUrl(session, PCWSTR(url.as_ptr()), &mut options, &mut info) {
        Ok(()) => {
            note_autoproxy(None);
            Some(Script {
                via_proxy: info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                info,
            })
        }
        Err(error) => {
            eprintln!("按自动配置脚本查代理失败：{}，先当没有脚本", describe(code_of(error)));
            note_autoproxy(Some(Instant::now()));
            None
        }
    }
}

fn autoproxy_gave_up() -> bool {
    AUTOPROXY_FAILED_AT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|at| at.elapsed() < AUTOPROXY_RETRY_AFTER)
}

fn note_autoproxy(failed_at: Option<Instant>) {
    *AUTOPROXY_FAILED_AT.lock().unwrap_or_else(|e| e.into_inner()) = failed_at;
}

/// 当前用户的代理配置里有没有「自动配置脚本」；有就是它的地址
fn auto_config_url() -> Option<String> {
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    unsafe {
        let found =
            WinHttpGetIEProxyConfigForCurrentUser(&mut config).is_ok() && !config.lpszAutoConfigUrl.is_null();
        let url = found
            .then(|| PCWSTR(config.lpszAutoConfigUrl.0).to_string().ok())
            .flatten()
            .filter(|url| !url.is_empty());
        // 配置里的字符串是 WinHTTP 用 GlobalAlloc 分的，读完要还
        for text in [config.lpszProxy, config.lpszProxyBypass, config.lpszAutoConfigUrl] {
            if !text.is_null() {
                let _ = GlobalFree(Some(HGLOBAL(text.0 as *mut c_void)));
            }
        }
        url
    }
}

/// 还掉 WinHttpGetProxyForUrl 给的代理信息里的两个字符串
unsafe fn free_proxy_info(info: WINHTTP_PROXY_INFO) {
    for text in [info.lpszProxy, info.lpszProxyBypass] {
        if !text.is_null() {
            let _ = GlobalFree(Some(HGLOBAL(text.0 as *mut c_void)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_split_into_scheme_host_port_and_path() {
        assert_eq!(split_url("https://easylist.to/easylist/easylist.txt").unwrap(), (true, "easylist.to".into(), 443, "/easylist/easylist.txt".into()));
        assert_eq!(split_url("http://example.com:8080/a?b=c").unwrap(), (false, "example.com".into(), 8080, "/a?b=c".into()));
        assert_eq!(split_url("https://example.com").unwrap().3, "/");
        assert_eq!(split_url("http://[::1]:9/x#f").unwrap(), (false, "::1".into(), 9, "/x".into()));
        assert_eq!(split_url("http://u:p@example.com/x").unwrap().1, "example.com");
        assert!(split_url("ftp://example.com/x").is_err());
        assert!(split_url("example.com/x").is_err());
    }

    #[test]
    fn error_codes_have_plain_names() {
        assert_eq!(describe(12007), "找不到服务器");
        assert_eq!(describe(12029), "连不上服务器");
        assert_eq!(describe(99999), "下载失败（99999）");
    }

    #[test]
    fn only_connection_failures_are_worth_a_direct_retry() {
        assert!(Failure::WinHttp("发送请求失败", 12002).could_not_connect(), "连接超时");
        assert!(Failure::WinHttp("发送请求失败", 12030).could_not_connect(), "连接被断");
        assert!(!Failure::WinHttp("发送请求失败", 12007).could_not_connect(), "域名都解析不出来，直连也一样");
        assert!(!Failure::WinHttp("等不到响应", 12175).could_not_connect(), "证书不对不是连不上");
        assert!(!Failure::Status(404).could_not_connect());
        assert!(!Failure::TooLarge(99).could_not_connect());
    }

    #[test]
    fn failures_say_what_went_wrong() {
        assert_eq!(Failure::WinHttp("发送请求失败", 12029).say(), "发送请求失败：连不上服务器");
        assert_eq!(Failure::WinHttp("发送请求失败", 12345).say(), "发送请求失败：下载失败（12345）");
        assert_eq!(Failure::Status(403).say(), "服务器回了 403");
        assert_eq!(Failure::TooLarge(5000).say(), "太大了（5000 字节）");
    }
}
