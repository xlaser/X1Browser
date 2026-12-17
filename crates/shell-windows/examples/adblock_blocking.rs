//! 广告过滤接到页面上的自检——窗口不上屏、不联网（只连本机回环上本次启动的服务器）：
//!
//!   cargo run -p shell-windows --example adblock_blocking_selftest
//!
//! 规则直接装进引擎（不走订阅下载）。一个回环服务器两个名字：页面开在 localhost 上，
//! 资源放在 127.0.0.1 上——对页面来说那是另一个站点，第一 / 第三方的规则才有的可查。
//!
//! 两边都看：
//!   · 服务器收到了哪些请求（拦下的请求不该到服务器）；
//!   · 页面里的结果：图片加载成没成、脚本跑没跑、元素藏没藏、fetch 拿到什么，由页面写进 document.title 报出来。
//! 另外把 WebView2 给各类资源报的种类（ResourceContext）和「当作所在页面」的地址记下来核对。
//! 结尾顺带查网页弹出的标签（window.open）：它的页面引擎是交给浏览器去导航的，事件接线和广告过滤要一样管用。

mod support;

use shell_windows::adblock::{self, Kind};
use shell_windows::shell;
use shell_windows::window::testing as ui;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use support::check;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;

/// 1×1 的透明 GIF
const PIXEL: [u8; 43] = [
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x21, 0xF9, 0x04,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
];

struct Server {
    port: u16,
    /// 收到的请求，每条是「方法 路径」
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn hit(&self, path: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|line| line.ends_with(&format!(" {path}"))).count()
    }

    fn forget(&self) {
        self.seen.lock().unwrap().clear();
    }
}

/// 只监听 127.0.0.1 的网站。每个连接处理一个请求：请求头读全了再答（答完就断的不算），记下路径。
/// `pages` 拿到端口才好写页面里的绝对地址
fn serve(pages: impl FnOnce(u16) -> Vec<(&'static str, &'static str, Vec<u8>)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
    let port = listener.local_addr().expect("端口").port();
    let pages: HashMap<String, (String, Vec<u8>)> =
        pages(port).into_iter().map(|(path, mime, body)| (path.to_string(), (mime.to_string(), body))).collect();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let (pages, log) = (pages.clone(), log.clone());
            std::thread::spawn(move || answer(stream, &pages, &log));
        }
    });
    Server { port, seen }
}

fn answer(mut stream: TcpStream, pages: &HashMap<String, (String, Vec<u8>)>, log: &Mutex<Vec<String>>) {
    let (mut head, mut chunk) = (Vec::new(), [0u8; 2048]);
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                head.extend_from_slice(&chunk[..n]);
                // 网页发来的只有 GET（视频可能带 Range），没有请求体：请求头结束了就是读全了
                if head.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let request = String::from_utf8_lossy(&head);
    let line = request.lines().next().unwrap_or("").to_string();
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    log.lock().unwrap().push(format!("{} {path}", line.split_whitespace().next().unwrap_or("")));
    let (status, ctype, body) = match pages.get(path.as_str()) {
        Some((mime, body)) => ("200 OK", mime.clone(), body.clone()),
        None => ("404 Not Found", "text/plain".to_string(), Vec::new()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.shutdown(Shutdown::Write);
}

/// 从页面报来的结果里取一项（平铺的 JSON，值是字符串、数字或 true / false）
fn field<'a>(json: &'a str, key: &str) -> &'a str {
    let start = json.find(&format!("\"{key}\":")).map(|i| i + key.len() + 3).unwrap_or(0);
    let rest = &json[start..];
    rest[..rest.find([',', '}']).unwrap_or(rest.len())].trim_matches('"')
}

/// 被试的页面。资源都用绝对地址指向 127.0.0.1，所以页面开在 localhost 上时它们全是第三方的。
/// `probe()` 把结果拼成 JSON 交给调用的一方（由它写进 document.title 报出来）
fn page_html(ip: &str) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>probe</title>
<link rel="stylesheet" href="http://{ip}/blocked/ad.css">
<script src="http://{ip}/blocked/ad.js"></script>
<script src="http://{ip}/keep/ok.js"></script>
<script src="http://{ip}/plain.js"></script>
<style>@font-face {{ font-family: AdFont; src: url("http://{ip}/blocked/ad.woff"); }}</style>
</head><body>
<img id="ad" src="http://{ip}/blocked/ad.png">
<img id="keep" src="http://{ip}/keep/ok.png">
<img id="domain" src="http://{ip}/blocked/domain.png">
<div id="banner" class="ad-banner">banner</div>
<div id="sponsor">sponsor</div>
<div id="plain" class="no-on-ip">plain</div>
<div style="font-family:AdFont">Aa</div>
<video id="video" src="http://{ip}/blocked/ad.mp4" preload="auto"></video>
<iframe id="frame" src="http://{ip}/blocked/doc.html"></iframe>
<script>
const R = {{}};
for (const id of ['ad', 'keep', 'domain']) {{
  const img = document.getElementById(id);
  img.addEventListener('load', () => R[id] = 'load');
  img.addEventListener('error', () => R[id] = 'error');
}}
window.probe = () => new Promise((resolve) => {{
  const out = Object.assign({{}}, R);
  out.adScript = typeof window.adRan !== 'undefined';
  out.keepScript = typeof window.keepRan !== 'undefined';
  out.plainScript = typeof window.plainRan !== 'undefined';
  out.banner = getComputedStyle(document.getElementById('banner')).display;
  out.sponsor = getComputedStyle(document.getElementById('sponsor')).display;
  out.plain = getComputedStyle(document.getElementById('plain')).display;
  const done = () => resolve(JSON.stringify(out));
  fetch('http://{ip}/blocked/data').then((r) => {{ out.fetchBlocked = r.status; }}, () => {{ out.fetchBlocked = 'error'; }})
    .then(() => fetch('http://{ip}/keep/data')).then((r) => r.text(), () => 'error')
    .then((text) => {{ out.fetchKeep = text; done(); }});
}});
</script></body></html>"#
    )
}

/// 网页弹出的标签打开的页面：一两样被拦的资源，和一处要藏的元素
fn opened_html(ip: &str) -> String {
    let script = "const img = document.getElementById('ad');
window.probe = () => Promise.resolve(JSON.stringify({
  adScript: typeof window.adRan !== 'undefined',
  banner: getComputedStyle(document.getElementById('banner')).display,
  ad: img.complete && img.naturalWidth > 0 ? 'load' : 'error'
}));";
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Opened Page</title>
<script src="http://{ip}/blocked/ad.js"></script></head><body>
<div id="banner" class="ad-banner">banner</div>
<img id="ad" src="http://{ip}/blocked/ad.png">
<script>{script}</script></body></html>"#
    )
}

fn pages(port: u16) -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let ip = format!("127.0.0.1:{port}");
    let pixel = PIXEL.to_vec();
    vec![
        ("/page", "text/html; charset=utf-8", page_html(&ip).into_bytes()),
        ("/opened", "text/html; charset=utf-8", opened_html(&ip).into_bytes()),
        ("/blocked/ad.js", "application/javascript", b"window.adRan = true;".to_vec()),
        ("/keep/ok.js", "application/javascript", b"window.keepRan = true;".to_vec()),
        ("/plain.js", "application/javascript", b"window.plainRan = true;".to_vec()),
        ("/blocked/ad.css", "text/css", b"#banner { color: red }".to_vec()),
        ("/blocked/ad.png", "image/gif", pixel.clone()),
        ("/keep/ok.png", "image/gif", pixel.clone()),
        ("/blocked/domain.png", "image/gif", pixel),
        ("/blocked/ad.woff", "font/woff", b"not a font, the request is what matters".to_vec()),
        ("/blocked/ad.mp4", "video/mp4", b"not a video, the request is what matters".to_vec()),
        ("/blocked/data", "text/plain", b"blocked-body".to_vec()),
        ("/keep/data", "text/plain", b"kept".to_vec()),
        ("/blocked/doc.html", "text/html; charset=utf-8", b"<!doctype html><title>ad doc</title>doc".to_vec()),
    ]
}

/// 装进引擎的规则。`{ip}` 是 127.0.0.1:端口：域名锚定带端口时，域名后面必须紧跟这个端口
fn rules(port: u16) -> Vec<String> {
    let ip = format!("127.0.0.1:{port}");
    [
        // 第三方的脚本一律拦；keep/ 下的脚本例外放行
        "||127.0.0.1^$third-party,script".to_string(),
        format!("@@||{ip}/keep/$script"),
        // 按种类拦
        "blocked/ad.png$image".to_string(),
        "blocked/ad.js$script".to_string(),
        "blocked/ad.css$stylesheet".to_string(),
        "blocked/ad.woff$font".to_string(),
        "blocked/ad.mp4$media".to_string(),
        "blocked/data$xhr".to_string(),
        "blocked/doc.html$document".to_string(),
        // 只在 127.0.0.1 的页面上拦
        "blocked/domain$domain=127.0.0.1".to_string(),
        // 元素隐藏：一处哪儿都藏，一处只在 127.0.0.1 上藏，一处除了 127.0.0.1 都藏
        "##.ad-banner".to_string(),
        "127.0.0.1###sponsor".to_string(),
        "~127.0.0.1##.no-on-ip".to_string(),
    ]
    .to_vec()
}

/// 换一套规则（None = 撤掉），等当前标签的过滤器跟上
fn use_rules(rules: Option<&[String]>) {
    match rules {
        Some(list) => adblock::testing::install(&list.iter().map(String::as_str).collect::<Vec<_>>()),
        None => adblock::testing::clear(),
    }
    ui::post_action(shell::Action::RulesChanged, 0);
    support::wait(5_000, "当前标签的过滤器挂上了 / 撤掉了", || shell::testing::adblock_on() == rules.is_some());
}

/// 打开一个地址，等页面加载完，把页面里 probe() 的结果取回来（页面把 JSON 写进标题）
fn probe(url: &str) -> String {
    ui::set_address_text(url);
    ui::address_key(VK_RETURN);
    support::wait(15_000, "页面加载完", || shell::testing::current().is_some_and(|c| c.url == url && !c.loading));
    // 上一个页面留下的标题是它的结果：等新页面自己的标题到了再问
    support::wait(10_000, "页面的标题到达", || shell::testing::current().is_some_and(|c| c.title == "probe"));
    shell::testing::execute("probe().then((r) => document.title = r)");
    support::wait(10_000, "页面报来结果", || shell::testing::current().is_some_and(|c| c.title.starts_with('{')));
    let title = shell::testing::current().map(|c| c.title).unwrap_or_default();
    check(!title.is_empty(), "拿到了页面报来的结果");
    title
}

/// 页面报来的一项和期望值比
fn expect(json: &str, third_party: bool) {
    // (项, 页面在 localhost 上时, 页面在 127.0.0.1 上时)
    for (key, other_site, same_site) in [
        ("ad", "error", "error"),
        ("keep", "load", "load"),
        ("domain", "load", "error"),
        ("adScript", "false", "false"),
        ("keepScript", "true", "true"),
        ("plainScript", "false", "true"),
        ("banner", "none", "none"),
        ("sponsor", "block", "none"),
        ("plain", "none", "block"),
        ("fetchKeep", "kept", "kept"),
    ] {
        check(field(json, key) == if third_party { other_site } else { same_site }, format!("{key} = {}（要 {}）", field(json, key), if third_party { other_site } else { same_site }));
    }
    // 被拦的 fetch 拿到的是壳回的 403（同源策略过不去的话页面只看到失败），总之不是 200
    check(field(json, "fetchBlocked") != "200", format!("fetchBlocked = {}（被拦）", field(json, "fetchBlocked")));
}

/// 服务器该收到的没收到的
fn expect_server(server: &Server, third_party: bool) {
    let ip_hits = |path: &str| server.hit(path);
    let (keep_script, plain_script, domain) = if third_party { (1, 0, 1) } else { (1, 1, 0) };
    for (path, want) in [
        ("/page", 1),
        ("/keep/ok.png", 1),
        ("/keep/ok.js", keep_script),
        ("/plain.js", plain_script),
        ("/blocked/domain.png", domain),
        ("/keep/data", 1),
    ] {
        check((ip_hits(path) > 0) == (want > 0), format!("服务器{} {path}（收到 {} 次）", if want > 0 { "收到" } else { "没收到" }, ip_hits(path)));
    }
    for path in ["/blocked/ad.png", "/blocked/ad.js", "/blocked/ad.css", "/blocked/ad.woff", "/blocked/ad.mp4", "/blocked/data", "/blocked/doc.html"] {
        check(ip_hits(path) == 0, format!("服务器没收到 {path}（拦下的请求到不了服务器）"));
    }
}

fn main() {
    support::init();
    let server = serve(pages);
    let ip = format!("127.0.0.1:{}", server.port);
    let rules = rules(server.port);
    let (on_other_site, on_same_site) = (format!("http://localhost:{}/page", server.port), format!("http://{ip}/page"));

    check(ui::hidden_window(None), "建窗口");
    support::wait(20_000, "起始页加载完", || {
        shell::testing::current().is_some_and(|c| c.has_webview && !c.loading)
    });
    check(!shell::testing::adblock_on(), "没装规则时请求过滤器不挂（每个请求都白问一遍）");

    use_rules(Some(&rules));
    adblock::testing::logging(true);

    // ---- 页面在 localhost 上：127.0.0.1 的资源都是第三方的 ----
    server.forget();
    let json = probe(&on_other_site);
    expect(&json, true);
    expect_server(&server, true);
    let requests = adblock::testing::take_requests();
    let kind_of = |suffix: &str| requests.iter().find(|(url, _, _)| url.ends_with(suffix)).map(|(_, kind, _)| format!("{kind:?}"));
    for (suffix, kind) in [
        ("/page", "Document"),
        ("/blocked/ad.png", "Image"),
        ("/keep/ok.png", "Image"),
        ("/blocked/ad.js", "Script"),
        ("/plain.js", "Script"),
        ("/blocked/ad.css", "Stylesheet"),
        ("/blocked/ad.woff", "Font"),
        ("/blocked/ad.mp4", "Media"),
        ("/blocked/data", "Raw"),
        ("/blocked/doc.html", "Document"),
    ] {
        check(kind_of(suffix).as_deref() == Some(kind), format!("WebView2 把 {suffix} 报成 {kind}（报的是 {:?}）", kind_of(suffix)));
    }
    let (mut asked, mut wrong) = (0, 0);
    for (url, _, page) in &requests {
        if url.contains("/blocked/") || url.contains("/keep/") || url.ends_with("/plain.js") {
            asked += 1;
            if *page != on_other_site {
                wrong += 1;
            }
        }
    }
    check(asked >= 8 && wrong == 0, format!("页面里的资源都按所在页面的地址 {on_other_site} 来判（{asked} 条，错的 {wrong} 条）"));

    // ---- 页面在 127.0.0.1 上：资源都是第一方的 ----
    server.forget();
    let json = probe(&on_same_site);
    expect(&json, false);
    expect_server(&server, false);

    // ---- 网页弹出的标签（window.open）----
    let opened = format!("http://{ip}/opened");
    let count = shell::testing::tab_count();
    shell::testing::execute(&format!("window.open('{opened}', '_blank')"));
    support::wait(10_000, "弹出的标签打开了它自己的页面", || shell::testing::tab_urls().contains(&opened));
    check(shell::testing::tab_count() == count + 1, format!("弹出的标签加进了标签栏（{} → {}）", count, shell::testing::tab_count()));
    support::wait(10_000, "弹出标签的标题报了上来", || shell::tab_titles().0.iter().any(|t| t == "Opened Page"));
    let index = shell::testing::tab_urls().iter().position(|u| *u == opened).unwrap_or(usize::MAX);
    ui::post_action(shell::Action::Select, index as i64);
    support::wait(5_000, "切到弹出的标签", || shell::testing::current().is_some_and(|c| c.url == opened));
    // 后台标签里图片的加载和 load 事件推迟到它显示出来才办完（Chromium 的做法，后台省资源）：
    // 「加载结束」是它的页面引擎报上来的——报得上来，说明它的事件接了线
    support::wait(10_000, "弹出的标签报了「加载结束」", || {
        shell::testing::current().is_some_and(|c| c.url == opened && !c.loading)
    });
    check(shell::testing::adblock_on(), "弹出的标签上也挂着过滤器");
    shell::testing::execute("probe().then((r) => document.title = r)");
    support::wait(10_000, "弹出标签报来结果", || shell::testing::current().is_some_and(|c| c.title.starts_with('{')));
    let title = shell::testing::current().map(|c| c.title).unwrap_or_default();
    for (key, want) in [("adScript", "false"), ("banner", "none"), ("ad", "error")] {
        check(field(&title, key) == want, format!("弹出的标签里 {key} = {}（要 {want}）", field(&title, key)));
    }
    check(server.hit("/opened") == 1 && server.hit("/blocked/ad.png") == 0 && server.hit("/blocked/ad.js") == 0, "弹出的标签：页面到了服务器，被拦的资源没到");

    // ---- 主文档被 $document 规则拦 ----
    let doc = format!("http://{ip}/blocked/doc.html");
    server.forget();
    ui::set_address_text(&doc);
    ui::address_key(VK_RETURN);
    support::wait(15_000, "被拦的导航有了结果", || shell::testing::current().is_some_and(|c| c.url == doc && !c.loading));
    check(server.hit("/blocked/doc.html") == 0, "主文档被拦：服务器没收到 /blocked/doc.html");
    check(shell::status().as_deref() == Some("已按广告过滤规则拦截"), format!("提示说的是被规则拦了，不是加载出错（{:?}）", shell::status()));
    let requests = adblock::testing::take_requests();
    check(requests.iter().any(|(url, kind, _)| url == &doc && *kind == Kind::Document), "主框架的文档请求也来问过（报的种类是 Document）");
    check(requests.iter().any(|(url, _, page)| url == &doc && page == &doc), "主文档的请求按它自己所在的页面来判");

    // ---- 撤掉规则：过滤器摘了，什么都不拦 ----
    use_rules(None);
    server.forget();
    let json = probe(&on_same_site);
    for (key, want) in [("ad", "load"), ("domain", "load"), ("adScript", "true"), ("plainScript", "true"), ("banner", "block"), ("sponsor", "block"), ("plain", "block"), ("fetchBlocked", "200"), ("fetchKeep", "kept")] {
        check(field(&json, key) == want, format!("撤掉规则后 {key} = {}（要 {want}）", field(&json, key)));
    }
    for path in ["/blocked/ad.png", "/blocked/ad.js", "/blocked/ad.css", "/blocked/ad.woff", "/blocked/ad.mp4", "/blocked/data", "/blocked/doc.html"] {
        check(server.hit(path) > 0, format!("撤掉规则后服务器收到 {path}"));
    }

    // ---- 再装回去 ----
    use_rules(Some(&rules));
    let json = probe(&on_same_site);
    let again = field(&json, "ad") == "error" && field(&json, "adScript") == "false" && field(&json, "banner") == "none";
    check(again, format!("重新装上规则后又拦上了（ad {}，adScript {}，banner {}）", field(&json, "ad"), field(&json, "adScript"), field(&json, "banner")));

    // ---- 规则生效时新开标签：它的第一个页面就藏着广告元素 ----
    ui::post_action(shell::Action::NewTab, 0);
    support::wait(5_000, "新标签建好了", || shell::testing::tab_count() == 3 && shell::testing::current().is_some_and(|c| c.has_webview && !c.loading));
    let json = probe(&on_same_site);
    let fresh = field(&json, "ad") == "error" && field(&json, "banner") == "none" && field(&json, "sponsor") == "none";
    check(fresh, format!("新标签的第一个页面：拦截和隐藏都生效（ad {}，banner {}，sponsor {}）", field(&json, "ad"), field(&json, "banner"), field(&json, "sponsor")));

    // ---- 刚挂上规则就导航，中间不让消息循环转：本地页面一眨眼就提交，「文档开始时注入」来不及回话。
    // 规则就绪的那一下放行暂缓的加载就是这时序，这一页也得藏着广告 ----
    use_rules(None);
    let list: Vec<&str> = rules.iter().map(String::as_str).collect();
    adblock::testing::install(&list);
    shell::run(shell::Action::RulesChanged as u32, 0);
    ui::set_address_text(&on_same_site);
    ui::address_key(VK_RETURN);
    support::wait(15_000, "页面加载完", || shell::testing::current().is_some_and(|c| c.url == on_same_site && !c.loading));
    support::wait(10_000, "页面的标题到达", || shell::testing::current().is_some_and(|c| c.title == "probe"));
    shell::testing::execute("probe().then((r) => document.title = r)");
    support::wait(10_000, "页面报来结果", || shell::testing::current().is_some_and(|c| c.title.starts_with('{')));
    let json = shell::testing::current().map(|c| c.title).unwrap_or_default();
    let instant = field(&json, "banner") == "none" && field(&json, "sponsor") == "none" && field(&json, "ad") == "error";
    check(instant, format!("刚挂上规则就导航的这一页：拦截和隐藏都生效（ad {}，banner {}，sponsor {}）", field(&json, "ad"), field(&json, "banner"), field(&json, "sponsor")));

    // ---- 广告过滤白名单：站点列表里的域名不过滤（拦截、隐藏都不生效）----
    let refresh = || {
        ui::post_action(shell::Action::RulesChanged, 0);
        support::run_for(80);
    };
    shell::testing::set_pref(|p| p.adblock_whitelist = "127.0.0.1".into());
    refresh();
    server.forget();
    let json = probe(&on_same_site);
    for (key, want) in [("ad", "load"), ("adScript", "true"), ("banner", "block"), ("sponsor", "block"), ("fetchBlocked", "200")] {
        check(field(&json, key) == want, format!("白名单站点不过滤：{key} = {}（要 {want}）", field(&json, key)));
    }
    check(server.hit("/blocked/ad.png") == 1 && server.hit("/blocked/ad.js") == 1, "白名单站点：被拦的资源也到了服务器");
    // 另一个站点（localhost）不在白名单里：照拦
    server.forget();
    let other = probe(&on_other_site);
    check(field(&other, "ad") == "error" && field(&other, "banner") == "none" && field(&other, "adScript") == "false", format!("不在白名单里的站点照常过滤（ad {}，banner {}）", field(&other, "ad"), field(&other, "banner")));
    shell::testing::set_pref(|p| p.adblock_whitelist.clear());
    refresh();

    // ---- 过滤类型：取消「图片」后图片不再拦，脚本等照拦；取消「隐藏页面元素」后不再藏广告位 ----
    shell::testing::set_pref(|p| p.adblock_types.image = false);
    refresh();
    let json = probe(&on_same_site);
    check(field(&json, "ad") == "load", format!("取消「图片」：图片广告放行（ad {}）", field(&json, "ad")));
    check(field(&json, "adScript") == "false" && field(&json, "banner") == "none", format!("取消「图片」：脚本照拦、隐藏照旧（adScript {}，banner {}）", field(&json, "adScript"), field(&json, "banner")));
    shell::testing::set_pref(|p| {
        p.adblock_types.image = true;
        p.adblock_types.hide = false;
    });
    refresh();
    let json = probe(&on_same_site);
    check(field(&json, "banner") == "block" && field(&json, "sponsor") == "block" && field(&json, "plain") == "block", format!("取消「隐藏页面元素」：广告位照常显示（banner {}，sponsor {}）", field(&json, "banner"), field(&json, "sponsor")));
    check(field(&json, "ad") == "error" && field(&json, "adScript") == "false", format!("取消「隐藏页面元素」：请求拦截照旧（ad {}，adScript {}）", field(&json, "ad"), field(&json, "adScript")));
    shell::testing::set_pref(|p| p.adblock_types = lite_core::adblock::FilterTypes::all());
    refresh();

    support::finish();
}
