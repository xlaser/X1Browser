//! 清理白名单：按域名匹配，用于「清空历史 / 清除 Cookie 与缓存」时保留指定站点。
//!
//! 规则（空白、逗号、分号、换行分隔，大小写不敏感）：
//! - `example.com`：只匹配该域名本身；
//! - `*.example.com`：匹配 example.com 及其所有子域名（含多级）。

/// 把用户输入拆成规范化规则（小写、去前导点、去端口、去末尾点）
pub fn parse(list: &str) -> Vec<String> {
    list.split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .map(normalize)
        .filter(|s| !s.is_empty())
        .collect()
}

fn normalize(s: &str) -> String {
    let mut s = s.trim().to_lowercase();
    // 允许用户直接粘贴 URL，只取 host 部分
    if let Some(i) = s.find("://") {
        s = s[i + 3..].to_string();
    }
    if let Some(i) = s.find('/') {
        s = s[..i].to_string();
    }
    // 去端口（IPv6 字面量不处理，白名单面向域名）
    if let Some(i) = s.rfind(':') {
        if !s.contains(']') {
            s = s[..i].to_string();
        }
    }
    while s.starts_with('.') {
        s.remove(0);
    }
    while s.ends_with('.') {
        s.pop();
    }
    s
}

/// 网址 → 域名（小写、去端口）
pub fn url_host(url: &str) -> String {
    normalize(url)
}

/// 判断域名是否命中白名单
pub fn host_allowed(host: &str, rules: &[String]) -> bool {
    let host = normalize(host);
    if host.is_empty() {
        return false;
    }
    for rule in rules {
        if let Some(base) = rule.strip_prefix("*.") {
            if host == base || host.ends_with(&format!(".{base}")) {
                return true;
            }
        } else if host == *rule {
            return true;
        }
    }
    false
}

pub fn url_allowed(url: &str, rules: &[String]) -> bool {
    host_allowed(&url_host(url), rules)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_covers_subdomains_and_root() {
        let rules = parse("*.163.com");
        assert!(host_allowed("163.com", &rules));
        assert!(host_allowed("www.163.com", &rules));
        assert!(host_allowed("a.b.163.com", &rules));
        assert!(!host_allowed("not163.com", &rules));
        assert!(!host_allowed("163.com.evil.com", &rules));
        assert!(!host_allowed("example.com", &rules));
    }

    #[test]
    fn bare_domain_is_exact() {
        let rules = parse("163.com");
        assert!(host_allowed("163.com", &rules));
        assert!(!host_allowed("www.163.com", &rules));
    }

    #[test]
    fn mixed_rules_and_input_normalization() {
        let rules = parse(" Example.COM, *.atcoder.jp; https://DeepSeek.com/ \nlocalhost:8080");
        assert!(host_allowed("example.com", &rules));
        assert!(host_allowed("x.atcoder.jp", &rules));
        assert!(host_allowed("deepseek.com", &rules));
        assert!(host_allowed("localhost", &rules));
        assert!(!host_allowed("other.com", &rules));
    }

    #[test]
    fn url_matching() {
        let rules = parse("*.163.com");
        assert!(url_allowed("https://www.163.com/dy/article/x.html", &rules));
        assert!(url_allowed("http://163.com/", &rules));
        assert!(!url_allowed("https://www.deepseek.com/", &rules));
    }

    #[test]
    fn empty_rules_retain_nothing() {
        let rules = parse("");
        assert!(!url_allowed("https://example.com/", &rules));
    }
}
