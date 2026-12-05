//! ABP（Adblock Plus / uBlock Origin）规则 → WebKit 内容拦截器 JSON。
//! 纯逻辑：解析、映射、去重、裁剪、统计。WebKit 侧只负责编译和挂载。
//!
//! 支持：`||domain^` 域名锚定、`*`/`^` 通配、资源类型与 first/third-party 选项、
//! `domain=` 限定、`@@` 例外、`##selector` 元素隐藏（含域名限定）。
//! 不支持（丢弃并计入统计）：`##+js(...)` 等脚本注入规则、`redirect`/`replace`/`csp`
//! 等无法映射的选项、`#@#`/`#?#`。

use std::collections::HashSet;

/// 设置里「规则订阅」的默认值（空格分隔）
pub const DEFAULT_SUBSCRIPTIONS: &str = "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters.txt https://easylist.to/easylist/easylist.txt https://easylist-downloads.adblockplus.org/easyprivacy.txt https://easylist-downloads.adblockplus.org/easylistchina.txt";

/// 内容拦截器规则总数上限：编译有上限，且启动速度优先
pub const MAX_RULES: usize = 150_000;

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    pub block: usize,
    pub exception: usize,
    pub hide: usize,
    pub dropped: usize,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Compiled {
    pub rules: Vec<Rule>,
    pub stats: Stats,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Rule {
    pub trigger: Trigger,
    pub action: Action,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Trigger {
    pub url_filter: String,
    pub resource_type: Vec<&'static str>,
    pub load_type: Vec<&'static str>,
    pub if_domain: Vec<String>,
    pub unless_domain: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Action {
    Block,
    IgnorePreviousRules,
    CssDisplayNone(String),
}

/// Safari 的内容拦截器不允许同一条规则同时带 if-domain 和 unless-domain
fn usable(rule: &Rule) -> bool {
    rule.trigger.if_domain.is_empty() || rule.trigger.unless_domain.is_empty()
}

/// 把若干 ABP 规则文本（订阅 + 自定义）编译成内容拦截器规则
pub fn compile(sources: &[&str]) -> Compiled {
    let mut stats = Stats::default();
    let mut blocks = Vec::new();
    let mut hides = Vec::new();
    let mut exceptions = Vec::new();

    for text in sources {
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
                continue;
            }
            // 元素隐藏例外 / uBO 扩展语法：不支持
            if line.contains("#@#") || line.contains("#?#") {
                stats.dropped += 1;
                continue;
            }
            if let Some(pos) = line.find("##") {
                match parse_hide(&line[..pos], &line[pos + 2..]) {
                    Some(rule) if usable(&rule) => {
                        hides.push(rule);
                        stats.hide += 1;
                    }
                    _ => stats.dropped += 1,
                }
                continue;
            }
            match parse_network(line) {
                Some((rule, false)) if usable(&rule) => {
                    blocks.push(rule);
                    stats.block += 1;
                }
                Some((rule, true)) if usable(&rule) => {
                    exceptions.push(rule);
                    stats.exception += 1;
                }
                _ => stats.dropped += 1,
            }
        }
    }

    // 去重；顺序：拦截 → 隐藏 → 例外（拦截器按顺序求值，例外放最后才能豁免前面）
    let mut seen = HashSet::new();
    let mut rules = Vec::with_capacity(blocks.len() + hides.len() + exceptions.len());
    for rule in blocks.into_iter().chain(hides).chain(exceptions) {
        if seen.insert(rule.clone()) {
            rules.push(rule);
        }
    }

    // 裁剪：例外规则全保留，其余按上限截断
    if rules.len() > MAX_RULES {
        let exceptions = rules
            .iter()
            .filter(|r| r.action == Action::IgnorePreviousRules)
            .count()
            .min(MAX_RULES);
        let room = MAX_RULES - exceptions;
        let mut kept = Vec::with_capacity(MAX_RULES);
        let mut others = 0usize;
        for rule in rules {
            if rule.action == Action::IgnorePreviousRules {
                kept.push(rule);
            } else if others < room {
                kept.push(rule);
                others += 1;
            }
        }
        rules = kept;
    }

    Compiled { rules, stats }
}

fn parse_hide(domains: &str, selector: &str) -> Option<Rule> {
    let selector = selector.trim();
    if selector.is_empty()
        || selector.starts_with("+js(")
        || selector.starts_with('^')
        || selector.contains(":style(")
        || selector.contains(":remove(")
        || selector.contains(":upward(")
        || selector.contains(":has-text(")
        || selector.contains(":matches-")
    {
        return None;
    }
    let (if_domain, unless_domain) = parse_domains(domains)?;
    Some(Rule {
        trigger: Trigger {
            url_filter: ".*".to_string(),
            if_domain,
            unless_domain,
            ..Trigger::default()
        },
        action: Action::CssDisplayNone(selector.to_string()),
    })
}

/// 合法的内容拦截器域名：只允许字母数字、点和连字符（含 * 的通配域名不支持）
fn valid_domain(d: &str) -> bool {
    !d.is_empty()
        && d.contains('.')
        && d.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// 解析域名限定；出现不支持的域名时返回 None（该条规则整体丢弃，避免退化成全局规则）
/// WebKit 的 if-domain 裸域名不匹配子域名，必须额外加 `*domain`（实测：
/// `*a.com` 匹配 www.a.com；`*.a.com` 不匹配）。这里统一展开成两种形式。
fn push_domain(list: &mut Vec<String>, domain: &str) {
    if !list.iter().any(|x| x == domain) {
        list.push(domain.to_string());
    }
    let wildcard = format!("*{domain}");
    if !list.iter().any(|x| *x == wildcard) {
        list.push(wildcard);
    }
}

fn parse_domains(prefix: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut if_domain = Vec::new();
    let mut unless_domain = Vec::new();
    for part in prefix.split([',', '|']) {
        let d = part.trim();
        if d.is_empty() {
            continue;
        }
        match d.strip_prefix('~') {
            Some(neg) if !neg.is_empty() => {
                if !valid_domain(neg) {
                    return None;
                }
                push_domain(&mut unless_domain, neg);
            }
            _ => {
                if !valid_domain(d) {
                    return None;
                }
                push_domain(&mut if_domain, d);
            }
        }
    }
    Some((if_domain, unless_domain))
}

fn parse_network(line: &str) -> Option<(Rule, bool)> {
    let (pattern, options) = match line.split_once('$') {
        Some((p, o)) => (p, Some(o)),
        None => (line, None),
    };
    let (pattern, exception) = match pattern.strip_prefix("@@") {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let url_filter = pattern_to_filter(pattern)?;
    let (resource_type, load_type, if_domain, unless_domain) = parse_options(options)?;
    let action = if exception {
        Action::IgnorePreviousRules
    } else {
        Action::Block
    };
    Some((
        Rule {
            trigger: Trigger {
                url_filter,
                resource_type,
                load_type,
                if_domain,
                unless_domain,
            },
            action,
        },
        exception,
    ))
}

fn pattern_to_filter(pattern: &str) -> Option<String> {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern == "*" {
        return None;
    }
    let mut out = String::new();
    if let Some(rest) = pattern.strip_prefix("||") {
        // 域名锚定：||example.com^ / ||example.com/path
        let end = rest.find(['^', '/']).unwrap_or(rest.len());
        let domain = &rest[..end];
        if domain.is_empty() || !domain.contains('.') {
            return None;
        }
        out.push_str("^https?://([^/]+\\.)?");
        escape_into(&mut out, domain);
        let tail = &rest[end..];
        if tail.is_empty() {
            out.push_str("[/:?]");
        } else if let Some(path) = tail.strip_prefix('^') {
            out.push_str("[/:?]");
            escape_pattern_tail(&mut out, path);
        } else {
            escape_pattern_tail(&mut out, tail);
        }
    } else if let Some(rest) = pattern.strip_prefix('|') {
        out.push('^');
        escape_pattern_tail(&mut out, rest);
    } else {
        out.push_str(".*");
        escape_pattern_tail(&mut out, pattern);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// ABP 的 `*` 和 `^` 转成正则；其余字符转义
fn escape_pattern_tail(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '*' => out.push_str(".*"),
            '^' => out.push_str("[/:?=&]"),
            c => push_escaped(out, c),
        }
    }
}

fn escape_into(out: &mut String, s: &str) {
    for c in s.chars() {
        push_escaped(out, c);
    }
}

fn push_escaped(out: &mut String, c: char) {
    if matches!(
        c,
        '.' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\' | '^' | '$' | '*'
    ) {
        out.push('\\');
    }
    out.push(c);
}

#[allow(clippy::type_complexity)]
fn parse_options(
    options: Option<&str>,
) -> Option<(Vec<&'static str>, Vec<&'static str>, Vec<String>, Vec<String>)> {
    let mut resource_type = Vec::new();
    let mut load_type = Vec::new();
    let mut if_domain = Vec::new();
    let mut unless_domain = Vec::new();
    let Some(options) = options else {
        return Some((resource_type, load_type, if_domain, unless_domain));
    };
    for opt in options.split(',') {
        let opt = opt.trim();
        if opt.is_empty() {
            continue;
        }
        match opt {
            "first-party" => load_type.push("first-party"),
            "third-party" => load_type.push("third-party"),
            "script" => resource_type.push("script"),
            "image" => resource_type.push("image"),
            "stylesheet" | "css" => resource_type.push("style-sheet"),
            "font" => resource_type.push("font"),
            "media" => resource_type.push("media"),
            "document" => resource_type.push("document"),
            // fetch/XHR（内容拦截器里归为 raw）
            "xmlhttprequest" | "xhr" | "other" => resource_type.push("raw"),
            opt if opt.starts_with("domain=") => {
                let (mut if_d, mut un_d) = parse_domains(&opt["domain=".len()..])?;
                if_domain.append(&mut if_d);
                unless_domain.append(&mut un_d);
            }
            // 不能映射的选项（redirect/replace/csp/important/popup、subdocument/websocket/ping、~ 否定选项）
            _ => return None,
        }
    }
    resource_type.sort_unstable();
    resource_type.dedup();
    load_type.sort_unstable();
    load_type.dedup();
    Some((resource_type, load_type, if_domain, unless_domain))
}

impl Action {
    fn to_json(&self) -> String {
        match self {
            Action::Block => r#"{"type":"block"}"#.to_string(),
            Action::IgnorePreviousRules => r#"{"type":"ignore-previous-rules"}"#.to_string(),
            Action::CssDisplayNone(selector) => format!(
                r#"{{"type":"css-display-none","selector":{}}}"#,
                json_string(selector)
            ),
        }
    }
}

impl Trigger {
    fn to_json(&self) -> String {
        let mut parts = vec![format!(r#""url-filter":{}"#, json_string(&self.url_filter))];
        if !self.resource_type.is_empty() {
            parts.push(format!(
                r#""resource-type":[{}]"#,
                self.resource_type
                    .iter()
                    .map(|s| format!(r#""{s}""#))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        if !self.load_type.is_empty() {
            parts.push(format!(
                r#""load-type":[{}]"#,
                self.load_type
                    .iter()
                    .map(|s| format!(r#""{s}""#))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        if !self.if_domain.is_empty() {
            parts.push(format!(
                r#""if-domain":[{}]"#,
                self.if_domain
                    .iter()
                    .map(|s| json_string(s))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        if !self.unless_domain.is_empty() {
            parts.push(format!(
                r#""unless-domain":[{}]"#,
                self.unless_domain
                    .iter()
                    .map(|s| json_string(s))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        format!("{{{}}}", parts.join(","))
    }
}

impl Rule {
    pub fn to_json(&self) -> String {
        format!(
            r#"{{"trigger":{},"action":{}}}"#,
            self.trigger.to_json(),
            self.action.to_json()
        )
    }
}

/// 编译结果 → 内容拦截器 JSON
pub fn rules_to_json(rules: &[Rule]) -> String {
    let mut out = String::from("[");
    for (i, rule) in rules.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&rule.to_json());
    }
    out.push(']');
    out
}

fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_anchor() {
        let c = compile(&["||ads.example.com^"]);
        assert_eq!(c.rules.len(), 1);
        assert_eq!(
            c.rules[0].trigger.url_filter,
            "^https?://([^/]+\\.)?ads\\.example\\.com[/:?]"
        );
        assert_eq!(c.rules[0].action, Action::Block);
    }

    #[test]
    fn domain_anchor_with_path() {
        let c = compile(&["||cdn.example.com/js/ad.js"]);
        assert_eq!(
            c.rules[0].trigger.url_filter,
            "^https?://([^/]+\\.)?cdn\\.example\\.com/js/ad\\.js"
        );
    }

    #[test]
    fn options_map() {
        let c = compile(&["||t.example^$third-party,script,image"]);
        let t = &c.rules[0].trigger;
        assert_eq!(t.load_type, vec!["third-party"]);
        assert_eq!(t.resource_type, vec!["image", "script"]);
    }

    #[test]
    fn domain_option() {
        let c = compile(&["/ad.js$domain=a.com"]);
        assert_eq!(c.rules[0].trigger.if_domain, vec!["a.com", "*a.com"]);
        assert!(c.rules[0].trigger.unless_domain.is_empty());
    }

    #[test]
    fn both_domain_limits_dropped() {
        // Safari 不允许同一条规则同时带 if-domain 和 unless-domain
        let c = compile(&[
            "/ad.js$domain=a.com|~b.a.com",
            "example.com,~sub.example.com##.ad",
            "@@||x.com^$domain=a.com|~b.a.com",
        ]);
        assert!(c.rules.is_empty());
        assert_eq!(c.stats.dropped, 3);
    }

    #[test]
    fn exceptions_come_last() {
        let c = compile(&["||ads.example^", "@@||ads.example/ok.js$script"]);
        assert_eq!(c.rules.len(), 2);
        assert_eq!(c.rules[0].action, Action::Block);
        assert_eq!(c.rules[1].action, Action::IgnorePreviousRules);
        assert_eq!(c.rules[1].trigger.resource_type, vec!["script"]);
    }

    #[test]
    fn element_hiding() {
        let c = compile(&["##.ad-banner", "example.com##.ad"]);
        assert_eq!(
            c.rules[0].action,
            Action::CssDisplayNone(".ad-banner".into())
        );
        assert!(c.rules[0].trigger.if_domain.is_empty());
        assert_eq!(c.rules[1].trigger.if_domain, vec!["example.com", "*example.com"]);
        assert!(c.rules[1].trigger.unless_domain.is_empty());
        let json = rules_to_json(&c.rules);
        assert!(json.contains(r#""selector":".ad-banner""#));
    }

    #[test]
    fn wildcard_domain_dropped() {
        let c = compile(&[
            "~vipbox.*##.ad",
            "||x.com^$domain=a.com|b.*",
            "example.com##.ok",
        ]);
        assert_eq!(c.rules.len(), 1);
        assert_eq!(c.stats.dropped, 2);
    }

    #[test]
    fn unsupported_dropped() {
        let c = compile(&[
            "##+js(set-constant, foo, 1)",
            "||x.com^$redirect=noop.js",
            "||y.com^$replace=/a/b/",
            "example.com#@#.ad",
            "##.ok",
        ]);
        assert_eq!(c.rules.len(), 1);
        assert_eq!(c.stats.dropped, 4);
        assert_eq!(c.stats.hide, 1);
    }

    #[test]
    fn dedup_and_stats() {
        let c = compile(&["||a.com^", "||a.com^", "##.x"]);
        assert_eq!(c.rules.len(), 2);
        assert_eq!(c.stats.block, 2);
        assert_eq!(c.stats.hide, 1);
    }

    #[test]
    fn json_escaping_and_shape() {
        let c = compile(&[r#"##div[data-x="a\b"]"#]);
        let json = rules_to_json(&c.rules);
        assert!(json.starts_with('['));
        assert!(json.ends_with(']'));
        assert!(json.contains(r#"\"a\\b\""#));
    }

    #[test]
    fn comments_and_unknown_lines() {
        let c = compile(&["! comment", "[Adblock Plus 2.0]", "", "||ok.com^"]);
        assert_eq!(c.rules.len(), 1);
        assert_eq!(c.stats.dropped, 0);
    }
}
