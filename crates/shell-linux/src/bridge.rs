//! CEF 桥接：App 入口、每标签 Client 与各 handler、browser 创建。

use crate::shell::{self, Shell, Tab};
use crate::SHELL;
use cef::*;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

// ---- 键盘修饰位（cef_types.h）----
const SHIFT: u32 = 1 << 1;
const CTRL: u32 = 1 << 2;
const ALT: u32 = 1 << 3;

// ---- Windows 虚拟键码（CEF KeyEvent.windows_key_code）----
const VK_TAB: i32 = 0x09;
const VK_LEFT: i32 = 0x25;
const VK_RIGHT: i32 = 0x27;
const VK_0: i32 = 0x30;
const VK_L: i32 = 0x4C;
const VK_Q: i32 = 0x51;
const VK_R: i32 = 0x52;
const VK_T: i32 = 0x54;
const VK_W: i32 = 0x57;
const VK_D: i32 = 0x44;
const VK_F5: i32 = 0x74;
const VK_F11: i32 = 0x7A;
const VK_OEM_PLUS: i32 = 0xBB;
const VK_OEM_MINUS: i32 = 0xBD;

fn shell_up() -> Option<Rc<Shell>> {
    SHELL.with(|s| s.borrow().clone())
}

/// cookie 收集器：visit_url_cookies 的访问者，攒 "name=value"，
/// 遍历完成时回主线程 spawn 探测（带完整 cookie jar）
wrap_cookie_visitor! {
    struct CookieCollector {
        url: String,
        referrer: String,
        jar: RefCell<Vec<String>>,
    }

    impl CookieVisitor {
        fn visit(
            &self,
            cookie: Option<&Cookie>,
            count: i32,
            total: i32,
            _delete_cookie: Option<&mut i32>,
        ) -> i32 {
            if let Some(c) = cookie {
                self.jar
                    .borrow_mut()
                    .push(format!("{}={}", c.name, c.value));
            }
            if count + 1 >= total {
                let jar = self.jar.borrow().join("; ");
                let u = self.url.clone();
                let r = self.referrer.clone();
                // visit 在 CEF IO 线程：回主线程后再起探测线程
                glib::MainContext::default().invoke(move || {
                    spawn_probe(u, r, jar);
                });
            }
            1 // 继续（total==0 时不会被调，兜底见 visit_url_cookies 失败分支）
        }
    }
}

/// 起 popup 目标探测线程（cookie 已就绪/不可用）
fn spawn_probe(url: String, referrer: String, cookie: String) {
    std::thread::spawn(move || {
        let (is_dl, fname, total) = probe_download(&url, &referrer, &cookie);
        let (u, r, c) = (url.clone(), referrer.clone(), cookie.clone());
        glib::MainContext::default().invoke(move || {
            crate::shell::with_shell(|sh| {
                if is_dl {
                    sh.shell_download(&u, &r, &fname, total, &c);
                } else {
                    sh.new_tab_ref(&u, if r.is_empty() { None } else { Some(&r) });
                }
            });
        });
    });
}

/// 探测 popup 目标是否为附件下载（后台线程调用）。
/// 返回 (是否下载, 建议文件名, 总大小)。HEAD 带 Referer（站点校验
/// 需要）；HEAD 失败/非 200 时保守返回非下载（走正常开标签）。
fn probe_download(url: &str, referrer: &str, cookie: &str) -> (bool, String, u64) {
    let out = std::process::Command::new("curl")
        .args(["-sI", "-L", "--max-time", "10"])
        .args(if referrer.is_empty() { vec![] } else { vec!["-e".into(), referrer.clone()] })
        .args(if cookie.is_empty() { vec![] } else { vec!["-b".into(), cookie.clone()] })
        .arg(url)
        .output();
    let Ok(o) = out else { return (false, String::new(), 0) };
    if !o.status.success() {
        return (false, String::new(), 0);
    }
    let headers = String::from_utf8_lossy(&o.stdout).to_lowercase();
    let total = headers
        .lines()
        .find(|l| l.starts_with("content-length:"))
        .and_then(|l| l.split(':').nth(1))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    // attachment → 下载；文件名取 filename="..." 或 URL 尾段
    if headers.contains("content-disposition:") && headers.contains("attachment") {
        let name = headers
            .lines()
            .find(|l| l.contains("filename="))
            .and_then(|l| l.split("filename=").nth(1))
            .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| url_tail_name(url));
        return (true, name, total);
    }
    // octet-stream 且无 disposition：也按下载处理（文件名取尾段）
    if headers.contains("content-type: application/octet-stream") {
        return (true, url_tail_name(url), total);
    }
    (false, String::new(), 0)
}

/// URL 尾段作文件名（无后缀时给 download.bin）
fn url_tail_name(url: &str) -> String {
    let tail = url.rsplit('/').next().unwrap_or("");
    let tail = tail.split('?').next().unwrap_or("");
    let decoded = percent_decode(tail);
    if decoded.len() < 24 && !decoded.is_empty() {
        decoded
    } else {
        "download.bin".into()
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// CEF 光标类型 → gdk cursor 名（CSS cursor 规范名，gdk 3.94+ 支持）
fn cursor_type_to_name(t: &CursorType) -> &'static str {
    use CursorType as C;
    match *t {
        C::POINTER => "default",
        C::HAND => "pointer",
        C::IBEAM => "text",
        C::CROSS => "crosshair",
        C::WAIT => "wait",
        C::HELP => "help",
        C::EASTRESIZE | C::WESTRESIZE | C::EASTWESTRESIZE => "ew-resize",
        C::NORTHRESIZE | C::SOUTHRESIZE | C::NORTHSOUTHRESIZE => "ns-resize",
        C::NORTHEASTRESIZE | C::SOUTHWESTRESIZE => "nesw-resize",
        C::NORTHWESTRESIZE | C::SOUTHEASTRESIZE => "nwse-resize",
        C::COLUMNRESIZE => "col-resize",
        C::ROWRESIZE => "row-resize",
        C::MOVE => "move",
        C::PROGRESS => "progress",
        C::NOTALLOWED => "not-allowed",
        C::GRAB => "grab",
        C::GRABBING => "grabbing",
        C::ZOOMIN => "zoom-in",
        C::ZOOMOUT => "zoom-out",
        C::COPY => "copy",
        C::ALIAS => "alias",
        C::CONTEXTMENU => "context-menu",
        C::NODROP => "no-drop",
        C::CELL => "cell",
        C::VERTICALTEXT => "vertical-text",
        C::NONE => "",
        _ => "default",
    }
}

// ============ App：CEF 初始化入口 ============

wrap_app! {
    pub struct LiteApp {
        initial_url: String,
    }

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(LiteProcessHandler::new(self.initial_url.clone()))
        }
    }
}

thread_local! {
    /// 待触发的 CEF 泵 glib source（external_message_pump 模式，至多一个 pending）
    static PUMP_SRC: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

wrap_browser_process_handler! {
    struct LiteProcessHandler {
        initial_url: String,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            // 主窗口 + 首个标签（GTK 已就绪，同线程）
            let shell = Shell::create(&self.initial_url);
            SHELL.with(|s| *s.borrow_mut() = Some(shell.clone()));
            // 首个 tab 的收藏栏渲染发生在 SHELL 就绪之前（with_shell 取不到
            // 数据而显示空栏——收藏"消失"假象，实际 bookmarks.dat 完好），
            // 就绪后统一补刷一次
            shell.refresh_bookmark_bars();
        }

        /// external_message_pump：CEF 请求泵消息（可能来自 CEF 线程，需派发回主线程）。
        /// 一次性 source 执行完自动销毁，无需取消旧调度。
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            let delay = if delay_ms < 0 { 0 } else { delay_ms as u64 };
            glib::MainContext::default().invoke(move || {
                let pump = move || {
                    do_message_loop_work();
                    glib::ControlFlow::Break
                };
                if delay == 0 {
                    glib::idle_add_local(pump);
                } else {
                    glib::timeout_add_local(std::time::Duration::from_millis(delay), pump);
                }
            });
        }
    }
}

// ============ browser 创建 ============

/// JS 光标跟踪器：注入每个页面，监听焦点/点击/按键/选择变化，
/// 计算网页光标（输入框/文本域/contenteditable）的视图坐标，
/// 经 console.log 回报（on_console_message 解析 → set_cursor_location）。
/// 搜狗等候选窗模式不走 preedit，CEF 的组合范围回调不触发，
/// 候选窗跟随全靠此通道。
const CARET_TRACKER_JS: &str = r#"(function(){
if (window.__liteIme) return; window.__liteIme = 1;
function send(x,y,h){ if(x==null||isNaN(x))return;
  console.log('__ime_caret:'+JSON.stringify({x:Math.round(x),y:Math.round(y),h:Math.round(h||16)})); }
function caretRect(){
  var el=document.activeElement; if(!el)return null;
  var tag=el.tagName;
  if(tag==='INPUT'||tag==='TEXTAREA'){
    if(/^(button|submit|reset|checkbox|radio|file|image)$/.test(el.type))return null;
    var mirror=el.__imeMirror;
    if(!mirror){ mirror=document.createElement('div');
      document.body.appendChild(mirror);
      el.__imeMirror=mirror;
      var ms=mirror.style;
      ms.position='absolute'; ms.left='0'; ms.top='0'; ms.visibility='hidden';
      ms.whiteSpace='pre-wrap'; ms.wordWrap='break-word'; ms.overflow='hidden';
      ms.zIndex='-1000'; ms.pointerEvents='none';
    }
    var st=getComputedStyle(el);
    // 逐属性复制：computed style 的 border 简写为空，必须分解
    ['fontFamily','fontSize','fontWeight','fontStyle','fontVariant','letterSpacing',
     'wordSpacing','lineHeight','textTransform','textIndent','direction','tabSize',
     'paddingTop','paddingRight','paddingBottom','paddingLeft',
     'borderTopWidth','borderRightWidth','borderBottomWidth','borderLeftWidth',
     'boxSizing','textRendering'].forEach(function(k){
      mirror.style[k]=st[k];
    });
    // border 占位生效需要 style 非 none
    ['Top','Right','Bottom','Left'].forEach(function(s){
      mirror.style['border'+s+'Style']='solid';
    });
    mirror.style.width=el.clientWidth+'px';
    var single = tag==='INPUT';
    if(single){
      // 单行 input 文字垂直居中：mirror 定高 + flex 居中复现
      mirror.style.height=el.clientHeight+'px';
      mirror.style.display='flex';
      mirror.style.alignItems='center';
    }
    var pos=el.selectionStart||0;
    mirror.textContent=el.value.substring(0,pos);
    var span=document.createElement('span');
    span.textContent='.';
    mirror.appendChild(span);
    var r=el.getBoundingClientRect();
    var out={x:r.left+span.offsetLeft-el.scrollLeft,
             y:r.top+span.offsetTop-el.scrollTop,
             h:span.offsetHeight||16};
    mirror.removeChild(span);
    return out;
  }
  if(el.isContentEditable){
    var sel=window.getSelection();
    if(!sel.rangeCount)return null;
    var range=sel.getRangeAt(0).cloneRange();
    var rects=range.getClientRects();
    if(rects.length){
      var rr=rects[rects.length-1];
      return {x:rr.right,y:rr.top,h:rr.height||16};
    }
    // collapsed 光标取不到 rect：向前借一个字符同行测量（不插 DOM，
    // 避免行尾时探针字符掉到下一行导致 y 偏大一个行高）
    if(range.startContainer.nodeType===3 && range.startOffset>0){
      try{
        var n=range.startContainer, o=range.startOffset;
        range.setStart(n,o-1); range.setEnd(n,o);
        rects=range.getClientRects();
        if(rects.length){
          var lr=rects[rects.length-1];
          return {x:lr.right,y:lr.top,h:lr.height||16};
        }
      }catch(e){}
    }
    // 段首等无前字符场景：零宽探针（行首不会掉行，安全）
    var tmp=document.createElement('span');
    tmp.textContent='\u200b';
    range.insertNode(tmp);
    var rect=tmp.getBoundingClientRect();
    tmp.remove();
    if(!rect||(!rect.width&&!rect.height))return null;
    return {x:rect.left,y:rect.top,h:rect.height||16};
  }
  return null;
}
function report(){ var r=caretRect(); if(r)send(r.x,r.y,r.h); }
['focusin','keyup','click','selectionchange','input'].forEach(function(ev){
  document.addEventListener(ev,report,true);
});
// 下载按钮探测器：点击疑似下载控件时回报（定位"点击无反应"类问题）
document.addEventListener('click', e => {
  const el = e.target && e.target.closest ? e.target.closest('a,button,[role=button]') : null;
  if (!el) return;
  const t = (el.textContent||'').trim().slice(0,20);
  if (/下载|download|zip|下载包/i.test(t) || el.hasAttribute('download')) {
    console.log('DLBTN: tag='+el.tagName+' text='+t+
      ' href='+(el.href||'')+' dl='+(el.getAttribute('download')||''));
  }
}, true);
// fetch/XHR 探测：下载类请求发起时回报
const _fetch = window.fetch;
if (_fetch) window.fetch = function(u, o){
  try { console.log('FETCH: '+String(typeof u==='object'?u.url:u).slice(0,120)); } catch(e){}
  return _fetch.apply(this, arguments);
};
})();
"#;

/// OSR 模式创建 CEF browser（由 Tab 宿主 map 后调用）
/// 离屏渲染：on_paint 给 BGRA 帧，宿主（DrawingArea）自绘，无 X 子窗口。
/// referrer：来源页 URL（popup 接管场景）——带 Referer 的 load_request
/// 加载；部分站点（如 noi.cn 下载接口）校验 Referer，缺失即拒绝
pub fn spawn_browser_osr(tab: &Rc<Tab>, url: &str, _referrer: Option<&str>) {
    // Referer 不在此处理：初始导航的实际注入由 LiteRequestHandler 的
    // on_before_browse 完成（网络层，一定生效；load_request 在本环境
    // 探针实测静默无效，两版尝试均失败）
    let window_info = WindowInfo::default().set_as_windowless(0);
    let mut client = TabClient::new(tab.clone());
    let u = CefString::from(url);
    // 同步创建（cef-rs osr 官方姿势）：迫使 renderer 握手当场完成
    if let Some(browser) = browser_host_create_browser_sync(
        Some(&window_info),
        Some(&mut client),
        Some(&u),
        Some(&BrowserSettings::default()),
        None,
        None,
    ) {
        let frame = browser.main_frame().expect("main frame");
        if std::env::var("LITE_IME_LOG").is_ok() {
            println!("[spawn] url={url}");
        }
        frame.load_url(Some(&u));
    }
}

/// 构造带 Referer 的导航请求
fn request_with_referrer(url: &str, referrer: &str) -> Option<Request> {
    let mut req = request_create()?;
    req.set_url(Some(&CefString::from(url)));
    req.set_referrer(
        Some(&CefString::from(referrer)),
        ReferrerPolicy::NEVER_CLEAR_REFERRER,
    );
    Some(req)
}

// LiteResourceHandler 已移除：本环境（CEF headless）实测在
// on_before_resource_load 里 set_header_map 会导致请求被丢弃（echo
// 探针：注入执行但服务端零请求），且干扰新 tab 一切加载。下载类
// popup 改由壳层 curl 接管（见 on_before_popup / shell::Download）

// ============ RequestHandler：初始导航 Referer 注入（网络层）============

wrap_request_handler! {
    struct LiteRequestHandler {
        tab: Rc<Tab>,
    }

    impl RequestHandler {
        /// popup 接管的新标签首导航在此注入 Referer（tab.referrer 由
        /// on_before_popup 经 new_tab_ref 存入，取后即清——只对首个
        /// 主框架导航生效，后续导航不碰）。网络层拦截，探针实测
        /// load_request 静默无效后的可靠替代。
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: i32,
            is_redirect: i32,
        ) -> i32 {
            if is_redirect != 0 {
                return 0;
            }
            let (Some(f), Some(req)) = (frame, request) else { return 0 };
            if f.is_main() != 1 {
                return 0;
            }
            let ref_url = std::mem::take(&mut *self.tab.referrer.borrow_mut());
            if ref_url.is_empty() {
                return 0;
            }
            let mut map = CefStringMultimap::new();
            req.header_map(Some(&mut map));
            map.append("Referer", &ref_url);
            req.set_header_map(Some(&mut map));
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[ref] 首导航注入 Referer: {ref_url}");
            }
            0
        }

        /// 资源请求处理：已禁用——本环境（CEF headless）实测在
        /// on_before_resource_load 里 set_header_map 会导致请求被丢弃
        ///（echo 探针：注入执行但服务端零请求），且干扰新 tab 一切加载。
        /// 下载类 popup 改由壳层 curl 接管（见 on_before_popup）
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: i32,
            _is_download: i32,
            _request_initiator: Option<&CefStringUtf16>,
            _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            None
        }
    }
}

// ============ OSR RenderHandler：帧数据 + 视口 ============

wrap_render_handler! {
    struct OsrRenderHandler {
        tab: Rc<Tab>,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let (w, h) = self.tab.view.get();
                *rect = Rect { x: 0, y: 0, width: w.max(1), height: h.max(1) };
            }
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: i32,
            height: i32,
        ) {
            // 仅处理主视图（popup 帧暂忽略）
            if type_ != PaintElementType::VIEW {
                return;
            }
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let n = (width * height * 4) as usize;
            let buf = unsafe { std::slice::from_raw_parts(buffer, n) }.to_vec();
            *self.tab.frame.borrow_mut() = Some((buf, width, height));
            self.tab.host.queue_draw();
        }

        /// 视图坐标 → 屏幕坐标（CEF 内部 IME / 弹窗定位依赖）。
        /// OSR 视图就是 host DrawingArea，host 的 gdk window 屏幕原点即视图原点。
        fn screen_point(
            &self,
            _browser: Option<&mut Browser>,
            view_x: i32,
            view_y: i32,
            screen_x: Option<&mut i32>,
            screen_y: Option<&mut i32>,
        ) -> i32 {
            let Some(w) = self.tab.host.window() else { return 0 };
            let (_, ox, oy) = w.origin();
            if let Some(x) = screen_x {
                *x = ox + view_x;
            }
            if let Some(y) = screen_y {
                *y = oy + view_y;
            }
            1
        }

        /// IME 组合范围变化：CEF 报告的字符块（视图坐标）精确锚定候选窗。
        /// （组合期间的权威数据源，覆盖 JS 估算值）
        fn on_ime_composition_range_changed(
            &self,
            _browser: Option<&mut Browser>,
            _selected_range: Option<&Range>,
            character_bounds: Option<&[Rect]>,
        ) {
            let Some(bounds) = character_bounds else { return };
            let Some(r) = bounds.first() else { return };
            self.tab.ime_caret_view(r.x, r.y, r.height);
        }
    }
}

// ============ Client：每标签一个 ============

wrap_client! {
    struct TabClient {
        tab: Rc<Tab>,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(OsrRenderHandler::new(self.tab.clone()))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(LiteDisplayHandler::new(self.tab.clone()))
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(LiteLoadHandler::new(self.tab.clone()))
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(LiteLifeSpanHandler::new(self.tab.clone()))
        }

        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(LiteKeyboardHandler::new(self.tab.clone()))
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(LiteDownloadHandler::new(RefCell::new(String::new())))
        }

        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(LiteContextMenu::new())
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            // 诊断开关：LITE_NO_REQH=1 时禁用（二分定位 RequestHandler
            // 注册与页面加载死寂的因果关系）
            if std::env::var("LITE_NO_REQH").is_ok() {
                return None;
            }
            Some(LiteRequestHandler::new(self.tab.clone()))
        }
    }
}

// ============ ContextMenu：网页右键菜单（OSR 模式需自绘） ============

wrap_context_menu_handler! {
    struct LiteContextMenu;

    impl ContextMenuHandler {
        /// 返回 1 = 自绘菜单（OSR 模式下 CEF 无法弹原生菜单）
        fn run_context_menu(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            _model: Option<&mut MenuModel>,
            callback: Option<&mut RunContextMenuCallback>,
        ) -> i32 {
            // params（Option<&mut>）只能消费一次：坐标先取好
            let (mx, my) = params.map(|p| (p.xcoord(), p.ycoord())).unwrap_or((-1, -1));
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[menu] run_context_menu called pos=({mx},{my})");
            }
            let Some(b) = browser.map(|x| x.clone()) else { return 0 };
            let cb = callback.cloned();
            let bid = b.identifier() as i64;

            let menu = gtk::Menu::new();
            let mut add_item = |menu: &gtk::Menu, label: &str, b: Browser, f: fn(&Browser)| {
                let mi = gtk::MenuItem::with_label(label);
                let b2 = b.clone();
                mi.connect_activate(move |_| f(&b2));
                menu.append(&mi);
            };            add_item(&menu, "← 后退", b.clone(), |b| b.go_back());
            add_item(&menu, "→ 前进", b.clone(), |b| b.go_forward());
            add_item(&menu, "⟳ 重新加载", b.clone(), |b| b.reload());
            let sep = gtk::SeparatorMenuItem::new();
            menu.append(&sep);
            // 收藏当前页（按当前 tab 的 URL 状态切换文案）
            {
                let url_now = crate::shell::with_shell(|sh| {
                    sh.current_tab().map(|t| t.url.borrow().clone())
                })
                .flatten()
                .unwrap_or_default();
                let starred = crate::shell::with_shell(|sh| sh.bookmarks.contains(&url_now))
                    .unwrap_or(false);
                let label = if starred { "移除收藏" } else { "☆ 添加到收藏夹" };
                let bmk = gtk::MenuItem::with_label(label);
                bmk.connect_activate(move |_| {
                    crate::shell::with_shell(|sh| {
                        if let Some(t) = sh.current_tab() {
                            sh.toggle_bookmark_current(&t);
                        }
                    });
                });
                menu.append(&bmk);
            }
            let sep2 = gtk::SeparatorMenuItem::new();
            menu.append(&sep2);
            add_item(&menu, "复制", b.clone(), |b| {
                b.main_frame().expect("frame").execute_java_script(
                    Some(&CefString::from("document.execCommand('copy')")),
                    Some(&CefString::from("ctx")), 0);
            });
            add_item(&menu, "粘贴", b.clone(), |b| {
                // 从 GTK 剪贴板读文本，经 JS 插入（OSR 无法走 CEF 原生粘贴）
                use gtk::gdk;
                let display = gdk::Display::default();
                let text = display
                    .as_ref()
                    .and_then(|d| gtk::Clipboard::default(d))
                    .and_then(|c| c.wait_for_text());
                if let Some(text) = text {
                    let esc = text.replace('\\', "\\\\").replace('\'', "\\'").replace('\n', "\\n");
                    let js = format!("document.execCommand('insertText', false, '{esc}')");
                    b.main_frame().expect("frame").execute_java_script(
                        Some(&CefString::from(js.as_str())),
                        Some(&CefString::from("ctx")), 0);
                }
            });
            add_item(&menu, "全选", b, |b| {
                b.main_frame().expect("frame").execute_java_script(
                    Some(&CefString::from("document.execCommand('selectAll')")),
                    Some(&CefString::from("ctx")), 0);
            });

            // 菜单关闭（选择执行或点外部）后通知 CEF 取消原生菜单状态
            let cb2 = cb.clone();
            menu.connect_selection_done(move |_m| {
                if let Some(cb) = cb2.as_ref() {
                    cb.cancel();
                }
            });

            menu.show_all();
            // 系统性弹出时机：不自弹。CEF 在右键**按下**时同步回调本函数
            //（Windows 语义），而 GTK/Linux 惯例是**释放**时弹菜单；直接弹
            // 会被紧随的释放事件当"点外部"关掉（闪没）。这里只构造并存入
            // pending，host 的右键释放处理器弹出（GTK implicit grab 保证
            // 释放事件必然回到 host，不会丢）
            let (sx, sy) = shell_up()
                .and_then(|sh| sh.tab_by_id(bid))
                .map(|t| t.view_to_screen(mx, my))
                .unwrap_or((-1, -1));
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[menu] pending view=({mx},{my}) screen=({sx},{sy})");
            }
            if let Some(sh) = shell_up() {
                // 释放已先于本回调发生（CEF 异步派发晚于 GTK）→ 立即弹出
                // 安全；否则 pending 等 host 的释放事件来弹
                let seen = sh.menu_release_seen.replace(false);
                *sh.pending_menu.borrow_mut() = Some(crate::shell::PendingMenu { menu, x: sx, y: sy });
                if seen {
                    sh.pop_pending_menu();
                }
            }
            1
        }
    }
}

// ============ Display：标题 / 地址 / 进度 ============

wrap_display_handler! {
    struct LiteDisplayHandler {
        tab: Rc<Tab>,
    }

    impl DisplayHandler {
        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            let Some(b) = browser else { return };
            let bid = b.identifier() as i64;
            let title = title.map(|s| s.to_string()).unwrap_or_default();
            if let Some(sh) = shell_up() {
                sh.set_tab_title(bid, &title);
            }
        }

        fn on_address_change(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>, url: Option<&CefString>) {
            let Some(b) = browser else { return };
            let bid = b.identifier() as i64;
            let url = url.map(|s| s.to_string()).unwrap_or_default();
            if let Some(sh) = shell_up() {
                sh.set_tab_url(bid, &url);
            }
        }

        fn on_loading_progress_change(&self, browser: Option<&mut Browser>, progress: f64) {
            let Some(b) = browser else { return };
            let bid = b.identifier() as i64;
            if let Some(sh) = shell_up() {
                sh.set_progress_for(bid, (progress * 100.0) as i32);
            }
        }

        /// OSR 光标跟随：网页元素的光标类型（文字 I-beam/手型/调整大小…）
        /// 映射到 gdk cursor 挂到 host window（CEF 不会自己改系统光标）
        fn on_cursor_change(
            &self,
            browser: Option<&mut Browser>,
            _cursor: u64,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> i32 {
            let name = cursor_type_to_name(&type_);
            let Some(b) = browser else { return 0 };
            let bid = b.identifier() as i64;
            let Some(sh) = shell_up() else { return 0 };
            let Some(t) = sh.tab_by_id(bid) else { return 0 };
            let Some(w) = t.host.window() else { return 0 };
            match name {
                "" => w.set_cursor(None as Option<&gtk::gdk::Cursor>), // CT_NONE 隐藏
                n => {
                    if let Some(c) = gtk::gdk::Display::default()
                        .and_then(|d| gtk::gdk::Cursor::from_name(&d, n))
                    {
                        w.set_cursor(Some(&c));
                    }
                }
            }
            1
        }

        /// JS 光标跟踪器的回报通道：__ime_caret:{"x":..,"y":..,"h":..}
        /// （视图坐标）→ IMContext 光标位置，fcitx 候选窗跟随网页光标
        fn on_console_message(
            &self,
            browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: i32,
        ) -> i32 {
            let Some(msg) = message else { return 0 };
            let text = msg.to_string();
            // 页面 console 全量透传（LITE_IME_LOG 下）——JS 报错可见
            if std::env::var("LITE_IME_LOG").is_ok() && !text.starts_with("__ime_caret:") {
                println!("[console] {text}");
            }
            // 输入探针通道（LITE_IME_LOG=1 时打印页面事件流）
            if let Some(ev) = text.strip_prefix("EV:") {
                if std::env::var("LITE_IME_LOG").is_ok() {
                    println!("[ev] {ev}");
                }
                return 0;
            }
            let Some(text) = text.strip_prefix("__ime_caret:") else { return 0 };
            // 简易 JSON 数值提取（固定三个数字字段，避免引依赖）
            let get = |key: &str| -> Option<i32> {
                let pat = format!("\"{key}\":");
                let i = text.find(&pat)? + pat.len();
                let rest = &text[i..];
                let end = rest
                    .find(|c: char| !c.is_ascii_digit() && c != '-')
                    .unwrap_or(rest.len());
                rest[..end].parse::<i32>().ok()
            };
            if let (Some(x), Some(y)) = (get("x"), get("y")) {
                let h = get("h").unwrap_or(16);
                if std::env::var("LITE_IME_LOG").is_ok() {
                    println!("[ime] caret msg view=({x},{y}) h={h}");
                }
                if let Some(b) = browser {
                    let bid = b.identifier() as i64;
                    if let Some(t) = shell_up().and_then(|sh| sh.tab_by_id(bid)) {
                        t.ime_caret_view(x, y, h);
                    }
                }
            }
            0 // 不拦截，消息照常处理
        }
    }
}

// ============ Load：加载状态（按钮/进度条收尾）============

wrap_load_handler! {
    struct LiteLoadHandler {
        tab: Rc<Tab>,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            browser: Option<&mut Browser>,
            is_loading: i32,
            can_go_back: i32,
            can_go_forward: i32,
        ) {
            // 回调内禁调 CEF API：状态直接用参数（纯 GTK 更新）
            let bid = browser.map(|b| b.identifier() as i64).unwrap_or(-1);
            if let Some(sh) = shell_up() {
                sh.update_nav_state_for(bid, is_loading != 0, can_go_back != 0, can_go_forward != 0);
            }
        }

        /// 页面加载完成：注入光标跟踪器（候选窗跟随的数据源）
        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: i32,
        ) {
            let Some(f) = frame else { return };
            if f.is_main() != 1 {
                return;
            }
            f.execute_java_script(
                Some(&CefString::from(CARET_TRACKER_JS)),
                Some(&CefString::from("lite-ime-caret")),
                0,
            );
        }
    }
}

// ============ LifeSpan：创建 / 弹窗 / 关闭 ============

wrap_life_span_handler! {
    struct LiteLifeSpanHandler {
        tab: Rc<Tab>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser.map(|b| b.clone()) else { return };
            let bid = browser.identifier() as i64;
            if std::env::var("LITE_HEARTBEAT").is_ok() {
                println!("[cef] browser created id={bid}");
            }
            self.tab.bid.set(bid);
            // 直接存入 tab。注意：sync 创建会在 Shell::create 内部同步走到这里，
            // 全局 SHELL 尚未就绪（shell_up() 为 None），绝不能依赖它。
            *self.tab.browser.borrow_mut() = Some(browser);
        }

        /// target=_blank / window.open → 接管为新标签
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            let url = target_url
                .map(|s| s.to_string())
                .unwrap_or_else(|| shell::START_URL.to_string());
            // 源页 URL 作 Referer（站点的下载/资源接口常校验）
            let referrer = crate::shell::with_shell(|sh| {
                sh.current_tab().map(|t| t.url.borrow().clone())
            })
            .flatten()
            .unwrap_or_default();
            if std::env::var("LITE_IME_LOG").is_ok() {
                println!("[popup] url={url} referrer={referrer:?}");
            }
            // 壳层下载接管：CEF 网络栈在本机不可靠（注入 Referer 的
            // 三种姿势全部失败且干扰加载），下载类 popup（Content-
            // Disposition: attachment）改由壳进程 curl 直下。探测在
            // 后台线程（不阻塞 UI），结果回主线程分发：
            //   attachment → shell_download（保存框 + curl 带 Referer）
            //   其他 → 正常开新标签（带 Referer 基础设施，on_before_browse）
            {
                let u = url.clone();
                let r = referrer.clone();
                // 先异步收集浏览器会话 cookie（goj.wiki 等需登录站点：
                // curl 无 cookie 时探测/下载都被 302 到登录页），
                // 完成后回主线程再 spawn 探测线程
                let Some(cm) = cookie_manager_get_global_manager(None) else {
                    spawn_probe(u, r, String::new());
                    return 1;
                };
                let mut vis =
                    CookieCollector::new(u.clone(), r.clone(), RefCell::new(Vec::new()));
                let ok = cm.visit_url_cookies(Some(&CefString::from(u.as_str())), 1, Some(&mut vis));
                if ok != 1 {
                    spawn_probe(u, r, String::new());
                }
            }
            1 // 已自行处理，取消 CEF 默认弹窗
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let Some(b) = browser else { return };
            let bid = b.identifier() as i64;
            if let Some(sh) = shell_up() {
                sh.tab_closed(bid);
            }
        }
    }
}

// ============ Keyboard：全局快捷键 ============

wrap_keyboard_handler! {
    struct LiteKeyboardHandler {
        tab: Rc<Tab>,
    }

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            _browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: Option<&mut sys::XEvent>,
            _is_keyboard_shortcut: Option<&mut i32>,
        ) -> i32 {
            let Some(ev) = event else { return 0 };
            // 只处理按下（RAWKEYDOWN），忽略 CHAR/KEYUP
            if *ev.type_.as_ref() != sys::cef_key_event_type_t::KEYEVENT_RAWKEYDOWN {
                return 0;
            }
            let key = ev.windows_key_code;
            let m = ev.modifiers;
            let ctrl = m & CTRL != 0;
            let alt = m & ALT != 0;
            let shift = m & SHIFT != 0;
            let Some(sh) = shell_up() else { return 0 };

            let handled = if ctrl && !alt {
                match key {
                    VK_T => {
                        sh.new_tab(shell::START_URL);
                        true
                    }
                    VK_W => {
                        if let Some(b) = sh.cur_browser() {
                            b.host().expect("host").close_browser(0);
                        }
                        true
                    }
                    VK_Q => {
                        sh.quit(true);
                        true
                    }
                    VK_L => {
                        sh.focus_entry();
                        true
                    }
                    VK_D => {
                        // Ctrl+D 收藏当前页
                        if let Some(t) = sh.current_tab() {
                            sh.toggle_bookmark_current(&t);
                        }
                        true
                    }
                    VK_R => {
                        if let Some(b) = sh.cur_browser() {
                            b.reload();
                        }
                        true
                    }
                    VK_TAB => {
                        let n = sh.notebook.n_pages();
                        if n > 1 {
                            let cur = sh.notebook.current_page().unwrap_or(0);
                            let next = if shift {
                                (cur + n - 1) % n
                            } else {
                                (cur + 1) % n
                            };
                            sh.notebook.set_current_page(Some(next));
                        }
                        true
                    }
                    VK_0 => {
                        sh.zoom_reset();
                        true
                    }
                    VK_OEM_PLUS | 0x3D => {
                        sh.zoom(0.25);
                        true
                    }
                    VK_OEM_MINUS | 0x2D => {
                        sh.zoom(-0.25);
                        true
                    }
                    _ => false,
                }
            } else if alt && !ctrl {
                match key {
                    VK_LEFT => {
                        if let Some(b) = sh.cur_browser() {
                            b.go_back();
                        }
                        true
                    }
                    VK_RIGHT => {
                        if let Some(b) = sh.cur_browser() {
                            b.go_forward();
                        }
                        true
                    }
                    _ => false,
                }
            } else if !ctrl && !alt {
                match key {
                    VK_F5 => {
                        if let Some(b) = sh.cur_browser() {
                            b.reload();
                        }
                        true
                    }
                    VK_F11 => {
                        sh.toggle_fullscreen();
                        true
                    }
                    _ => false,
                }
            } else {
                false
            };
            handled as i32
        }
    }
}

// ============ Download：保存对话框 + 进度提示 ============

wrap_download_handler! {
    struct LiteDownloadHandler {
        // 最近一次下载的文件名（进度提示显示用）
        last_name: RefCell<String>,
    }

    impl DownloadHandler {
        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> i32 {
            if std::env::var("LITE_IME_LOG").is_ok() {
                let url = download_item
                    .map(|d| {
                        let u = d.url();
                        let raw: Option<&cef::sys::_cef_string_utf16_t> = (&u).into();
                        raw.map(|r| CefString::from(r as *const _ as *mut _).to_string())
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                println!("[dl] CEF 下载管线触发: {url}");
            }
            let Some(cb) = callback.cloned() else { return 0 };
            let name: String = suggested_name
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "下载文件".to_string());
            *self.last_name.borrow_mut() = name.clone();

            let Some(sh) = shell_up() else { return 0 };
            let dlg = gtk::FileChooserDialog::new(
                Some("保存文件"),
                Some(&sh.window),
                gtk::FileChooserAction::Save,
            );
            dlg.add_buttons(&[
                ("取消", gtk::ResponseType::Cancel),
                ("保存", gtk::ResponseType::Accept),
            ]);
            dlg.set_current_name(&name);
            dlg.set_do_overwrite_confirmation(true);

            dlg.connect_response(move |d, resp| {
                if resp == gtk::ResponseType::Accept {
                    if let Some(path) = d.filename() {
                        let p = path.to_string_lossy().to_string();
                        cb.cont(Some(&CefString::from(p.as_str())), 0);
                    }
                }
                // 未调用 cont 即取消下载（callback 释放）
                unsafe { d.destroy(); }
            });
            dlg.show();
            0
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            _callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let Some(sh) = shell_up() else { return };
            let name = self.last_name.borrow().clone();
            if item.is_complete() != 0 {
                sh.set_status(Some(&format!("✓ 已保存 {name}")));
                // 3 秒后隐藏（一次性）
                glib::timeout_add_local(std::time::Duration::from_secs(3), || {
                    if let Some(sh) = shell_up() {
                        sh.set_status(None);
                    }
                    glib::ControlFlow::Break
                });
            } else if item.is_canceled() != 0 || item.is_interrupted() != 0 {
                // 取消/中断不弹（浮动通知只发有意义的事件）
            } else if item.is_in_progress() != 0 {
                // 进行中不弹 toast（高频）；完成事件走 is_complete 分支
            }
        }
    }
}
