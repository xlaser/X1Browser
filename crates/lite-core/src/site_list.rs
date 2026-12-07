//! 站点列表的录入规则（各平台共用）：设置页的「兼容站点」「清理白名单」编辑框都经过这里。
//!
//! 用户输入的文字 → 规范的站点列表：
//! - 中文标点 `，`、`；`、`、` 和空白、`,`、`;` 都是分隔符；
//! - 可以直接粘贴网址：只留主机名（小写，去掉协议、路径、端口、帐号信息，以及 `?`、`#` 之后的部分）；
//! - 保留开头的 `*.`（通配子域名）；
//! - 不像主机名的丢掉；已有的不重复，保留首次出现的顺序。

use crate::whitelist;

/// 编辑框最多显示的行数，再多就在框内滚动
pub const MAX_ROWS: usize = 5;

/// 用户输入的文字 → 规范的站点列表（去重，保留首次出现的顺序）
pub fn parse_input(text: &str) -> Vec<String> {
    let text: String = text
        .chars()
        .map(|c| {
            if matches!(c, '，' | '；' | '、') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut out: Vec<String> = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let Some(site) = clean(raw) else { continue };
        if !out.contains(&site) {
            out.push(site);
        }
    }
    out
}

/// 一段输入 → 规范的站点；不像主机名的返回 `None`
fn clean(raw: &str) -> Option<String> {
    // 只要 `?`、`#` 之前的部分
    let head = raw.split(['?', '#']).next().unwrap_or("").trim();
    // 带协议的网址：去掉 `://` 与最后一个 `@` 之间的帐号信息
    let stripped = match head.find("://") {
        Some(i) => match head[i + 3..].rfind('@') {
            Some(at) => format!("{}{}", &head[..i + 3], &head[i + 3 + at + 1..]),
            None => head.to_string(),
        },
        None => head.to_string(),
    };
    let site = whitelist::parse(&stripped).into_iter().next()?;
    let bare = site.strip_prefix("*.").unwrap_or(&site);
    let looks_like_host = !bare.is_empty()
        && bare
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    looks_like_host.then_some(site)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_punctuation_works_as_a_separator() {
        assert_eq!(
            parse_input("a.com b.com,c.com;d.com，e.com；f.com、g.com\nh.com"),
            ["a.com", "b.com", "c.com", "d.com", "e.com", "f.com", "g.com", "h.com"]
        );
    }

    #[test]
    fn pasted_urls_keep_only_the_host() {
        assert_eq!(
            parse_input("https://AtCoder.jp/contests?lang=ja"),
            ["atcoder.jp"]
        );
        assert_eq!(parse_input("example.com:8080/x"), ["example.com"]);
        assert_eq!(parse_input("Example.COM#top"), ["example.com"]);
        assert_eq!(parse_input("example.com?lang=ja"), ["example.com"]);
    }

    #[test]
    fn credentials_are_dropped_from_urls() {
        assert_eq!(
            parse_input("https://user:pass@example.com/"),
            ["example.com"]
        );
    }

    #[test]
    fn wildcard_prefix_is_kept() {
        assert_eq!(parse_input("*.163.com"), ["*.163.com"]);
    }

    #[test]
    fn text_that_is_not_a_host_is_dropped() {
        assert!(parse_input("不是域名 a@b.com bar!").is_empty());
        assert!(parse_input("* *. .").is_empty());
        assert!(parse_input("   ").is_empty());
    }

    #[test]
    fn duplicates_keep_the_first_occurrence_and_order() {
        assert_eq!(parse_input("b.com a.com B.com"), ["b.com", "a.com"]);
    }

    #[test]
    fn saved_text_reads_back_as_the_same_list() {
        let list = parse_input("AtCoder.jp, *.163.com; https://github.com/x");
        assert_eq!(whitelist::parse(&list.join(" ")), list);
    }
}
