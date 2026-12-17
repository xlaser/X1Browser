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

/// 内置的补充隐藏规则：订阅规则没跟上的地方补一下。
/// bilibili 的卡片广告是「普通视频卡片里放一个 cm.bilibili.com 的跳转链」——订阅规则只藏了链本身，
/// 整张卡片还占着网格的位置，看起来像视频预览图被过滤空了；用 :has() 把整张卡一起藏掉。
/// 和订阅、自定义规则一起编译（标准 ABP 语法）。
pub const QUICK_FIXES: &str = "! 内置补充规则\n\
bilibili.com##.bili-video-card:has(a[href*=\"cm.bilibili.com\"][data-target-url]:not([data-target-url*=\".bilibili.com/\"]))\n";

/// 请求的大类：和设置里的「过滤类型」一一对应。
/// 两个壳各自把引擎的请求种类映射到这几类上（图片 / 脚本 / 音视频 / 其它）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestType {
    Image,
    Script,
    Media,
    Other,
}

/// 广告过滤的类型开关：哪些请求类型参与过滤，元素隐藏开不开（两个壳共用同一份定义和存法）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterTypes {
    pub image: bool,
    pub script: bool,
    pub media: bool,
    /// 接口（XHR/fetch）、样式表、字体、页面文档等其它请求
    pub other: bool,
    /// 页面元素隐藏（`##` 规则）
    pub hide: bool,
}

impl FilterTypes {
    pub const fn all() -> Self {
        FilterTypes { image: true, script: true, media: true, other: true, hide: true }
    }

    pub const fn none() -> Self {
        FilterTypes { image: false, script: false, media: false, other: false, hide: false }
    }

    pub fn is_all(&self) -> bool {
        *self == Self::all()
    }

    /// 还有没有可拦的请求类型
    pub fn any_network(&self) -> bool {
        self.image || self.script || self.media || self.other
    }

    /// 这种请求还拦不拦
    pub fn allows(&self, kind: RequestType) -> bool {
        match kind {
            RequestType::Image => self.image,
            RequestType::Script => self.script,
            RequestType::Media => self.media,
            RequestType::Other => self.other,
        }
    }

    /// 从设置文件里的 `image,script,media,other,hide` 还原；写 `all` 算全开，认不出的词忽略
    pub fn from_list(text: &str) -> Self {
        let mut t = Self::none();
        for word in text.split(|c: char| c == ',' || c.is_whitespace()) {
            match word {
                "all" => return Self::all(),
                "image" => t.image = true,
                "script" => t.script = true,
                "media" => t.media = true,
                "other" => t.other = true,
                "hide" => t.hide = true,
                _ => {}
            }
        }
        t
    }

    /// 写回设置文件：启用的类型，逗号分隔（全关是空串）
    pub fn to_list(&self) -> String {
        let mut out = Vec::new();
        if self.image {
            out.push("image");
        }
        if self.script {
            out.push("script");
        }
        if self.media {
            out.push("media");
        }
        if self.other {
            out.push("other");
        }
        if self.hide {
            out.push("hide");
        }
        out.join(",")
    }
}

impl Default for FilterTypes {
    fn default() -> Self {
        Self::all()
    }
}

/// 页面是不是在广告过滤白名单里（这些站点整个不过滤）。
/// `example.com` 和 `*.example.com` 都匹配该域名及其子域名（像 uBO 的站点白名单）；
/// 参数可以是网址或主机名；空列表谁都不命中。
pub fn whitelisted(page: &str, list: &str) -> bool {
    let host = crate::whitelist::url_host(page);
    if host.is_empty() {
        return false;
    }
    crate::whitelist::parse(list).iter().any(|rule| {
        let base = rule.strip_prefix("*.").unwrap_or(rule);
        !base.is_empty() && (host == base || host.strip_suffix(base).is_some_and(|head| head.ends_with('.')))
    })
}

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
            // 元素隐藏例外：不支持
            if line.contains("#@#") {
                stats.dropped += 1;
                continue;
            }
            // 扩展元素隐藏（`#?#`）：`:-abp-has()` 换成现代浏览器的 `:has()`，其余扩展伪类不支持
            if let Some(pos) = line.find("#?#") {
                match parse_extended_hide(&line[..pos], &line[pos + 3..]) {
                    Some(rule) if usable(&rule) => {
                        hides.push(rule);
                        stats.hide += 1;
                    }
                    _ => stats.dropped += 1,
                }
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
    hide_rule(domains, selector)
}

/// `#?#` 扩展隐藏规则：只认能换成标准 CSS 的 `:-abp-has(...)`（→ `:has(...)`）；
/// `:-abp-contains`、`:xpath` 等映射不了的整条丢掉
fn parse_extended_hide(domains: &str, selector: &str) -> Option<Rule> {
    let selector = selector.trim();
    if selector.is_empty() {
        return None;
    }
    let selector = selector.replace(":-abp-has(", ":has(");
    if selector.contains(":-abp-")
        || selector.contains(":style(")
        || selector.contains(":remove(")
        || selector.contains(":upward(")
        || selector.contains(":has-text(")
        || selector.contains(":matches-")
        || selector.contains(":xpath(")
    {
        return None;
    }
    hide_rule(domains, &selector)
}

fn hide_rule(domains: &str, selector: &str) -> Option<Rule> {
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

/// 把类型开关和白名单应用到编译结果上，给 WKContentRuleList 这类「只认规则、不认运行时开关」的引擎用：
/// - 关掉「隐藏页面元素」：去掉元素隐藏规则；
/// - 关掉某种请求类型：在最后追加一条 ignore-previous-rules，只针对该类型的请求（让前面的拦截规则对它不生效）；
/// - 白名单站点：网络规则在最后追加一条按域名匹配的 ignore-previous-rules；隐藏规则直接跳过白名单站点
///   （网络请求的 ignore-previous-rules 管不到 css-display-none，白名单得在隐藏规则上单独处理）。
/// 输出顺序保持「拦截 → 隐藏 → 例外」，追加的规则都放在最后。
pub fn apply_controls(rules: &[Rule], types: FilterTypes, whitelist: &str) -> Vec<Rule> {
    // 白名单域名（去掉 *. 前缀；`example.com` 按域名 + 子域名处理）
    let white: Vec<String> = crate::whitelist::parse(whitelist)
        .iter()
        .map(|r| r.strip_prefix("*.").unwrap_or(r).to_string())
        .filter(|d| valid_domain(d))
        .collect();
    let mut out: Vec<Rule> = Vec::with_capacity(rules.len());
    for rule in rules {
        match &rule.action {
            Action::CssDisplayNone(_) => {
                if !types.hide || white.is_empty() {
                    if types.hide {
                        out.push(rule.clone());
                    }
                    continue;
                }
                if rule.trigger.if_domain.is_empty() {
                    // 通用隐藏规则：把白名单写进 unless_domain（同一条规则不能又 if 又 unless）
                    let mut r = rule.clone();
                    for w in &white {
                        push_domain(&mut r.trigger.unless_domain, w);
                    }
                    out.push(r);
                } else {
                    // 限定域名的隐藏规则：把白名单覆盖到的域名从 if_domain 里剔掉；
                    // 白名单是其中某个域名的子域名时无法用 unless 表达，整条丢掉
                    let bases: Vec<String> = {
                        let mut seen: Vec<String> = Vec::new();
                        for d in &rule.trigger.if_domain {
                            let b = d.strip_prefix('*').unwrap_or(d).to_string();
                            if !seen.contains(&b) {
                                seen.push(b);
                            }
                        }
                        seen
                    };
                    if bases.iter().any(|b| white.iter().any(|w| w != b && w.ends_with(&format!(".{b}")))) {
                        continue;
                    }
                    let kept: Vec<String> = bases.iter().filter(|b| !white.contains(b)).cloned().collect();
                    if kept.is_empty() {
                        continue;
                    }
                    let mut r = rule.clone();
                    r.trigger.if_domain = Vec::new();
                    for b in &kept {
                        push_domain(&mut r.trigger.if_domain, b);
                    }
                    out.push(r);
                }
            }
            _ => out.push(rule.clone()),
        }
    }
    // 关掉的请求类型：一条 ignore-previous-rules 带上这些 resource-type
    let mut types_off: Vec<&'static str> = Vec::new();
    if !types.image {
        types_off.push("image");
    }
    if !types.script {
        types_off.push("script");
    }
    if !types.media {
        types_off.push("media");
    }
    if !types.other {
        types_off.extend(["document", "style-sheet", "font", "raw", "svg-document", "popup"]);
    }
    if !types_off.is_empty() {
        out.push(Rule {
            trigger: Trigger { url_filter: ".*".into(), resource_type: types_off, ..Trigger::default() },
            action: Action::IgnorePreviousRules,
        });
    }
    // 白名单站点：所有请求都放过（放在最后，盖过前面的拦截规则）
    if !white.is_empty() {
        let mut if_domain = Vec::new();
        for w in &white {
            push_domain(&mut if_domain, w);
        }
        out.push(Rule {
            trigger: Trigger { url_filter: ".*".into(), if_domain, ..Trigger::default() },
            action: Action::IgnorePreviousRules,
        });
    }
    out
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

    #[test]
    fn filter_types_round_trip_and_allow() {
        let all = FilterTypes::all();
        assert!(all.is_all() && all.any_network());
        assert_eq!(all.to_list(), "image,script,media,other,hide");
        assert_eq!(FilterTypes::from_list(&all.to_list()), all);
        assert_eq!(FilterTypes::from_list("all"), all);
        assert_eq!(FilterTypes::from_list(""), FilterTypes::none());
        assert!(!FilterTypes::none().any_network());
        let t = FilterTypes::from_list("image,hide");
        assert_eq!((t.image, t.script, t.media, t.other, t.hide), (true, false, false, false, true));
        assert!(t.allows(RequestType::Image) && !t.allows(RequestType::Script) && !t.allows(RequestType::Other));
        // 认不出的词忽略
        assert_eq!(FilterTypes::from_list("image,bogus").to_list(), "image");
    }

    #[test]
    fn site_whitelist_covers_the_domain_and_its_subdomains() {
        assert!(whitelisted("https://www.bilibili.com/video/BV1", "bilibili.com"));
        assert!(whitelisted("https://bilibili.com/", "bilibili.com"));
        assert!(whitelisted("https://search.bilibili.com/all", "*.bilibili.com"));
        assert!(whitelisted("https://live.bilibili.com/1", "bilibili.com"));
        assert!(!whitelisted("https://notbilibili.com/", "bilibili.com"));
        assert!(!whitelisted("https://bilibili.com.evil.com/", "bilibili.com"));
        assert!(!whitelisted("https://example.com/", ""));
        assert!(whitelisted("https://example.com/", "foo.com example.com"));
        assert!(!whitelisted("about:blank", "bilibili.com"));
    }

    #[test]
    fn extended_hide_rules_translate_abp_has_and_drop_the_rest() {
        let c = compile(&[
            "bilibili.com#?#.video-card-common:-abp-has(> .card-pic > a[href*=\"cm.bilibili.com\"])",
            "example.com#?#div:-abp-contains(广告)",
            "example.com#?#div:has(> .ad)",
        ]);
        assert_eq!(c.stats.hide, 2);
        assert_eq!(c.stats.dropped, 1);
        let selector = match &c.rules[0].action {
            Action::CssDisplayNone(s) => s.clone(),
            _ => panic!(),
        };
        assert_eq!(selector, ".video-card-common:has(> .card-pic > a[href*=\"cm.bilibili.com\"])");
        assert_eq!(c.rules[0].trigger.if_domain, vec!["bilibili.com", "*bilibili.com"]);
    }

    #[test]
    fn apply_controls_filters_hide_and_appends_type_and_whitelist_exceptions() {
        let c = compile(&[
            "||ads.example.com^",
            "||img.example.com^$image",
            "##.ad",
            "example.com##.x",
            "news.com##.y",
        ]);
        // 全开、无白名单：原样
        assert_eq!(apply_controls(&c.rules, FilterTypes::all(), ""), c.rules);
        // 关掉元素隐藏：隐藏规则全去掉，网络规则原样
        let no_hide = apply_controls(&c.rules, FilterTypes { hide: false, ..FilterTypes::all() }, "");
        assert_eq!(no_hide.len(), 2);
        assert!(no_hide.iter().all(|r| !matches!(r.action, Action::CssDisplayNone(_))));
        // 关掉图片：末尾多一条只针对 image 的 ignore-previous-rules
        let no_img = apply_controls(&c.rules, FilterTypes { image: false, ..FilterTypes::all() }, "");
        let last = no_img.last().unwrap();
        assert_eq!(last.action, Action::IgnorePreviousRules);
        assert_eq!(last.trigger.resource_type, vec!["image"]);
        // 白名单：通用隐藏规则加 unless_domain；限定域名的隐藏规则按域名剔除；末尾加域名豁免
        let wl = apply_controls(&c.rules, FilterTypes::all(), "bilibili.com example.com");
        let generic = wl.iter().find(|r| matches!(&r.action, Action::CssDisplayNone(s) if s == ".ad")).unwrap();
        assert_eq!(generic.trigger.unless_domain, vec!["bilibili.com", "*bilibili.com", "example.com", "*example.com"]);
        // example.com 的隐藏规则被剔掉；news.com 的还在
        assert!(!wl.iter().any(|r| matches!(&r.action, Action::CssDisplayNone(s) if s == ".x")));
        assert!(wl.iter().any(|r| matches!(&r.action, Action::CssDisplayNone(s) if s == ".y")));
        let last = wl.last().unwrap();
        assert_eq!(last.action, Action::IgnorePreviousRules);
        assert_eq!(last.trigger.if_domain, vec!["bilibili.com", "*bilibili.com", "example.com", "*example.com"]);
        // 关掉其它请求：带全套非 image/script/media 的 resource-type
        let no_other = apply_controls(&c.rules, FilterTypes { other: false, ..FilterTypes::all() }, "");
        let last = no_other.last().unwrap();
        assert!(last.trigger.resource_type.contains(&"document") && last.trigger.resource_type.contains(&"raw"));
        assert!(!last.trigger.resource_type.contains(&"image"));
    }

    #[test]
    fn quick_fixes_hide_whole_bilibili_ad_cards() {
        let c = compile(&[QUICK_FIXES]);
        assert_eq!(c.rules.len(), 1);
        assert_eq!(c.stats.hide, 1);
        let Action::CssDisplayNone(selector) = &c.rules[0].action else { panic!() };
        assert!(selector.starts_with(".bili-video-card:has(a[href*=\"cm.bilibili.com\"][data-target-url]"), "{selector}");
        assert_eq!(c.rules[0].trigger.if_domain, vec!["bilibili.com", "*bilibili.com"]);
    }
}
