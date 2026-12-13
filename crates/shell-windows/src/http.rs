//! 程序自己发的 HTTP 请求（订阅规则、网站图标）：WinHTTP、同步，放在后台线程里调用。
//! 只认 http / https；不带 Cookie（图标的请求不借页面的登录态）；重定向按 WinHTTP 的默认策略跟随。

use std::ffi::c_void;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::GetLastError;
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

/// GET 一个地址，读回整个响应体。只认 http / https；状态码不是 2xx、响应体超过 `max_bytes` 都算失败
pub fn get(url: &str, agent: &str, timeout: Duration, max_bytes: usize) -> Result<Vec<u8>, String> {
    let (https, host, port, path) = split_url(url)?;
    let (agent, host, verb, path) = (crate::win::wide(agent), crate::win::wide(&host), crate::win::wide("GET"), crate::win::wide(&path));
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    unsafe {
        let session = WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return Err(describe(GetLastError().0));
        }
        let _ = WinHttpSetTimeouts(session, ms, ms, ms, ms);
        let connect = WinHttpConnect(session, PCWSTR(host.as_ptr()), port, 0);
        let flags = if https { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let request = WinHttpOpenRequest(connect, PCWSTR(verb.as_ptr()), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags);
        let result = receive(request, max_bytes);
        let _ = WinHttpCloseHandle(request);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        result
    }
}

/// 同 [`get`]，响应体按 UTF-8 文本读
pub fn get_text(url: &str, agent: &str, timeout: Duration, max_bytes: usize) -> Result<String, String> {
    get(url, agent, timeout, max_bytes).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// 发请求、读回整个响应。句柄无效、任何一步出错都带着一句人话
unsafe fn receive(request: *mut c_void, max_bytes: usize) -> Result<Vec<u8>, String> {
    let say = |step: &str| format!("{step}：{}", describe(GetLastError().0));
    if request.is_null() {
        return Err("建不出请求".to_string());
    }
    WinHttpSendRequest(request, None, None, 0, 0, 0).map_err(|_| say("发送请求失败"))?;
    WinHttpReceiveResponse(request, std::ptr::null_mut()).map_err(|_| say("等不到响应"))?;
    let number = |query: u32| -> u32 {
        let (mut value, mut len) = (0u32, 4u32);
        let _ = WinHttpQueryHeaders(request, query | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut value as *mut u32 as *mut c_void), &mut len, std::ptr::null_mut());
        value
    };
    let status = number(WINHTTP_QUERY_STATUS_CODE);
    if !(200..300).contains(&status) {
        return Err(format!("服务器回了 {status}"));
    }
    let content_length = number(WINHTTP_QUERY_CONTENT_LENGTH);
    if content_length as usize > max_bytes {
        return Err(format!("太大了（{content_length} 字节）"));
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
            return Err(say("读响应失败"));
        }
        if avail == 0 {
            break;
        }
        // 不知道总长的时候只认已经读到的：超过上限就停
        if bytes.len() + avail as usize > max_bytes {
            return Err(format!("太大了（超过 {max_bytes} 字节）"));
        }
        let mut buf = vec![0u8; avail as usize];
        let mut read = 0u32;
        if WinHttpReadData(request, buf.as_mut_ptr().cast(), avail, &mut read).is_err() {
            if enough(&bytes) {
                break;
            }
            return Err(say("读响应失败"));
        }
        bytes.extend_from_slice(&buf[..read as usize]);
    }
    Ok(bytes)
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
}
