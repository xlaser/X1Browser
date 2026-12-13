//! URL 判定 / 规范化 / 起始页（迁自原 shell.rs，逻辑不变）。
//! 起始页快捷键提示按平台显示 Ctrl/Cmd。

pub const START_URL: &str = "about:start";

pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 内置起始页 HTML 原文（零网络请求的本地提示页）。modifier = "Ctrl"/"Cmd"。
/// macOS 壳用 loadHTMLString 直接加载；Linux 壳用 start_page_uri 走 data: URL。
pub fn start_page_html(modifier: &str, version: &str) -> String {
    format!(
        concat!(
            "<!doctype html><html><head><meta charset='utf-8'><title>新标签页</title><style>",
            "html,body{{height:100%;margin:0}}body{{display:flex;align-items:center;justify-content:center;",
            "background:#fafafa;color:#444;font-family:system-ui,'Noto Sans CJK SC',sans-serif}}",
            "div{{text-align:center}}",
            "h1{{font-size:34px;font-weight:600;margin:0 0 22px;color:#2b2f33}}",
            "p{{color:#666;margin:8px;font-size:15px}}",
            "kbd{{background:#eee;border:1px solid #d5d5d5;border-bottom-width:2px;border-radius:5px;",
            "padding:2px 8px;font-size:13px;color:#555;margin:0 2px}}",
            "</style></head><body><div><h1>X1 Browser</h1>",
            "<p style='margin:-14px 0 18px;color:#9aa0a6;font-size:13px'>版本 {v}</p>",
            "<p style='font-size:17px;color:#4a4f55'>在上方地址栏输入网址，回车打开</p>",
            "<p style='margin-top:18px'>",
            "<kbd>{m}+T</kbd> 新标签&nbsp;&nbsp;<kbd>{m}+W</kbd> 关闭&nbsp;&nbsp;",
            "<kbd>{m}+L</kbd> 地址栏&nbsp;&nbsp;<kbd>{m}+Q</kbd> 退出</p>",
            "</div></body></html>"
        ),
        m = modifier,
        v = version
    )
}

/// 内置起始页的 data: URL（Linux 壳用）
pub fn start_page_uri(modifier: &str, version: &str) -> String {
    format!("data:text/html;charset=utf-8,{}", url_encode(&start_page_html(modifier, version)))
}

pub fn looks_like_url(s: &str) -> bool {
    s.contains("://")
        || s.starts_with("localhost")
        || s.starts_with("about:")
        || s.starts_with("data:")
        || (s.contains('.') && !s.contains(' '))
}

pub fn normalize_input(s: &str, search_prefix: &str, version: &str) -> String {
    let s = s.trim();
    if s == START_URL {
        return start_page_uri(if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" }, version);
    }
    if looks_like_url(s) {
        if s.contains("://") || s.starts_with("about:") || s.starts_with("data:") {
            s.to_string()
        } else if s.starts_with("localhost") {
            format!("http://{s}")
        } else {
            format!("https://{s}")
        }
    } else {
        format!("{search_prefix}{}", url_encode(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_judgement() {
        assert!(looks_like_url("example.com"));
        assert!(looks_like_url("https://a.b/"));
        assert!(looks_like_url("localhost:8080"));
        assert!(!looks_like_url("你好 世界"));
        assert!(!looks_like_url("rust lang"));
    }

    #[test]
    fn normalize() {
        assert_eq!(normalize_input("example.com", "https://s/?q=", "0"), "https://example.com");
        assert_eq!(normalize_input("https://a.b/", "x", "0"), "https://a.b/");
        assert_eq!(normalize_input("你好", "https://s/?q=", "0"), "https://s/?q=%E4%BD%A0%E5%A5%BD");
        assert!(normalize_input(START_URL, "x", "0").starts_with("data:text/html"));
        assert!(start_page_html("Cmd", "9.9.9").contains("版本 9.9.9"));
    }
}