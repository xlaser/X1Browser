//! 广告过滤：订阅规则（Adblock Plus 语法）和自定义规则的下载与缓存，以及拦到页面上。
//!
//! 规则先交给 lite-core 的 `adblock::compile`（各平台共用的解析：拦截 / 例外 / 隐藏，资源类型、
//! 第一 / 第三方、域名限定），这边拿着编译结果自己匹配：
//! - 网络请求：WebView2 每发一个请求先问一次壳（[`should_block`]），匹配上拦截规则的直接回一个
//!   空响应，例外规则放行。为了不挨个试几万条，规则按域名、按模式里的词建了索引（见 [`Index`]）；
//! - 元素隐藏：每个文档开始时注入一段样式（[`cosmetic_script`]）。
//!
//! 设置里点「更新规则」→ 后台线程把各个订阅下载到配置目录的 adblock/sub-N.txt，
//! 连同自定义规则 adblock/custom.txt 编译好换上。某个订阅下不下来不算整体失败：
//! 沿用上次下好的那一份，错误写在状态里。

use lite_core::adblock::{Action, Compiled, Rule, Trigger};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_RESOURCE_CONTEXT;

/// 缓存记下的格式版本：规则的用法变了就换一个，旧的记录不再认
const META_VERSION: &str = "v1";
/// 连接、发送、等待响应各给多久
const TIMEOUT: Duration = Duration::from_secs(30);
/// 用户代理：订阅服务器认得出是谁在拉规则
const USER_AGENT: &str = "X1Browser/0.1 (adblock)";

#[derive(Clone)]
struct State {
    /// 上次更新完成的时刻（Unix 秒）
    updated: Option<u64>,
    error: Option<String>,
    /// 各份订阅 + 自定义规则合起来，去掉注释和空行之后的行数
    count: usize,
}

static STATE: Mutex<State> = Mutex::new(State { updated: None, error: None, count: 0 });
static RUNNING: AtomicBool = AtomicBool::new(false);

/// 规则目录（配置目录下的 adblock）
fn rules_dir() -> std::path::PathBuf {
    lite_core::paths::config_dir().join("adblock")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 进程启动时把上次更新的记录读出来（状态行上有条数和时间），开着过滤的话把缓存的规则编译好。
/// 记录不认、读不了就是「未加载」
pub fn init() {
    // 上次下好的规则先编译上，页面一打开就能拦。编译完成之前网络页面先不放行（见 should_defer），
    // 所以「在编译」要在主线程这儿就立起来，不能等后台线程
    let enabled = enabled();
    if enabled {
        COMPILING.store(true, Ordering::Relaxed);
        std::thread::spawn(move || rebuild(enabled));
    }
    let meta = std::fs::read_to_string(rules_dir().join("meta.txt")).ok();
    let mut lines = meta.as_deref().unwrap_or("").lines().map(str::trim);
    let (version, updated, count) = (lines.next(), lines.next(), lines.next());
    let Some(record) = version.filter(|v| *v == META_VERSION).and(updated).and_then(|t| t.parse::<u64>().ok()).zip(count.and_then(|c| c.parse::<usize>().ok())) else {
        return;
    };
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    (s.updated, s.count) = (Some(record.0), record.1);
}

/// 此刻的状态：(条数, 更新时间, 错误, 是不是正在更新)
pub fn status() -> (usize, Option<u64>, Option<String>, bool) {
    let s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    (s.count, s.updated, s.error.clone(), RUNNING.load(Ordering::SeqCst))
}

/// 更新规则：`subscriptions` 是空格分隔的订阅地址，`custom` 是自定义规则的内容。后台跑，已经在更新就不重复开
pub fn update(subscriptions: &str, custom: &str) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let urls: Vec<String> = subscriptions.split_whitespace().map(str::to_string).collect();
    let custom = custom.to_string();
    // 开关此刻的状态带上：下载在后台线程里跑，那边读不到设置（设置在主线程的壳里）
    let enabled = enabled();
    std::thread::spawn(move || {
        let (count, errors) = match std::panic::catch_unwind(|| fetch_all(&urls, &custom)) {
            Ok(found) => found,
            Err(_) => (0, vec!["更新规则时出了错".to_string()]),
        };
        let updated = now_secs();
        if let Ok(mut s) = STATE.lock() {
            s.count = count;
            s.updated = Some(updated);
            s.error = (!errors.is_empty()).then(|| errors.join("\n"));
        }
        let _ = std::fs::write(rules_dir().join("meta.txt"), format!("{META_VERSION}\n{updated}\n{count}\n"));
        RUNNING.store(false, Ordering::SeqCst);
        rebuild(enabled);
    });
}

/// 下载各个订阅，和自定义规则合在一起。返回 (条数, 错误)
fn fetch_all(urls: &[String], custom: &str) -> (usize, Vec<String>) {
    let dir = rules_dir();
    let _ = std::fs::create_dir_all(&dir);
    let (mut texts, mut errors) = (Vec::new(), Vec::new());
    for (i, url) in urls.iter().enumerate() {
        let path = dir.join(format!("sub-{i}.txt"));
        match download(url) {
            Ok(text) => {
                let _ = std::fs::write(&path, &text);
                texts.push(text);
            }
            Err(e) => {
                errors.push(format!("{url}：{e}"));
                // 下不下来就沿用上次成功下载的那一份
                if let Ok(old) = std::fs::read_to_string(&path) {
                    texts.push(old);
                }
            }
        }
    }
    texts.push(custom.to_string());
    // 订阅比上次少了：多出来的那几份删掉，不然下次启动还会被读进来
    for i in urls.len().. {
        if std::fs::remove_file(dir.join(format!("sub-{i}.txt"))).is_err() {
            break;
        }
    }
    (rule_count(&texts), errors)
}

/// 几份规则合起来有多少条：`!` 开头的注释、`[` 开头的段标题、空行都不算
fn rule_count(texts: &[String]) -> usize {
    texts.iter().flat_map(|t| t.lines()).filter(|l| !l.trim().is_empty() && !l.starts_with('!') && !l.starts_with('[')).count()
}

// ---- 匹配：一条规则的 url-filter ----

/// `url-filter` 里的一段：一段字面文字、`.*`（规则里的 `*`）、或者一个分隔符
/// （规则里的 `^`，或者域名后面那个 `/ : ?`）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Lit(String),
    Any,
    Sep(String),
}

/// `url-filter` 只有三种形状（都是 lite-core 的 compile 生成的）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `^https?://([^/]+\.)?域名…`：域名锚定（规则里的 `||域名`）。域名或者它的子域名，后面再对 `tail`
    Host { host: String, tail: Vec<Piece> },
    /// `^…`：从地址开头对（规则里的 `|`）
    Start { tail: Vec<Piece> },
    /// `.*…`：地址里任意位置
    Anywhere { tail: Vec<Piece> },
}

const HOST_ANCHOR: &str = "^https?://([^/]+\\.)?";

/// 把 `url-filter` 拆成形状 + 小段。拆不了的（以后 compile 多生成别的写法）返回 None，那条规则不参与匹配
pub fn decode(filter: &str) -> Option<Shape> {
    if let Some(mut rest) = filter.strip_prefix(HOST_ANCHOR) {
        let mut host = String::new();
        loop {
            let c = rest.chars().next()?;
            if c == '\\' {
                host.push(rest.chars().nth(1)?);
                rest = &rest[2..];
            } else if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                host.push(c.to_ascii_lowercase());
                rest = &rest[1..];
            } else {
                break;
            }
        }
        if host.is_empty() {
            return None;
        }
        return Some(Shape::Host { host, tail: pieces(rest)? });
    }
    if let Some(rest) = filter.strip_prefix('^') {
        return Some(Shape::Start { tail: pieces(rest)? });
    }
    let rest = filter.strip_prefix(".*")?;
    Some(Shape::Anywhere { tail: pieces(rest)? })
}

/// `url-filter` 去掉形状前缀之后的部分拆成小段：`\x` 是转义的 x，`.*` 是通配，`[…]` 是分隔符
fn pieces(s: &str) -> Option<Vec<Piece>> {
    let (mut out, mut lit) = (Vec::new(), String::new());
    let flush = |out: &mut Vec<Piece>, lit: &mut String| {
        if !lit.is_empty() {
            out.push(Piece::Lit(std::mem::take(lit)));
        }
    };
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => lit.push(chars.next()?),
            // 规则里的 `*`：compile 写成 `.*`；前面是别的字符时就是个光秃秃的 `*`（`a*=b` → a.*=b）。都是通配。
            // 字面上的点 compile 总是转义成 `\.`，所以没转义的点只会出现在 `.*` 里
            '.' if chars.peek() == Some(&'*') => {
                chars.next();
                flush(&mut out, &mut lit);
                out.push(Piece::Any);
            }
            '*' => {
                flush(&mut out, &mut lit);
                out.push(Piece::Any);
            }
            '[' => {
                let mut set = String::new();
                for c in chars.by_ref() {
                    if c == ']' {
                        break;
                    }
                    set.push(c.to_ascii_lowercase());
                }
                flush(&mut out, &mut lit);
                out.push(Piece::Sep(set));
            }
            c => lit.push(c.to_ascii_lowercase()),
        }
    }
    flush(&mut out, &mut lit);
    Some(out)
}

/// `pieces`（里面没有通配）在 `text[from..]` 里第一次出现的位置之后对上：返回匹配到的末尾下标
fn find_seq(text: &[u8], from: usize, pieces: &[Piece]) -> Option<usize> {
    // 拿第一段当针：字面文字直接找，分隔符只能挨个位置试
    let needle = match pieces.first()? {
        Piece::Lit(s) => s.as_bytes(),
        Piece::Sep(_) => &[],
        Piece::Any => return None,
    };
    let mut i = from;
    while i + needle.len() <= text.len() {
        if text[i..].starts_with(needle) {
            if let Some(end) = match_from(text, i, pieces) {
                return Some(end);
            }
        }
        i += 1;
    }
    None
}

/// `pieces` 从 `text[start..]` 起匹配。对上返回匹配到的末尾下标
pub fn match_from(text: &[u8], start: usize, pieces: &[Piece]) -> Option<usize> {
    let (mut i, mut n) = (start, 0);
    while let Some(piece) = pieces.get(n) {
        match piece {
            Piece::Lit(s) => {
                let end = i.checked_add(s.len())?;
                text.get(i..end)?.starts_with(s.as_bytes()).then_some(())?;
                i = end;
                n += 1;
            }
            Piece::Sep(set) => {
                // 分隔符在地址末尾也算对上（规则里的 `^`：域名后面跟着 / : ?，或者地址就到这儿为止）
                text.get(i).is_none_or(|c| set.as_bytes().contains(c)).then_some(())?;
                i += 1;
                n += 1;
            }
            Piece::Any => return match_after(text, i, &pieces[n + 1..]),
        }
    }
    Some(i)
}

/// 通配之后的部分 `rest`：到下一个通配为止的那几段是针，针每出现一次就试一试，后面剩下的部分也对上才算。
/// 针后面没有别的了（规则以 `*` 结尾）就是一直吃到地址末尾
fn match_after(text: &[u8], from: usize, rest: &[Piece]) -> Option<usize> {
    if rest.is_empty() {
        return Some(text.len());
    }
    let stop = rest.iter().position(|p| *p == Piece::Any).unwrap_or(rest.len());
    // 两个通配连在一起：后一个从头再来
    if stop == 0 {
        return match_from(text, from, &rest[1..]);
    }
    let (needle, mut start) = (&rest[..stop], from);
    while let Some(end) = find_seq(text, start, needle) {
        if let Some(end) = match_from(text, end, &rest[stop..]) {
            return Some(end);
        }
        start = end - span(needle) + 1;
    }
    None
}

/// 几个小段占了几个字节（字面文字的长度，分隔符一个）：针从哪儿开始对上的 = 它对上之后的位置减去这个
fn span(pieces: &[Piece]) -> usize {
    pieces.iter().map(|p| match p {
        Piece::Lit(s) => s.len(),
        Piece::Sep(_) => 1,
        Piece::Any => 0,
    }).sum()
}

/// 地址里任意位置对上 `tail`：前面是什么都行
fn find_anywhere(text: &[u8], tail: &[Piece]) -> bool {
    match_after(text, 0, tail).is_some()
}

// ---- 匹配：地址、条件 ----

/// 一个地址拆开的部分。都转成小写：规则不分大小写。只认 http / https
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    text: String,
    host: String,
    /// `host` 在 `text` 里到哪儿为止（域名后面接着对规则剩下的部分）
    host_end: usize,
}

/// "HTTPS://Example.com:8080/A?b" → 小写的全文、主机 `example.com`
pub fn parse_url(url: &str) -> Option<Url> {
    let text = url.to_ascii_lowercase();
    let after = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://"))?;
    // 主机到端口 / 路径为止；IPv6 字面量自己带冒号，整对括号都算主机
    let end = if after.starts_with('[') { after.find(']').map_or(0, |i| i + 1) } else { after.find(['/', ':', '?', '#']).unwrap_or(after.len()) };
    let (host, host_end) = (after[..end].to_string(), text.len() - after.len() + end);
    (!host.is_empty()).then(|| Url { host_end, host, text })
}

/// 请求的种类。lite-core 的 resource-type 名 → 这里的一个
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Document,
    /// fetch / XMLHttpRequest
    Raw,
    Font,
    Image,
    Media,
    Script,
    Stylesheet,
    /// WebView2 报的别的种类（beacon、manifest、websocket…）：只有不限种类的规则才管它
    Other,
}

impl Kind {
    fn bit(self) -> u32 {
        1 << (self as u32)
    }

    /// WebView2 报的请求种类（`WebResourceRequested` 的 ResourceContext）
    pub fn from_context(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> Kind {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT as DOCUMENT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH as FETCH,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT as FONT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE as IMAGE,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA as MEDIA, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT as SCRIPT,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET as STYLESHEET,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST as XHR,
        };
        let kind = if context == DOCUMENT {
            Kind::Document
        } else if context == IMAGE {
            Kind::Image
        } else if context == STYLESHEET {
            Kind::Stylesheet
        } else if context == SCRIPT {
            Kind::Script
        } else if context == XHR || context == FETCH {
            Kind::Raw
        } else if context == FONT {
            Kind::Font
        } else if context == MEDIA {
            Kind::Media
        } else {
            Kind::Other
        };
        kind
    }

    fn from_type(name: &str) -> Option<Kind> {
        Some(match name {
            "document" => Kind::Document,
            "raw" => Kind::Raw,
            "font" => Kind::Font,
            "image" => Kind::Image,
            "media" => Kind::Media,
            "script" => Kind::Script,
            "style-sheet" => Kind::Stylesheet,
            _ => return None,
        })
    }

    /// 对应设置里「过滤类型」的哪一类（和 macOS 壳的映射一致：除图片 / 脚本 / 音视频外都算「其它」）
    pub fn request_type(self) -> lite_core::adblock::RequestType {
        match self {
            Kind::Image => lite_core::adblock::RequestType::Image,
            Kind::Script => lite_core::adblock::RequestType::Script,
            Kind::Media => lite_core::adblock::RequestType::Media,
            _ => lite_core::adblock::RequestType::Other,
        }
    }
}

/// `host` 是不是 `domain` 自己或者它的子域名
fn host_is(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|head| head.ends_with('.'))
}

/// 两个域名算不算不同站点的（第三方）：互不是对方的子域名就算
pub fn third_party(a: &str, b: &str) -> bool {
    !host_is(a, b) && !host_is(b, a)
}

/// 域名限定：`a.com` 管它自己和它的子域名
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub struct Domains {
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Domains {
    /// 从规则里抄过来（lite-core 给每个域名都配了一个 `*域名` 的写法，这里用不上，去掉）
    fn from(trigger: &Trigger) -> Domains {
        let collect = |list: &Vec<String>| {
            let mut out: Vec<String> = Vec::new();
            for d in list.iter().map(|s| s.trim_start_matches('*')) {
                if !out.iter().any(|x| x == d) {
                    out.push(d.to_string());
                }
            }
            out
        };
        Domains { include: collect(&trigger.if_domain), exclude: collect(&trigger.unless_domain) }
    }

    fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }

    /// 页面域名在不在限定的范围里。页面域名还不知道（主框架刚开始加载）时不算在：拿不准就不拦
    fn allows(&self, host: Option<&str>) -> bool {
        if self.is_empty() {
            return true;
        }
        // 页面域名还不知道（主框架刚开始加载）时不算在：拿不准就不拦
        let Some(host) = host else { return false };
        (self.include.is_empty() || self.include.iter().any(|d| host_is(host, d))) && !self.exclude.iter().any(|d| host_is(host, d))
    }
}

/// 一条网络规则：形状 + 条件
struct Net {
    shape: Shape,
    /// 管哪些种类的请求；0 = 都管
    types: u32,
    third_party: Option<bool>,
    domains: Domains,
}

impl Net {
    fn new(rule: &Rule) -> Option<Net> {
        let types = rule.trigger.resource_type.iter().filter_map(|t| Kind::from_type(t).map(Kind::bit)).fold(0, |a, b| a | b);
        let load = &rule.trigger.load_type;
        Some(Net {
            shape: decode(&rule.trigger.url_filter)?,
            types,
            third_party: if load.contains(&"third-party") {
                Some(true)
            } else if load.contains(&"first-party") {
                Some(false)
            } else {
                None
            },
            domains: Domains::from(&rule.trigger),
        })
    }

    /// 这条规则管不管这个请求。`page_host` 是所在页面的域名
    fn matches(&self, url: &Url, page_host: Option<&str>, kind: Kind) -> bool {
        if self.types != 0 && self.types & kind.bit() == 0 {
            return false;
        }
        if !self.domains.allows(page_host) {
            return false;
        }
        if let Some(third) = self.third_party {
            match page_host {
                // 页面域名还不知道：第一方的放行（多半就是），第三方的不拦（宁漏不误）
                None => return !third,
                Some(page) => {
                    if third_party(&url.host, page) != third {
                        return false;
                    }
                }
            }
        }
        match &self.shape {
            Shape::Host { host, tail } => host_is(&url.host, host) && match_from(url.text.as_bytes(), url.host_end, tail).is_some(),
            Shape::Start { tail } => match_from(url.text.as_bytes(), 0, tail).is_some(),
            Shape::Anywhere { tail } => find_anywhere(url.text.as_bytes(), tail),
        }
    }
}

// ---- 匹配：索引、整套规则 ----

/// 一组网络规则 + 三个索引。候选 = 规则里的域名是地址域名的后缀 / 规则里的词也出现在地址里 /
/// 挑不出词、但开头两个字节在地址里相邻出现过的那几条
#[derive(Default)]
struct Index {
    rules: Vec<Net>,
    /// 域名锚定的规则：规则里的域名 → 规则
    by_host: HashMap<String, Vec<u32>>,
    /// 别的规则：模式里最长的一个词 → 规则
    by_token: HashMap<String, Vec<u32>>,
    /// 模式里挑不出词的规则（很短、或者词的旁边是通配），带着规则开头那两个字节：
    /// 地址里没见过这两个字节挨着，就不用试。开头两个字节定不下来的（None）每个请求都得试
    rest: Vec<(Option<[u8; 2]>, u32)>,
}

/// 词至少这么长才拿来当索引的键；太短的到处都是，查出来一大堆还得挨个验
const MIN_TOKEN: usize = 3;
/// 太常见的词不拿来当键：差不多每个地址里都有，等于没索引
const COMMON_TOKENS: [&str; 5] = ["http", "https", "www", "com", "html"];

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '%'
}

/// 规则（跳过开头的通配）开头那两个字节。针以分隔符起头、或者不够两个字节就 None
fn leading_bytes(tail: &[Piece]) -> Option<[u8; 2]> {
    let (mut bytes, mut filled) = ([0u8; 2], 0);
    for piece in tail {
        match piece {
            Piece::Lit(s) => {
                for &b in s.as_bytes() {
                    if filled == 2 {
                        return Some(bytes);
                    }
                    bytes[filled] = b;
                    filled += 1;
                }
            }
            Piece::Any if filled == 0 => {}
            _ => return None,
        }
    }
    (filled == 2).then_some(bytes)
}

/// 地址里哪些相邻的两个字节出现过：256 × 256 个位，下标是 第一个字节 × 256 + 第二个字节
fn pairs_in(text: &[u8]) -> [u64; 1024] {
    let mut seen = [0u64; 1024];
    for pair in text.windows(2) {
        let (a, b) = (pair[0] as usize, pair[1] as usize);
        seen[a << 2 | b >> 6] |= 1 << (b & 63);
    }
    seen
}

/// 模式里拿来当键的词：两边都不是通配的最长的一个。通配边上的词不算——`ad*` 对得上 `adocean`，可词不一样
fn index_token(shape: &Shape) -> Option<String> {
    let tail = match shape {
        Shape::Host { tail, .. } | Shape::Start { tail } | Shape::Anywhere { tail } => tail,
    };
    let mut best: Option<&str> = None;
    for (n, piece) in tail.iter().enumerate() {
        let Piece::Lit(lit) = piece else { continue };
        if tail[..n].last() == Some(&Piece::Any) || tail[n + 1..].first() == Some(&Piece::Any) {
            continue;
        }
        for run in lit.split(|c: char| !is_word_char(c)) {
            if run.len() >= MIN_TOKEN && !COMMON_TOKENS.contains(&run) && best.is_none_or(|b| b.len() < run.len()) {
                best = Some(run);
            }
        }
    }
    best.map(str::to_string)
}

impl Index {
    fn add(&mut self, net: Net) {
        let id = self.rules.len() as u32;
        match &net.shape {
            Shape::Host { host, .. } => {
                self.by_host.entry(host.clone()).or_default().push(id);
            }
            shape => match index_token(shape) {
                Some(token) => {
                    self.by_token.entry(token).or_default().push(id);
                }
                None => {
                    let tail = match shape {
                        Shape::Host { tail, .. } | Shape::Start { tail } | Shape::Anywhere { tail } => tail,
                    };
                    self.rest.push((leading_bytes(tail), id));
                }
            },
        }
        self.rules.push(net);
    }

    /// 可能对得上的规则下标，追加到 `out`（同一条可能被几个键都查出来，调用的一方排一次序去掉重复）
    fn candidates(&self, url: &Url, out: &mut Vec<u32>) {
        // 域名锚定：地址的域名一段段缩短去查（a.b.c.com → b.c.com → c.com → com）
        let mut host = url.host.as_str();
        loop {
            if let Some(ids) = self.by_host.get(host) {
                out.extend_from_slice(ids);
            }
            match host.find('.') {
                Some(i) => host = &host[i + 1..],
                None => break,
            }
        }
        for run in url.text.split(|c: char| !is_word_char(c)) {
            if run.len() >= MIN_TOKEN {
                if let Some(ids) = self.by_token.get(run) {
                    out.extend_from_slice(ids);
                }
            }
        }
        if !self.rest.is_empty() {
            let text = url.text.as_bytes();
            let seen = pairs_in(text);
            out.extend(self.rest.iter().filter(|(lead, _)| match *lead {
                // 这两个字节在地址里一次都没挨着出现过：这条对不上
                Some([a, b]) => {
                    let (a, b) = (a as usize, b as usize);
                    seen[a << 2 | b >> 6] >> (b & 63) & 1 == 1
                }
                None => true,
            }).map(|(_, id)| id));
        }
    }

    /// 候选里有没有一条真的对上
    fn any(&self, ids: &mut Vec<u32>, url: &Url, page_host: Option<&str>, kind: Kind) -> bool {
        ids.sort_unstable();
        ids.dedup();
        ids.iter().any(|&id| self.rules[id as usize].matches(url, page_host, kind))
    }
}

/// 编译好的整套规则。放在 Arc 里，换规则的时候整个换掉
pub struct Engine {
    blocks: Index,
    exceptions: Index,
    /// 不限域名的隐藏规则，合成一段样式
    generic_css: String,
    /// 限定域名的隐藏规则：(域名限定, 样式)
    specific: Vec<(Domains, String)>,
}

impl Engine {
    /// 从 lite-core 的编译结果建索引
    pub fn build(compiled: &Compiled) -> Engine {
        let (mut blocks, mut exceptions) = (Index::default(), Index::default());
        let (mut generic, mut specific) = (String::new(), Vec::<(Domains, String)>::new());
        for rule in &compiled.rules {
            match &rule.action {
                Action::Block => {
                    if let Some(net) = Net::new(rule) {
                        blocks.add(net);
                    }
                }
                Action::IgnorePreviousRules => {
                    if let Some(net) = Net::new(rule) {
                        exceptions.add(net);
                    }
                }
                Action::CssDisplayNone(selector) => {
                    let css = format!("{selector}{{display:none !important}}\n");
                    let domains = Domains::from(&rule.trigger);
                    if domains.is_empty() {
                        generic.push_str(&css);
                    } else if let Some((_, old)) = specific.iter_mut().find(|(d, _)| *d == domains) {
                        old.push_str(&css);
                    } else {
                        specific.push((domains, css));
                    }
                }
            }
        }
        Engine { blocks, exceptions, generic_css: generic, specific }
    }

    /// 这个请求拦不拦：先看例外，例外对上就放行；再看拦截
    pub fn blocked(&self, url: &str, page: Option<&str>, kind: Kind) -> bool {
        let Some(url) = parse_url(url) else { return false };
        let page_host = page.and_then(parse_url).map(|p| p.host);
        let mut ids = Vec::new();
        self.exceptions.candidates(&url, &mut ids);
        if self.exceptions.any(&mut ids, &url, page_host.as_deref(), kind) {
            return false;
        }
        ids.clear();
        self.blocks.candidates(&url, &mut ids);
        self.blocks.any(&mut ids, &url, page_host.as_deref(), kind)
    }

    /// 每个文档开始时跑的那段脚本：按所在域名挑出适用的隐藏规则，塞进一个 `<style>`。没有隐藏规则是 None
    pub fn cosmetic_script(&self) -> Option<String> {
        self.cosmetic_script_with("")
    }

    /// 同 [`Self::cosmetic_script`]，但白名单里的站点整个不注入（`whitelist` 是空格分隔的域名列表）
    pub fn cosmetic_script_with(&self, whitelist: &str) -> Option<String> {
        if self.generic_css.is_empty() && self.specific.is_empty() {
            return None;
        }
        // 白名单里 `example.com` 和 `*.example.com` 都按「域名 + 子域名」处理（脚本里的 m() 就是这么比的）
        let white: Vec<String> = lite_core::whitelist::parse(whitelist)
            .iter()
            .map(|rule| rule.strip_prefix("*.").unwrap_or(rule).to_string())
            .filter(|d| !d.is_empty())
            .collect();
        let mut out = String::from("(function(){var g=");
        out.push_str(&js_string(&self.generic_css));
        out.push_str(",w=");
        out.push_str(&js_string(&white.join("|")));
        out.push_str(",s=[");
        for (n, (domains, css)) in self.specific.iter().enumerate() {
            out.push_str(if n == 0 { "[" } else { ",[" });
            out.push_str(&js_string(&domains.include.join("|")));
            out.push(',');
            out.push_str(&js_string(&domains.exclude.join("|")));
            out.push(',');
            out.push_str(&js_string(css));
            out.push(']');
        }
        out.push_str(COSMETIC_TAIL);
        Some(out)
    }
}

/// 脚本的后半段。`g` 是通用样式，`w` 是过滤白名单站点，`s` 是 [限定域名, 排除域名, 样式]；
/// 域名对得上就留下那段样式。通用的放在后面：同样优先级时 CSS 里后出现的赢，和各浏览器扩展的顺序一样
const COSMETIC_TAIL: &str = "],h=location.hostname.toLowerCase();\
function m(l){var a=l?l.split('|'):[],d,i;for(i=0;i<a.length;i++){d=a[i];if(h===d||h.slice(-d.length-1)==='.'+d)return true}return false}\
if(m(w))return;\
var c='',i;for(i=0;i<s.length;i++){if((s[i][0]===''||m(s[i][0]))&&!m(s[i][1]))c+=s[i][2]}\
c+=g;if(!c)return;\
function a(){var e=document.createElement('style');e.textContent=c;(document.head||document.documentElement).appendChild(e)}\
if(document.head||document.documentElement)a();else document.addEventListener('DOMContentLoaded',a);})();";

/// 文本放进 JS 的字符串字面量：反斜杠、引号、控制字符转义掉
fn js_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---- 装上、换上 ----

static ENGINE: RwLock<Option<Arc<Engine>>> = RwLock::new(None);

/// 现在用着的这套规则；关着广告过滤、或者还没编译好是 None
pub fn engine() -> Option<Arc<Engine>> {
    ENGINE.read().ok().and_then(|e| e.clone())
}

/// 设置里开没开广告过滤
pub fn enabled() -> bool {
    crate::shell::with_shell(|sh| sh.prefs.borrow().adblock_enabled).unwrap_or(false)
}

static LOGGING: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<Vec<(String, Kind, String)>> = Mutex::new(Vec::new());
/// 后台正在把规则编译成引擎
static COMPILING: AtomicBool = AtomicBool::new(false);

/// 这个地址现在要不要先放一放：过滤开着、规则还在下载或编译、手头又没有旧规则——
/// 这会儿加载网络页面会漏掉广告。等规则就绪，壳把暂缓的加载补上（见 [`crate::shell::Shell::adblock_changed`]）。
/// 内部页、about:blank、data: 不用等；白名单站点、或者所有类型都关掉了也不用等
pub fn should_defer(url: &str) -> bool {
    let network = url.split_once(':').is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"));
    if !network {
        return false;
    }
    let Some((enabled, types, whitelist)) = crate::shell::with_shell(|sh| {
        let p = sh.prefs.borrow();
        (p.adblock_enabled, p.adblock_types, p.adblock_whitelist.clone())
    }) else {
        return false;
    };
    if !enabled || (!types.any_network() && !types.hide) {
        return false;
    }
    if lite_core::adblock::whitelisted(url, &whitelist) {
        return false;
    }
    let busy = COMPILING.load(Ordering::Relaxed) || RUNNING.load(Ordering::Relaxed);
    busy && !active()
}

/// 给所有文档注入的隐藏脚本。没开、类型里关了「隐藏页面元素」、或者没有隐藏规则是 None
pub fn cosmetic_script() -> Option<String> {
    let (hide, whitelist) = crate::shell::with_shell(|sh| {
        let p = sh.prefs.borrow();
        (p.adblock_types.hide, p.adblock_whitelist.clone())
    })?;
    if !hide {
        return None;
    }
    engine().and_then(|engine| engine.cosmetic_script_with(&whitelist))
}

/// 此刻有没有规则在管事（开着过滤、也编译好了）
pub fn active() -> bool {
    engine().is_some()
}

fn install(engine: Option<Arc<Engine>>) {
    if let Ok(mut slot) = ENGINE.write() {
        *slot = engine;
    }
}

/// WebView2 每发一个请求先问这个：拦不拦。开了记录的话（自检）把请求抄一份。
/// 白名单站点整个不拦；设置里关掉的请求类型也不拦
pub fn should_block(url: &str, page: Option<&str>, kind: Kind) -> bool {
    if LOGGING.load(Ordering::Relaxed) {
        if let Ok(mut log) = LOG.lock() {
            log.push((url.to_string(), kind, page.unwrap_or("").to_string()));
        }
    }
    let Some((types, whitelist)) = crate::shell::with_shell(|sh| {
        let p = sh.prefs.borrow();
        (p.adblock_types, p.adblock_whitelist.clone())
    }) else {
        return false;
    };
    if !types.allows(kind.request_type()) {
        return false;
    }
    match page {
        Some(page) if lite_core::adblock::whitelisted(page, &whitelist) => return false,
        // 不知道页面是哪个站点、又有白名单：拿不准就不拦
        None if !whitelist.trim().is_empty() => return false,
        _ => {}
    }
    ENGINE.read().ok().is_some_and(|engine| engine.as_ref().is_some_and(|e| e.blocked(url, page, kind)))
}

/// 读磁盘上的规则：sub-0.txt、sub-1.txt…一直到没有为止，加上 custom.txt。一条规则都没有是 None
/// （空的一套不装：装了只会有过滤器白问每个请求）
fn load_rules() -> Option<Engine> {
    let dir = rules_dir();
    // 第一次启动、还没下载过：拿随包带的那一份起头，之后的更新按订阅逐个覆盖
    if !dir.join("sub-0.txt").exists() {
        seed_from_bundle(&dir);
    }
    let mut texts = Vec::new();
    for i in 0.. {
        match std::fs::read_to_string(dir.join(format!("sub-{i}.txt"))) {
            Ok(text) => texts.push(text),
            Err(_) => break,
        }
    }
    let custom = std::fs::read_to_string(dir.join("custom.txt")).unwrap_or_default();
    // 一条订阅、一条自定义规则都没有：不算有规则（内置补充规则自己不算一套）
    if texts.iter().all(|t| t.trim().is_empty()) && custom.trim().is_empty() {
        return None;
    }
    texts.push(custom);
    texts.push(lite_core::adblock::QUICK_FIXES.to_string());
    let lines: Vec<&str> = texts.iter().map(String::as_str).collect();
    let compiled = lite_core::adblock::compile(&lines);
    (!compiled.rules.is_empty()).then(|| Engine::build(&compiled))
}

/// 随包分发的完整规则，四个订阅（和 macOS 版带的是同一份文件）。发布包里放在程序旁边的
/// resources/adblock；开发运行（裸二进制）时在 target/debug 下，回退到仓库里的资源目录
fn bundled_texts() -> Option<Vec<String>> {
    const FILES: [&str; 4] = ["easylist.txt", "easyprivacy.txt", "ublock-filters.txt", "easylist-china.txt"];
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let base = exe.parent();
        // target/debug/x1-browser-windows.exe → 上两级是仓库根
        let repo = base.and_then(|p| p.ancestors().nth(2)).map(|p| p.join("platform/macos/resources/adblock"));
        dirs.extend(base.map(|p| p.join("resources/adblock")));
        dirs.extend(repo);
    }
    if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
        dirs.push(std::path::Path::new(manifest).join("../../platform/macos/resources/adblock"));
    }
    dirs.into_iter().find_map(|dir| {
        let texts: Vec<String> = FILES.iter().map(|name| std::fs::read_to_string(dir.join(name)).ok()).collect::<Option<_>>()?;
        (!texts.iter().all(String::is_empty)).then_some(texts)
    })
}

/// 第一次启动要不要拿随包带的规则起头（自检关掉：它们要的是一份干净的配置）
static SEEDING: AtomicBool = AtomicBool::new(true);

/// 把随包带的规则存成 sub-0…，当成「上次下载好的那一份」。没有带规则、或者存不进去就什么都不做
fn seed_from_bundle(dir: &std::path::Path) {
    if !SEEDING.load(Ordering::Relaxed) {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    let Some(texts) = bundled_texts() else { return };
    for (i, text) in texts.iter().enumerate() {
        if std::fs::write(dir.join(format!("sub-{i}.txt")), text).is_err() {
            return;
        }
    }
    if let Ok(mut s) = STATE.lock() {
        s.count = rule_count(&texts);
    }
}

/// 把磁盘上的规则重新编译换上（`enabled` = 开关开着；关着就撤掉），再让主线程给各个标签重新挂上。
/// 后台线程里跑——编译几万条规则要一会儿。`enabled` 由调用的一方在主线程问好带进来：
/// 这边读不到设置（设置在主线程的壳里）
fn rebuild(enabled: bool) {
    COMPILING.store(true, Ordering::Relaxed);
    let engine = if enabled { load_rules().map(Arc::new) } else { None };
    install(engine);
    COMPILING.store(false, Ordering::Relaxed);
    crate::shell::post(crate::shell::Action::RulesChanged);
}

/// 设置里的开关、规则变了：重新来一遍（后台编译，好了各个标签自动跟上）
pub fn reload() {
    let enabled = enabled();
    std::thread::spawn(move || rebuild(enabled));
}

/// 设置里的类型开关、白名单变了（规则本身没变）：不用重新编译，让各标签按新设置重新挂上
pub fn refresh() {
    crate::shell::post(crate::shell::Action::RulesChanged);
}

// ---- 给自检程序用的入口（examples/*_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 不走磁盘，直接装一套规则（自检不下载订阅）
    pub fn install(rules: &[&str]) {
        super::install(Some(Arc::new(Engine::build(&lite_core::adblock::compile(rules)))));
    }

    pub fn clear() {
        super::install(None);
    }

    /// 此刻有没有规则在管事
    pub fn active() -> bool {
        super::active()
    }

    /// 开始 / 停止记下经过的请求
    pub fn logging(on: bool) {
        LOGGING.store(on, Ordering::Relaxed);
    }

    /// 第一次启动要不要拿随包带的规则起头
    pub fn bundled(on: bool) {
        SEEDING.store(on, Ordering::Relaxed);
    }

    /// 这个地址现在要不要等规则（见 [`should_defer`]）
    pub fn should_defer(url: &str) -> bool {
        super::should_defer(url)
    }

    /// 取走记下的请求，每条是 (地址, 种类, 当作所在页面的地址)
    pub fn take_requests() -> Vec<(String, Kind, String)> {
        LOG.lock().map(|mut log| std::mem::take(&mut *log)).unwrap_or_default()
    }
}

// ---- 下载 ----

/// 一份订阅最大这么多字节：四份官方订阅合计不到 5 MB，留出足够余量又不至于被离谱的响应撑爆内存
const MAX_SUBSCRIPTION_BYTES: usize = 16 * 1024 * 1024;

/// 下载一份订阅文本（UTF-8）。只认 http / https；服务器回的不是 2xx 也算失败
fn download(url: &str) -> Result<String, String> {
    crate::http::get_text(url, USER_AGENT, TIMEOUT, MAX_SUBSCRIPTION_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Piece::Sep;

    #[test]
    fn comments_headers_and_blank_lines_are_not_rules() {
        let texts = ["! Title: Example\n[Adblock Plus 2.0]\n||ads.example.com^\n\n".to_string(), "##.ad\n".to_string()];
        assert_eq!(rule_count(&texts), 2);
        assert_eq!(rule_count(&[]), 0);
    }

    fn lit(s: &str) -> Piece {
        Piece::Lit(s.to_string())
    }

    fn engine(rules: &[&str]) -> Engine {
        Engine::build(&lite_core::adblock::compile(rules))
    }

    #[test]
    fn filters_split_into_the_three_shapes() {
        assert_eq!(decode(r"^https?://([^/]+\.)?ads\.example\.com[/:?]"), Some(Shape::Host { host: "ads.example.com".into(), tail: vec![Sep("/:?".into())] }));
        assert_eq!(decode(r"^https?://([^/]+\.)?example\.com:8080[/:?]").unwrap(), Shape::Host { host: "example.com".into(), tail: vec![lit(":8080"), Sep("/:?".into())] });
        assert_eq!(decode(r"^https://ads\.example\.com/"), Some(Shape::Start { tail: vec![lit("https://ads.example.com/")] }));
        assert_eq!(decode(r".*/banner[/:?=&]/"), Some(Shape::Anywhere { tail: vec![lit("/banner"), Sep("/:?=&".into()), lit("/")] }));
        assert_eq!(decode(".*.*ad.*"), Some(Shape::Anywhere { tail: vec![Piece::Any, lit("ad"), Piece::Any] }));
        assert_eq!(decode(r".* tracker*=.*ad"), Some(Shape::Anywhere { tail: vec![lit(" tracker"), Piece::Any, lit("="), Piece::Any, lit("ad")] }));
        assert_eq!(decode(".*"), Some(Shape::Anywhere { tail: vec![] }));
        assert_eq!(decode("(?i)abc"), None);
    }

    #[test]
    fn url_is_split_into_lowercase_text_and_host() {
        let url = parse_url("HTTPS://News.Example.com:8080/Path?Q=1#f").unwrap();
        assert_eq!((url.host.as_str(), url.host_end), ("news.example.com", "https://news.example.com".len()));
        assert_eq!(parse_url("http://example.com").unwrap().host, "example.com");
        assert_eq!(parse_url("http://[::1]:9/a").unwrap().host, "[::1]");
        assert!(parse_url("about:blank").is_none());
        assert!(parse_url("data:text/html,x").is_none());
        assert!(parse_url("ftp://example.com/").is_none());
        assert!(parse_url("http://").is_none());
    }

    #[test]
    fn host_anchor_covers_the_domain_and_its_subdomains_only() {
        let e = engine(&["||ads.example.com^"]);
        for (url, hits) in [
            ("https://ads.example.com/x.js", true),
            ("https://ADS.Example.COM", true),
            ("https://srv.ads.example.com:443/t", true),
            ("http://ads.example.com.evil.com/", false),
            ("http://example.com/ads.example.com", false),
            ("http://notads.example.com/", false),
            ("https://example.com/?", false),
            ("https://ads.example.com.evil.com/?u=https://ads.example.com/", false),
        ] {
            assert_eq!(e.blocked(url, None, Kind::Script), hits, "{url}");
        }
    }

    #[test]
    fn pattern_tail_after_the_domain_is_matched() {
        let e = engine(&["||cdn.example.com/tracker.js^", "||example.com:8080^"]);
        assert!(e.blocked("https://cdn.example.com/tracker.js", None, Kind::Script));
        assert!(e.blocked("https://cdn.example.com/tracker.js?x=1", None, Kind::Script));
        assert!(!e.blocked("https://cdn.example.com/tracker.jsx", None, Kind::Script));
        assert!(e.blocked("https://example.com:8080/a", None, Kind::Document));
        assert!(!e.blocked("https://example.com/a", None, Kind::Document));
    }

    #[test]
    fn plain_patterns_match_anywhere_and_pipes_anchor_the_start() {
        let e = engine(&["/ad.js", "-banner-", "|https://tracker.example/", "|http://ad."]);
        for (url, hits) in [
            ("https://site.com/lib/ad.js", true),
            ("https://site.com/ad.js?x=1", true),
            ("https://site.com/xadjs", false),
            ("https://site.com/img/Top-BANNER-1.gif", true),
            ("https://tracker.example/x", true),
            ("http://tracker.example/x", false),
            ("https://sub.tracker.example/", false),
            ("https://tracker.example.evil.com/", false),
            ("http://ad.doubleclick.net/", true),
            ("https://ad.doubleclick.net/", false),
        ] {
            assert_eq!(e.blocked(url, None, Kind::Image), hits, "{url}");
        }
    }

    #[test]
    fn wildcard_and_separator_pieces() {
        let e = engine(&["||example.com^*^ tracker *=*ad", "swfobject^"]);
        let p = Some("https://page.com/");
        assert!(e.blocked("https://example.com/a/b/ tracker x=ad", p, Kind::Script));
        assert!(e.blocked("https://example.com/? tracker =ad", p, Kind::Script));
        // 两个分隔符之间夹着的必须还是分隔符那一套：`^*^` 要求 tracker 前面紧挨着 / : ? = &
        assert!(!e.blocked("https://example.com/a/b tracker x=ad", p, Kind::Script));
        assert!(e.blocked("https://site.com/lib/swfobject", p, Kind::Script));
        assert!(e.blocked("https://site.com/x/swfobject?x=1", p, Kind::Script));
        // 分隔符只有 / : ? = & 这几个（和地址末尾），点不算
        assert!(!e.blocked("https://site.com/swfobject.js", p, Kind::Script));
        assert!(!e.blocked("https://site.com/swfobjects.js", p, Kind::Script));
    }

    #[test]
    fn resource_types_and_load_types_restrict_a_rule() {
        let e = engine(&["||ads.example.com^$image", "||cdn.example.com^$script,domain=news.com", "||third.example.com^$third-party", "||first.example.com^$first-party"]);
        let page = Some("https://News.com/story");
        assert!(e.blocked("https://ads.example.com/a.png", page, Kind::Image));
        assert!(!e.blocked("https://ads.example.com/a.js", page, Kind::Script));
        assert!(!e.blocked("https://ads.example.com/a.png", page, Kind::Other));
        // 不限种类的规则连「别的种类」也管
        assert!(engine(&["||ads.example.com^"]).blocked("https://ads.example.com/x", page, Kind::Other));
        // domain=：页面是 news.com（或者它的子域名）时才管
        assert!(e.blocked("https://cdn.example.com/a.js", Some("https://sub.news.com/"), Kind::Script));
        assert!(!e.blocked("https://cdn.example.com/a.js", Some("https://other.com/"), Kind::Script));
        assert!(!e.blocked("https://cdn.example.com/a.js", Some("https://notnews.com/"), Kind::Script));
        assert!(!e.blocked("https://cdn.example.com/a.js", None, Kind::Script));
        // 第三方：请求的域名和页面的互不是子域名
        assert!(e.blocked("https://third.example.com/a.js", page, Kind::Script));
        assert!(!e.blocked("https://third.example.com/a.js", Some("https://sub.third.example.com/"), Kind::Script));
        assert!(!e.blocked("https://sub.third.example.com/a.js", Some("https://third.example.com/"), Kind::Script));
        // 页面还不知道时：第三方的先不拦，第一方的照拦
        assert!(!e.blocked("https://third.example.com/a.js", None, Kind::Script));
        assert!(e.blocked("https://first.example.com/a.js", Some("https://first.example.com/"), Kind::Script));
        assert!(!e.blocked("https://first.example.com/a.js", page, Kind::Script));
        assert!(e.blocked("https://first.example.com/a.js", None, Kind::Script));
    }

    #[test]
    fn domain_option_accepts_lists_and_negations() {
        let e = engine(&["||ads.example.com^$domain=a.com|b.com", "||x.example.com^$domain=~a.com"]);
        let b = |url: &str, page: &str| e.blocked(url, Some(page), Kind::Image);
        assert!(b("https://ads.example.com/", "https://a.com/"));
        assert!(b("https://ads.example.com/", "https://sub.b.com/"));
        assert!(!b("https://ads.example.com/", "https://c.com/"));
        assert!(!b("https://x.example.com/", "https://sub.a.com/"));
        assert!(b("https://x.example.com/", "https://c.com/"));
        // 又限定又不限定的（domain=a.com|~sub.a.com）lite-core 不收，这里也就不会有
        assert!(lite_core::adblock::compile(&["||y.example.com^$domain=a.com|~sub.a.com"]).rules.is_empty());
    }

    #[test]
    fn exceptions_release_what_they_match() {
        let e = engine(&["||ads.example.com^", "||cdn.example.com^", "||static.example.com^", "@@||ads.example.com/good^", "@@||cdn.example.com^$script", "@@||static.example.com^$domain=trusted.com"]);
        let page = Some("https://site.com/");
        assert!(!e.blocked("https://ads.example.com/good/x.js", page, Kind::Script));
        assert!(e.blocked("https://ads.example.com/bad/x.js", page, Kind::Script));
        assert!(!e.blocked("https://cdn.example.com/a.js", page, Kind::Script));
        assert!(e.blocked("https://cdn.example.com/a.png", page, Kind::Image));
        assert!(!e.blocked("https://static.example.com/a.js", Some("https://trusted.com/"), Kind::Script));
        assert!(e.blocked("https://static.example.com/a.js", page, Kind::Script));
        // 只有例外、没有拦截：什么都不拦
        assert!(!engine(&["@@||ads.example.com^"]).blocked("https://ads.example.com/", page, Kind::Script));
    }

    #[test]
    fn non_web_addresses_and_document_rules() {
        let e = engine(&["||ads.example.com^$document"]);
        assert!(!e.blocked("data:image/png;base64,AAAA", None, Kind::Image));
        assert!(!e.blocked("about:blank", None, Kind::Document));
        assert!(!e.blocked("https://ads.example.com/", None, Kind::Script));
        assert!(e.blocked("https://ads.example.com/", None, Kind::Document));
    }

    #[test]
    fn third_party_is_by_registrable_looking_host_not_tld() {
        assert!(third_party("cdn.example.com", "news.example.org"));
        assert!(!third_party("news.example.com", "example.com"));
        assert!(!third_party("example.com", "news.example.com"));
        assert!(third_party("example.com", "evil-example.com"));
    }

    #[test]
    fn hidden_rules_become_one_style_injected_per_document() {
        let none = engine(&["||ads.example.com^"]);
        assert!(none.cosmetic_script().is_none());
        let e = engine(&["##.ad-banner", "##.ad-banner", "example.com,foo.com##.side-ad", "example.com,foo.com###sponsor", "example.com##.x", "~bar.example.com##.oops", r#"tricky.com##a[href="https://x/"title='q']"#]);
        let script = e.cosmetic_script().unwrap();
        assert!(script.starts_with(r#"(function(){var g=".ad-banner{display:none !important}\n",w="",s=[["example.com|foo.com","",".side-ad{display:none !important}\n#sponsor{display:none !important}\n"]"#), "{script}");
        assert!(script.contains(r#"["example.com","",".x{display:none !important}\n"]"#));
        assert!(script.contains(r#"["","bar.example.com",".oops{display:none !important}\n"]"#));
        // 同时限定和不限定的规则（`a.com,~sub.a.com##x`）lite-core 不收，这里也就不会出现
        // 选择器里的引号转义掉，不会把字符串截断
        assert!(script.contains(r#""a[href=\"https://x/\"title='q']{display:none !important}\n""#));
        assert!(script.trim_end().ends_with("})();"));
        assert_eq!(js_string("a\"b\\c\nd\u{2028}"), "\"a\\\"b\\\\c\\nd\\u2028\"");
        // 白名单：域名写进 w，脚本里先检查再注入
        let white = e.cosmetic_script_with("*.Bilibili.com example.org").unwrap();
        assert!(white.contains(r#",w="bilibili.com|example.org",s=["#), "{white}");
        assert!(white.contains("if(m(w))return;"));
    }

    #[test]
    fn index_keys_come_from_the_pattern() {
        let host = |s: &str| decode(&lite_core::adblock::compile(&[s]).rules[0].trigger.url_filter).unwrap();
        assert_eq!(index_token(&host("||ads.example.com^")), None);
        assert_eq!(index_token(&host("/728x90/banner")), Some("728x90".into()));
        assert_eq!(index_token(&host("https://ads.example.com/x")), Some("example".into()));
        assert_eq!(index_token(&host("tracker.example.com:8080/x")), Some("tracker".into()));
        assert_eq!(index_token(&host("*.swf")), None);
        assert_eq!(index_token(&host("*banner*")), None);
        assert_eq!(index_token(&host("ad")), None);
        assert_eq!(index_token(&host("http")), None);
        let e = engine(&["/728x90/banner", "||ads.example.com^", "-tiny-"]);
        assert!(e.blocked("https://site.com/img/728x90/BANNER.gif", None, Kind::Image));
        assert!(e.blocked("https://x-tiny-y.com/a", None, Kind::Image));
        assert!(e.blocked("https://sub.ads.example.com/", None, Kind::Image));
    }

    /// 真实的四份订阅（随包带的，和 macOS 版 adblock_bundle_selftest 相同的规模）：
    /// 编译得动、常见的广告和统计地址拦得住、普通地址不误伤，顺便量一量每个请求查一次要多久
    #[test]
    #[ignore]
    fn bundled_lists_compile_and_match() {
        let texts = bundled_texts().expect("仓库里找不到随包带的规则");
        let lines: Vec<&str> = texts.iter().map(String::as_str).collect();
        let started = std::time::Instant::now();
        let e = Engine::build(&lite_core::adblock::compile(&lines));
        let build = started.elapsed();
        let script = e.cosmetic_script().unwrap_or_default();
        eprintln!(
            "随包规则：拦截 {} 条、例外 {} 条、限定域名的隐藏 {} 组、隐藏脚本 {} KB；编译 {} ms",
            e.blocks.rules.len(),
            e.exceptions.rules.len(),
            e.specific.len(),
            script.len() / 1024,
            build.as_millis()
        );
        let page = Some("https://news.example.org/story");
        for url in [
            "https://googleads.g.doubleclick.net/pagead/id",
            "https://www.googletagmanager.com/gtm.js?id=GTM-1",
            "https://www.google-analytics.com/analytics.js",
            "https://sb.scorecardresearch.com/beacon.js",
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://www.googletagservices.com/tag/js/gpt.js",
            "https://static.ads-twitter.com/uwt.js",
            "https://connect.facebook.net/en_US/fbevents.js",
        ] {
            assert!(e.blocked(url, page, Kind::Script), "该拦：{url}");
        }
        for url in [
            "https://news.example.org/",
            "https://news.example.org/static/app.js",
            "https://www.wikipedia.org/",
            "https://github.com/xlaser/X1Browser",
            "https://api.example.org/v1/items?page=2",
            "https://code.jquery.com/jquery-3.7.1.min.js",
            "https://fonts.googleapis.com/css?family=Roboto",
            "https://unpkg.com/react/umd/react.production.min.js",
        ] {
            assert!(!e.blocked(url, page, Kind::Script), "不该拦：{url}");
        }
        // 一半拦得住、一半不相干：每个请求查一次的平均开销
        let started = std::time::Instant::now();
        let mut hits = 0;
        for i in 0..20_000 {
            let url = if i % 2 == 0 { format!("https://www.facebook.com/tr/?id={i}&ev=PageView") } else { format!("https://news.example.org/story/{i}/page?x=y") };
            hits += e.blocked(&url, page, Kind::Script) as usize;
        }
        eprintln!("2 万次查询 {} ms（每次 {} µs）", started.elapsed().as_millis(), started.elapsed().as_micros() / 20_000);
        assert_eq!(hits, 10_000);
        assert!(script.len() > 100_000, "隐藏脚本太短：{}", script.len());
        // 性能的底线：慢到离谱说明索引又漏了（哪个桶大得每个请求都得挨个验）
        assert!(started.elapsed().as_micros() / 20_000 < 2_000, "每次查询太慢");
    }

    /// 真实的订阅有几万条：编译一次要多久，每个请求查一次要多久
    #[test]
    #[ignore]
    fn big_list_build_and_lookup_timing() {
        let rules: Vec<String> = (0..60_000).map(|i| format!("||ad{i}.example{}.com^", i % 97)).collect();
        let extra: Vec<String> = (0..20_000).map(|i| format!("/tracker{i}-728x90/banner{}.jpg", i % 13)).collect();
        let rules: Vec<&str> = rules.iter().chain(extra.iter()).map(String::as_str).collect();
        let started = std::time::Instant::now();
        let e = engine(&rules);
        let build = started.elapsed();
        let started = std::time::Instant::now();
        let mut hits = 0;
        for i in 0..20_000 {
            if e.blocked(&format!("https://site{i}.com/page/tracker{i}-728x90/banner{}.jpg", i % 13), Some("https://page.com/"), Kind::Image) {
                hits += 1;
            }
            if e.blocked(&format!("https://ad{i}.example{}.com/x.js", i % 97), Some("https://page.com/"), Kind::Script) {
                hits += 1;
            }
        }
        let lookup = started.elapsed();
        let script = e.cosmetic_script();
        eprintln!("编译 {} 条 {} ms；4 万次查询 {} ms；隐藏脚本 {:?}", rules.len(), build.as_millis(), lookup.as_millis(), script.as_ref().map(String::len));
        assert_eq!(hits, 40_000);
        assert!(build.as_secs() < 10 && lookup.as_millis() < 4_000);
    }
}
