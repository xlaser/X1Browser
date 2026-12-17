//! WebView2 封装：环境（所有标签共用一个浏览器进程树）、每个标签一个控制器、事件接线。
//! 事件回调只认标签 ID——回调到达时标签可能已经关了，由壳按 ID 查找，找不到就忽略。
//!
//! 页面数据：内存模式（默认）给每个控制器开 InPrivate，Cookie/缓存在浏览器进程的内存里，
//! 不落盘；磁盘模式不开，登录态保留在 WebView2 的用户数据目录。
//! 这一步对应 macOS 版的 nonPersistentDataStore / defaultDataStore。

use crate::shell;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use webview2_com::{
    take_pwstr, AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CapturePreviewCompletedHandler, ClearBrowsingDataCompletedHandler, ContainsFullScreenElementChangedEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DevToolsProtocolEventReceivedEventHandler, DOMContentLoadedEventHandler, DocumentTitleChangedEventHandler, DownloadStartingEventHandler, ExecuteScriptCompletedHandler,
    HistoryChangedEventHandler,
    MoveFocusRequestedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    SourceChangedEventHandler, WebResourceRequestedEventHandler, WebResourceResponseReceivedEventHandler,
    WindowCloseRequestedEventHandler,
};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::core::{Interface, PCWSTR, PWSTR, BOOL};
use windows::Win32::Foundation::{E_UNEXPECTED, HGLOBAL, HWND};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET};

/// 注入的隐藏脚本：脚本的原文，和 WebView2 给它的 ID（异步回话才有；换规则时先撤掉旧的）
#[derive(Default)]
struct Cosmetic {
    script: String,
    id: Option<String>,
}

/// 文档开始时注入的 localStorage 恢复脚本（见 [`crate::localstore`]）：只针对一个 origin。
/// 换了一份时旧的不马上撤，等新的挂上再撤：中间那一刻始终有一份管用
/// （它们都只补缺的键，前后脚各跑一遍也不碍事）
#[derive(Default)]
struct Restore {
    origin: String,
    script: String,
    id: Option<String>,
    /// 等新的挂上才撤的旧脚本：(origin, ID)
    old: Vec<(String, String)>,
}

impl Restore {
    /// 此刻有没有一份针对当前 origin 的脚本挂在上面。没脚本可挂也算有
    fn covered(&self) -> bool {
        self.script.is_empty() || self.id.is_some() || self.old.iter().any(|(origin, _)| origin == &self.origin)
    }
}

/// 撤掉几份文档开始时注入的脚本
fn remove_scripts(core: &ICoreWebView2, ids: impl IntoIterator<Item = String>) {
    for id in ids {
        unsafe {
            let _ = core.RemoveScriptToExecuteOnDocumentCreated(PCWSTR(crate::win::wide(&id).as_ptr()));
        }
    }
}

/// 一个标签的 WebView2：控制器 + 核心。丢弃时关闭（页面进程随之退出）
pub struct WebView {
    pub controller: ICoreWebView2Controller,
    pub core: ICoreWebView2,
    /// 广告过滤的请求过滤器挂上了（撤的时候用同一对参数）
    adblock: Cell<bool>,
    /// 和「脚本加上了」的完成回调共用
    cosmetic: Rc<RefCell<Cosmetic>>,
    /// 文档开始时注入的脚本先不注册（弹出窗口的引擎，第一次导航提交之前）
    doc_scripts_deferred: Cell<bool>,
    /// 这个页面引擎属于哪个标签：恢复脚本挂上时要告诉壳（它在等这次挂上）
    tab_id: Cell<u64>,
    restore: Rc<RefCell<Restore>>,
    /// 现在这个文档的 localStorage 恢复过（或者用不着）。没恢复过不 dump，见 localstore.rs
    restored: Cell<bool>,
    /// 有一次 dump 还没回来
    dumping: Rc<Cell<bool>>,
}

impl WebView {
    /// 这个页面引擎属于哪个标签（接线时登记）
    pub fn set_tab_id(&self, tab_id: u64) {
        self.tab_id.set(tab_id);
    }

    /// 标签要打开 `url` 之前、快照或策略变了之后调用：给这个引擎换上 `want`（origin, 脚本；见 [`crate::localstore::restore_for`]，
    /// None = 用不着了）。和现在挂着的同一份就不动。弹出窗口的引擎第一次导航提交之前只记下不注册（见 [`open_popup`]）
    pub fn sync_restore(&self, want: Option<(&str, &str)>) {
        let replaced = {
            let mut r = self.restore.borrow_mut();
            match want {
                Some((origin, script)) if r.origin == origin && r.script == script => false,
                Some((origin, script)) => {
                    let was = r.origin.clone();
                    if let Some(old) = r.id.take() {
                        r.old.push((was, old));
                    }
                    (r.origin, r.script) = (origin.to_string(), script.to_string());
                    true
                }
                None => {
                    let gone = std::mem::take(&mut r.old).into_iter().map(|(_, id)| id).chain(r.id.take());
                    *r = Restore::default();
                    remove_scripts(&self.core, gone);
                    false
                }
            }
        };
        if replaced && !self.doc_scripts_deferred.get() {
            self.register_restore();
        }
    }

    /// 现在这一份恢复脚本还没挂上，也没有同一 origin 的旧脚本顶着：页面引擎刚建好的话，第一个地址等一等再加载
    pub fn restore_pending(&self) -> bool {
        !self.restore.borrow().covered()
    }

    fn register_restore(&self) {
        let added = self.restore.borrow().script.clone();
        if added.is_empty() {
            return;
        }
        let slot = self.restore.clone();
        let core = self.core.clone();
        let tab_id = self.tab_id.get();
        let wide = crate::win::wide(&added);
        let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_result, id| {
            let gone = {
                let mut r = slot.borrow_mut();
                if r.script != added || id.is_empty() {
                    // 回话到的时候脚本已经又换过一轮：这一份迟到了，直接撤掉
                    drop(r);
                    remove_scripts(&core, [id]);
                    return Ok(());
                }
                // 同一份脚本前后注册了两次的话，先挂上的那个也不要了
                let mut gone = std::mem::take(&mut r.old).into_iter().map(|(_, id)| id).collect::<Vec<_>>();
                gone.extend(r.id.replace(id));
                gone
            };
            remove_scripts(&core, gone);
            // 等着这次挂上的加载可以发了。不在 WebView2 的回调里导航：投给窗口过程
            shell::post_arg(shell::Action::RestoreReady, tab_id as i64);
            Ok(())
        }));
        unsafe {
            let _ = self.core.AddScriptToExecuteOnDocumentCreated(PCWSTR(wide.as_ptr()), &done);
        }
    }

    /// 文档提交了：它要的那份恢复脚本要是还没挂上（重定向到了别的 origin、注册没赶上这次提交），当场补一针。
    /// 回来之后这个文档算是恢复过，可以从中 dump 了。调用前先用 [`WebView::sync_restore`] 对到这个文档的地址上
    pub fn restore_committed(&self) {
        let script = {
            let r = self.restore.borrow();
            (!r.covered()).then(|| r.script.clone())
        };
        if let Some(script) = script {
            self.execute_script(&script);
        }
        self.restored.set(true);
    }

    /// 执行一次 localStorage dump（见 [`crate::localstore::poll`]）：这个文档恢复过、还停在 `origin` 上、
    /// 上一次已经回来才发；回话带着结果的 JSON 交给 `done`。返回 false = 没发
    pub fn dump(&self, origin: &str, done: impl FnOnce(String) + 'static) -> bool {
        if !self.restored.get() || self.dumping.get() || crate::localstore::origin_of(&self.source()).as_deref() != Some(origin) {
            return false;
        }
        self.dumping.set(true);
        let busy = self.dumping.clone();
        let sent = self.eval_script(crate::localstore::DUMP_EXPR, move |json| {
            busy.set(false);
            done(json);
        });
        if !sent {
            self.dumping.set(false);
        }
        sent
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        unsafe { let _ = self.controller.Close(); }
    }
}

thread_local! {
    static ENV: RefCell<Option<ICoreWebView2Environment>> = const { RefCell::new(None) };
    /// 等着关闭的 WebView：事件回调里不能关（Close 不允许重入），排到下一次消息循环再关
    static TO_CLOSE: RefCell<Vec<WebView>> = const { RefCell::new(Vec::new()) };
    /// 自检用：追加给页面引擎的启动参数（见 [`testing::browser_args`]）
    static EXTRA_ARGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub fn environment() -> Option<ICoreWebView2Environment> {
    ENV.with_borrow(|slot| slot.clone())
}

/// 自检接口（examples 用）
#[doc(hidden)]
pub mod testing {
    use super::*;

    thread_local! {
        /// 页面打到控制台的消息（调试协议 Log / Runtime 域的事件，JSON 文本）
        static CONSOLE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        /// 记着控制台：之后新建的页面引擎也要接上
        static CONSOLE_ON: Cell<bool> = const { Cell::new(false) };
        /// 页面来要过的权限（COREWEBVIEW2_PERMISSION_KIND 的数值）
        static PERMISSIONS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
        /// 自检用：权限一律给（产品里一律不给）
        static ALLOW_ALL: Cell<bool> = const { Cell::new(false) };
    }

    /// 自检用：权限一律给。默认一律不给（摄像头 / 麦克风 / 定位）
    pub fn allow_permissions(on: bool) {
        ALLOW_ALL.with(|flag| flag.set(on));
    }

    /// 取走页面来要过的权限（COREWEBVIEW2_PERMISSION_KIND 的数值）。不触发任何请求
    pub fn take_permissions() -> Vec<i32> {
        PERMISSIONS.with_borrow_mut(std::mem::take)
    }

    pub(super) fn note_permission(kind: i32) {
        PERMISSIONS.with_borrow_mut(|list| list.push(kind));
    }

    pub(super) fn allow_all_permissions() -> bool {
        ALLOW_ALL.with(Cell::get)
    }

    /// 建环境之前调用：放开页面的自动播放限制（隐藏窗口里没法做出手势，试「正在出声的标签不休眠」用）
    pub fn autoplay(on: bool) {
        if on {
            browser_args("--autoplay-policy=no-user-gesture-required");
        }
    }

    /// 建环境之前调用：给页面引擎追加启动参数（空格隔开的一条或几条）
    pub fn browser_args(args: &str) {
        EXTRA_ARGS.with_borrow_mut(|list| list.push(args.to_string()));
    }

    pub(super) fn console_on() -> bool {
        CONSOLE_ON.with(Cell::get)
    }

    /// 开始记页面打到控制台的消息（包括以后新建的页面引擎）。自检排错用：
    /// 页面拒绝做什么事的时候，原因通常在这里
    pub fn capture_console() {
        CONSOLE_ON.with(|on| on.set(true));
        crate::shell::with_shell(|sh| {
            for tab in sh.tabs.borrow().iter() {
                let wv = tab.webview.borrow();
                if let Some(wv) = wv.as_ref() {
                    let _ = listen_console(&wv.core);
                }
            }
        });
    }

    /// 取走到目前为止记下的控制台消息（调试协议事件的 JSON 文本）
    pub fn take_console() -> Vec<String> {
        CONSOLE.with_borrow_mut(std::mem::take)
    }

    pub(super) fn listen_console(core: &ICoreWebView2) -> windows::core::Result<()> {
        for event in ["Log.entryAdded", "Runtime.consoleAPICalled"] {
            let name = crate::win::wide(event);
            let receiver = unsafe { core.GetDevToolsProtocolEventReceiver(PCWSTR(name.as_ptr()))? };
            let mut token = 0i64;
            unsafe {
                receiver.add_DevToolsProtocolEventReceived(
                    &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_sender, args| {
                        if let Some(args) = &args {
                            let mut raw = PWSTR::null();
                            if args.ParameterObjectAsJson(&mut raw).is_ok() {
                                CONSOLE.with_borrow_mut(|log| log.push(take_pwstr(raw)));
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
        }
        call_cdp(core, "Log.enable", "{}");
        call_cdp(core, "Runtime.enable", "{}");
        Ok(())
    }
}

/// 调页面的调试协议（`method`，参数是 JSON 文本），不等回话
fn call_cdp(core: &ICoreWebView2, method: &str, params: &str) -> bool {
    let (method, params) = (crate::win::wide(method), crate::win::wide(params));
    unsafe {
        core.CallDevToolsProtocolMethod(PCWSTR(method.as_ptr()), PCWSTR(params.as_ptr()), None).is_ok()
    }
}

/// 异步创建环境；完成后在主线程回调（参数 = 是否成功）。环境已存在时直接回调。
/// `cache_arg` 是磁盘模式下交给页面引擎的缓存上限（见 [`lite_core::cache::disk_cache_arg`]），内存模式传 None
pub fn create_environment(user_data_folder: &Path, cache_arg: Option<String>, done: impl FnOnce(bool) + 'static) {
    if environment().is_some() {
        done(true);
        return;
    }
    let options: ICoreWebView2EnvironmentOptions =
        webview2_com::CoreWebView2EnvironmentOptions::default().into();
    // 只用稳定版运行时（默认还接受 beta / canary / dev）
    if let Ok(options7) = options.cast::<ICoreWebView2EnvironmentOptions7>() {
        unsafe {
            let _ = options7.SetReleaseChannels(COREWEBVIEW2_RELEASE_CHANNELS_STABLE);
        }
    }
    // 自检追加的参数排在缓存上限的后面
    let mut args: Vec<String> = cache_arg.into_iter().collect();
    args.extend(EXTRA_ARGS.with_borrow(|list| list.clone()));
    let extra = args.join(" ");
    if !extra.is_empty() {
        let args = crate::win::wide(&extra);
        unsafe {
            let _ = options.SetAdditionalBrowserArguments(PCWSTR(args.as_ptr()));
        }
    }
    let folder: Vec<u16> = crate::win::wide(&user_data_folder.to_string_lossy());
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| -> windows::core::Result<()> {
            let ok = result.is_ok() && environment.is_some();
            if let Some(env) = environment {
                ENV.with_borrow_mut(|slot| *slot = Some(env));
            }
            done(ok);
            Ok(())
        },
    ));
    unsafe {
        let _ = CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(folder.as_ptr()),
            &options,
            &handler,
        );
    }
}

/// 异步给一个标签建 WebView2 并接好事件；建成后回调（失败为 None）。
/// `in_private` = 内存模式。
pub fn attach(
    tab_id: u64,
    parent: HWND,
    in_private: bool,
    done: impl FnOnce(Option<WebView>) + 'static,
) {
    create_controller(parent, in_private, move |made| {
        if let Some(wv) = &made {
            if let Err(e) = wire(tab_id, parent, wv) {
                eprintln!("[webview] 标签 {tab_id} 事件接线失败：{e:?}");
            }
        }
        done(made);
    });
}

fn create_controller(
    parent: HWND,
    in_private: bool,
    done: impl FnOnce(Option<WebView>) + 'static,
) {
    let ready = (|| -> windows::core::Result<(ICoreWebView2Environment10, ICoreWebView2ControllerOptions)> {
        let env = environment().ok_or_else(|| windows::core::Error::from(E_UNEXPECTED))?;
        let env10 = env.cast::<ICoreWebView2Environment10>()?;
        let options = unsafe { env10.CreateCoreWebView2ControllerOptions()? };
        if in_private {
            unsafe { options.SetIsInPrivateModeEnabled(true)? };
        }
        Ok((env10, options))
    })();
    let (env10, options) = match ready {
        Ok(ready) => ready,
        Err(e) => {
            eprintln!("[webview] 创建控制器选项失败：{e:?}");
            done(None);
            return;
        }
    };
    // 回调只能走一次：异步流程没启动时（下面的调用同步失败）由这里兜底，所以两边共用
    let done = Rc::new(RefCell::new(Some(done)));
    let in_callback = done.clone();
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| -> windows::core::Result<()> {
            let made = result
                .ok()
                .and_then(|_| controller)
                .and_then(|controller| WebView::new(controller).ok());
            if let Some(done) = in_callback.borrow_mut().take() {
                done(made);
            }
            Ok(())
        },
    ));
    let started = unsafe { env10.CreateCoreWebView2ControllerWithOptions(parent, &options, &handler) };
    if started.is_err() {
        if let Some(done) = done.borrow_mut().take() {
            done(None);
        }
    }
}

/// 建好、还没交给浏览器的弹出窗口的页面引擎
struct Popup {
    wv: WebView,
    tab: Option<u64>,
    parent: HWND,
    uri: String,
    args: ICoreWebView2NewWindowRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
}

thread_local! {
    static PENDING: RefCell<Vec<Popup>> = const { RefCell::new(Vec::new()) };
}

/// 主循环：把建好的弹出窗口交给浏览器（NewWindowRequested 的回调里投递过来的）
pub fn open_popups() {
    for popup in PENDING.with_borrow_mut(std::mem::take) {
        open_popup(popup);
    }
}

/// 网页要开新窗口，给它刚建好的页面引擎。这个引擎就是留出的那个标签以后用的：
/// 事件接线、浏览器标识、广告过滤都在交出去之前做好——窗口一交给浏览器，导航就出发，
/// 第一个请求马上就来。在消息循环里调用，不在 WebView2 的回调里。
///
/// 有一处赶不上：这个引擎上、第一次导航提交之前注册的「文档开始时注入的脚本」不生效、
/// 也不回话，之后也拿不到 ID 去撤（WebView2 158 上实测；之后注册、普通新标签上注册都立刻生效）。
/// 所以那之前只挂请求过滤器；弹出标签的第一个文档由壳在提交后补注入，那时再注册给之后的文档
/// （见 [`shell::on_source_changed`]）
fn open_popup(popup: Popup) {
    let Popup { wv, tab, parent, uri, args, deferral } = popup;
    let Some(tab) = tab else {
        // 没有壳接这个标签：不让它开（这时 WebView2 自己弹的窗口没人管）
        unsafe {
            let _ = args.SetHandled(true);
            let _ = deferral.Complete();
        }
        return;
    };
    if let Err(e) = wire(tab, parent, &wv) {
        eprintln!("[webview] 标签 {tab} 事件接线失败：{e:?}");
    }
    wv.doc_scripts_deferred.set(true);
    shell::prepare_new_webview(Some(tab), &uri, &wv);
    unsafe {
        let _ = args.SetNewWindow(&wv.core);
        let _ = args.SetHandled(true);
        let _ = deferral.Complete();
    }
    shell::finish_new_tab(Some(tab), Some(wv));
}

/// 把 CapturePreview 写进的内存流读出来。限制尺寸，异常页面/运行时不能把壳的内存吃光
fn stream_bytes(stream: &IStream) -> Option<Vec<u8>> {
    const MAX_PREVIEW_BYTES: usize = 32 * 1024 * 1024;
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None).ok()? };
    let mut out = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let mut read = 0u32;
        let hr = unsafe {
            stream.Read(buffer.as_mut_ptr().cast(), buffer.len() as u32, Some(&mut read))
        };
        if hr.is_err() {
            return None;
        }
        if read == 0 {
            return Some(out);
        }
        if out.len().saturating_add(read as usize) > MAX_PREVIEW_BYTES {
            return None;
        }
        out.extend_from_slice(&buffer[..read as usize]);
    }
}

impl WebView {
    fn new(controller: ICoreWebView2Controller) -> windows::core::Result<WebView> {
        let core = unsafe { controller.CoreWebView2()? };
        let settings = unsafe { core.Settings()? };
        unsafe {
            // 和 macOS 版 WKWebView 的默认行为对齐：不自动填充、不存密码、不把地址送去信誉检查
            settings.SetIsStatusBarEnabled(false)?;
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                s4.SetIsPasswordAutosaveEnabled(false)?;
                s4.SetIsGeneralAutofillEnabled(false)?;
            }
            if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                s6.SetIsSwipeNavigationEnabled(false)?;
            }
            if let Ok(s8) = settings.cast::<ICoreWebView2Settings8>() {
                s8.SetIsReputationCheckingRequired(false)?;
            }
            if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
                c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { R: 0xFF, G: 0xFF, B: 0xFF, A: 0xFF })?;
            }
        }
        Ok(WebView {
            controller,
            core,
            adblock: Cell::new(false),
            cosmetic: Rc::new(RefCell::new(Cosmetic::default())),
            doc_scripts_deferred: Cell::new(false),
            tab_id: Cell::new(0),
            restore: Rc::new(RefCell::new(Restore::default())),
            restored: Cell::new(false),
            dumping: Rc::new(Cell::new(false)),
        })
    }

    /// 按现在的设置挂上广告过滤。新标签建好时、规则换了时（[`crate::shell::Action::RulesChanged`]）调用。
    /// 弹出窗口的引擎在第一次导航提交之前只挂过滤器：那之前注册的注入脚本不生效也撤不掉（见 [`open_popup`]）
    pub fn sync_adblock(&self) {
        let on = crate::adblock::active();
        let script = if on && !self.doc_scripts_deferred.get() { crate::adblock::cosmetic_script() } else { None };
        self.set_adblock(on, script.as_deref());
    }

    /// 弹出窗口的引擎完成了第一次导航：文档开始时注入的脚本（隐藏元素的、恢复 localStorage 的）从现在起可以正常注册
    /// （见 [`open_popup`]）
    pub fn deliver_doc_scripts(&self) {
        self.doc_scripts_deferred.set(false);
        self.sync_adblock();
        self.register_restore();
    }

    /// 文档开始时注入的脚本注册出去了、WebView2 还没回话。这会儿提交的文档可能赶不上它
    /// （刚挂上规则就导航、本地站点一眨眼就提交）：见 [`shell::on_source_changed`]
    pub fn cosmetic_unconfirmed(&self) -> bool {
        let slot = self.cosmetic.borrow();
        !slot.script.is_empty() && slot.id.is_none()
    }

    /// 注册出去的那段隐藏脚本（没有是 None）
    pub fn cosmetic_script(&self) -> Option<String> {
        let script = self.cosmetic.borrow().script.clone();
        (!script.is_empty()).then_some(script)
    }

    /// 请求过滤器挂着（自检用来看规则挂上了没有）
    pub fn adblock_on(&self) -> bool {
        self.adblock.get()
    }

    /// 挂上 / 撤掉广告过滤。拦请求靠一个过滤器（`*`、所有种类）：过滤器在，wire 里接好的回调才来，
    /// 来了每次去问 [`crate::adblock::should_block`]；藏元素靠文档开始时注入的脚本。
    /// 同一套脚本挂着就不重复挂（建好时挂一次、交给壳的时候又对一次）
    fn set_adblock(&self, on: bool, script: Option<&str>) {
        unsafe {
            if on != self.adblock.get() {
                let all = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                let pattern = PCWSTR(crate::win::wide("*").as_ptr());
                let done = if on {
                    self.core.AddWebResourceRequestedFilter(pattern, all)
                } else {
                    self.core.RemoveWebResourceRequestedFilter(pattern, all)
                };
                if done.is_ok() {
                    self.adblock.set(on);
                }
            }
        }
        let slot = self.cosmetic.clone();
        if slot.borrow().script.as_str() == script.unwrap_or("") {
            return;
        }
        // 旧脚本先撤掉：规则每换一次都重新注入，不撤会越积越多
        let old = slot.borrow_mut().id.take();
        slot.borrow_mut().script.clear();
        if let Some(old) = old {
            unsafe {
                let _ = self.core.RemoveScriptToExecuteOnDocumentCreated(PCWSTR(crate::win::wide(&old).as_ptr()));
            }
        }
        let Some(script) = script else { return };
        slot.borrow_mut().script = script.to_string();
        let (wide, added) = (crate::win::wide(script), script.to_string());
        let core = self.core.clone();
        let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_result, id| {
            let current = slot.borrow().script.as_str() == added;
            // 回话到的时候脚本已经又换过一轮：这一份迟到了，直接撤掉
            if current && !id.is_empty() {
                slot.borrow_mut().id = Some(id);
            } else {
                unsafe {
                    let _ = core.RemoveScriptToExecuteOnDocumentCreated(PCWSTR(crate::win::wide(&id).as_ptr()));
                }
            }
            Ok(())
        }));
        unsafe {
            let _ = self.core.AddScriptToExecuteOnDocumentCreated(PCWSTR(wide.as_ptr()), &done);
        }
    }

    /// 当前地址（about:blank / data: 由壳换算成 about:start）
    pub fn source(&self) -> String {
        let mut raw = PWSTR::null();
        unsafe {
            if self.core.Source(&mut raw).is_err() {
                return String::new();
            }
        }
        take_pwstr(raw)
    }

    pub fn title(&self) -> String {
        let mut raw = PWSTR::null();
        unsafe {
            if self.core.DocumentTitle(&mut raw).is_err() {
                return String::new();
            }
        }
        take_pwstr(raw)
    }

    pub fn can_go_back(&self) -> bool {
        let mut v = BOOL(0);
        unsafe { self.core.CanGoBack(&mut v).is_ok() && v.as_bool() }
    }

    pub fn can_go_forward(&self) -> bool {
        let mut v = BOOL(0);
        unsafe { self.core.CanGoForward(&mut v).is_ok() && v.as_bool() }
    }

    pub fn navigate(&self, url: &str) {
        let w = crate::win::wide(url);
        unsafe { let _ = self.core.Navigate(PCWSTR(w.as_ptr())); }
    }

    /// 直接显示一段 HTML（内置起始页）
    pub fn navigate_html(&self, html: &str) {
        let w = crate::win::wide(html);
        unsafe { let _ = self.core.NavigateToString(PCWSTR(w.as_ptr())); }
    }

    pub fn go_back(&self) {
        unsafe { let _ = self.core.GoBack(); }
    }

    pub fn go_forward(&self) {
        unsafe { let _ = self.core.GoForward(); }
    }

    pub fn reload(&self) {
        unsafe { let _ = self.core.Reload(); }
    }

    pub fn stop(&self) {
        unsafe { let _ = self.core.Stop(); }
    }

    /// 报给网站的浏览器标识；None = 不伪装，用 WebView2 自己的
    pub fn set_user_agent(&self, ua: Option<&str>) {
        let w = ua.map(crate::win::wide);
        unsafe {
            if let Ok(settings) = self.core.Settings() {
                if let Ok(s2) = settings.cast::<ICoreWebView2Settings2>() {
                    let _ = s2.SetUserAgent(w.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())));
                }
            }
        }
    }

    /// 把键盘焦点交给页面
    pub fn focus(&self) {
        unsafe { let _ = self.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC); }
    }

    /// 在页面里跑一段脚本
    pub fn execute_script(&self, script: &str) {
        let w = crate::win::wide(script);
        unsafe { let _ = self.core.ExecuteScript(PCWSTR(w.as_ptr()), None); }
    }

    /// 调页面的调试协议（`method`，参数是 JSON 文本），不等回话。
    /// 自检用它给页面发可信的输入：隐藏窗口收不到真的鼠标，「用户点过」这件事只能这么给
    pub fn cdp(&self, method: &str, params: &str) -> bool {
        call_cdp(&self.core, method, params)
    }

    /// 在页面里跑一段脚本，跑完把结果（JSON 文本）交给 `done`，在主线程上回调。
    /// 返回 false = 没跑起来（页面引擎已经不可用），这时不会有回调
    pub fn eval_script(&self, script: &str, done: impl FnOnce(String) + 'static) -> bool {
        let w = crate::win::wide(script);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            if result.is_ok() {
                done(json);
            }
            Ok(())
        }));
        unsafe { self.core.ExecuteScript(PCWSTR(w.as_ptr()), &handler).is_ok() }
    }

    /// 异步抓取当前页面，PNG 字节在主线程交给 `done`。返回 false = 请求没发出去
    pub fn capture_preview(&self, done: impl FnOnce(Option<Vec<u8>>) + 'static) -> bool {
        let Ok(stream) = (unsafe { CreateStreamOnHGlobal(HGLOBAL(std::ptr::null_mut()), true) }) else {
            return false;
        };
        let output = stream.clone();
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
            done(if result.is_ok() {
                stream_bytes(&output)
            } else {
                None
            });
            Ok(())
        }));
        unsafe {
            self.core
                .CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
                .is_ok()
        }
    }

    /// 清磁盘缓存。Cookie 不走这里：要按清理白名单逐条留，见 [`crate::cookies::clear_all`]。
    /// 各个页面共用同一份配置，在一个页面上清等于全清
    pub fn clear_cache(&self) {
        let profile = self
            .core
            .cast::<ICoreWebView2_13>()
            .and_then(|core| unsafe { core.Profile() })
            .and_then(|profile| profile.cast::<ICoreWebView2Profile2>())
            .ok();
        let Some(profile) = profile else { return };
        let done = ClearBrowsingDataCompletedHandler::create(Box::new(|_: windows::core::Result<()>| Ok(())));
        unsafe {
            let _ = profile.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE, &done);
        }
    }

    /// Cookie 管理器：所有页面共用一份（内存模式下也只在浏览器进程的内存里）
    pub fn cookie_manager(&self) -> windows::core::Result<ICoreWebView2CookieManager> {
        self.core.cast::<ICoreWebView2_2>().and_then(|core| unsafe { core.CookieManager() })
    }

    /// 页面是否正在播放音频（后台标签休眠的判断依据）
    pub fn is_playing_audio(&self) -> bool {
        unsafe {
            self.core
                .cast::<ICoreWebView2_8>()
                .ok()
                .and_then(|c| {
                    let mut v = BOOL(0);
                    c.IsDocumentPlayingAudio(&mut v).is_ok().then_some(v.as_bool())
                })
                .unwrap_or(false)
        }
    }

    /// 把页面引擎静音（不影响「正在播放音频」的判断）。
    /// 自检里试「正在出声的标签不休眠」时用它，免得测试真的发出声音
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub fn set_muted(&self, muted: bool) {
        if let Ok(c) = self.core.cast::<ICoreWebView2_8>() {
            unsafe {
                let _ = c.SetIsMuted(muted);
            }
        }
    }
}

/// 把 WebView 排进关闭队列（在它自己的事件回调里不能直接关）
pub fn close_later(webview: WebView) {
    TO_CLOSE.with_borrow_mut(|queue| queue.push(webview));
}

/// 关掉队列里的 WebView。由壳在消息循环里定期调用
pub fn drain_close_queue() {
    let pending: Vec<WebView> = TO_CLOSE.with_borrow_mut(std::mem::take);
    drop(pending);
}

/// 退出时放掉环境：页面进程随之退出
pub fn shutdown() {
    ENV.with_borrow_mut(|slot| *slot = None);
}

/// 事件接线：每个回调带着自己的标签 ID 转给壳
fn wire(tab_id: u64, parent: HWND, wv: &WebView) -> windows::core::Result<()> {
    let mut token = 0i64;
    wv.set_tab_id(tab_id);
    unsafe {
        wv.core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut raw = PWSTR::null();
                    args.Uri(&mut raw)?;
                    let uri = take_pwstr(raw);
                    let mut cancel = BOOL(0);
                    args.Cancel(&mut cancel)?;
                    let mut flag = cancel.as_bool();
                    shell::on_navigation_starting(tab_id, &uri, &mut flag);
                    if flag != cancel.as_bool() {
                        args.SetCancel(flag)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        wv.core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |_sender, args| {
                // 同一个文档里改地址（脚本的 pushState / replaceState、点页内锚点）不算新文档：
                // 地址栏照换，图标和 localStorage 的恢复都不重来
                let mut fresh = BOOL(0);
                let new_document = args.as_ref().and_then(|args| args.IsNewDocument(&mut fresh).ok()).is_some_and(|_| fresh.as_bool());
                shell::on_source_changed(tab_id, new_document);
                Ok(())
            })),
            &mut token,
        )?;
        wv.core.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |_sender, _args| {
                shell::on_history_changed(tab_id);
                Ok(())
            })),
            &mut token,
        )?;
        wv.core.add_DocumentTitleChanged(
            &DocumentTitleChangedEventHandler::create(Box::new(move |_sender, _args| {
                shell::on_title_changed(tab_id);
                Ok(())
            })),
            &mut token,
        )?;
        wv.core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut ok = BOOL(0);
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    args.IsSuccess(&mut ok)?;
                    args.WebErrorStatus(&mut status)?;
                    shell::on_navigation_completed(tab_id, ok.as_bool(), status.0);
                }
                Ok(())
            })),
            &mut token,
        )?;
        // 页面的 DOM 就绪（只报主文档的）：头部的 <link rel=icon> 已经在了，图标这时候就取，
        // 不等整页加载完——图多、脚本重的站 load 事件来得晚
        if let Ok(core) = wv.core.cast::<ICoreWebView2_2>() {
            core.add_DOMContentLoaded(
                &DOMContentLoadedEventHandler::create(Box::new(move |_sender, _args| {
                    shell::on_dom_ready(tab_id);
                    Ok(())
                })),
                &mut token,
            )?;
        }
        // 新窗口（target=_blank、window.open）：先同步留出一个新标签，请求挂起，
        // 等新标签的 WebView2 建好再交还给浏览器——页面拿到的窗口句柄是真实可用的，
        // 第三方登录弹窗那类写法不会失效（与 macOS 版把 web view 交给 WebKit 同义）
        wv.core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut raw = PWSTR::null();
                    args.Uri(&mut raw)?;
                    let uri = take_pwstr(raw);
                    let mut user = BOOL(0);
                    args.IsUserInitiated(&mut user)?;
                    // 新窗口请求要落到发起它的那个窗口，不是当前鼠标最后碰过的窗口
                    shell::with_tab_shell(tab_id, |_| {});
                    let deferral = args.GetDeferral()?;
                    let reserved = shell::with_tab_shell(tab_id, |_| shell::reserve_new_tab(&uri, user.as_bool())).flatten();
                    let (new_id, private) = (reserved.map(|(id, _)| id), reserved.map_or(false, |(_, p)| p));
                    let args = args.clone();
                    create_controller(parent, private, move |made| {
                        // 这段在外面那个 unsafe 块的词法范围之内，回调真正执行是在浏览器进程回话之后
                        let Some(wv) = made else {
                            let _ = args.SetHandled(true);
                            let _ = deferral.Complete();
                            shell::finish_new_tab(new_id, None);
                            return;
                        };
                        // 不在这个回调里接着干活：这里刚建好的引擎，紧跟着发的请求（注册注入脚本）
                        // WebView2 要等下一次请求才回话。回到消息循环再做，见 open_popup
                        PENDING.with_borrow_mut(|queue| queue.push(Popup { wv, tab: new_id, parent, uri: uri.clone(), args, deferral }));
                        shell::post(shell::Action::OpenPopup);
                    });
                }
                Ok(())
            })),
            &mut token,
        )?;
        wv.core.add_ContainsFullScreenElementChanged(
            &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _args| {
                if let Some(core) = &sender {
                    let mut contains = BOOL(0);
                    core.ContainsFullScreenElement(&mut contains)?;
                    shell::on_fullscreen_changed(tab_id, contains.as_bool());
                }
                Ok(())
            })),
            &mut token,
        )?;
        // 网页要摄像头 / 麦克风 / 定位这类权限：和 WKWebView 的默认行为一致，一律不给
        wv.core.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION;
                    let _ = args.PermissionKind(&mut kind);
                    testing::note_permission(kind.0);
                    let state = if testing::allow_all_permissions() {
                        COREWEBVIEW2_PERMISSION_STATE_ALLOW
                    } else {
                        COREWEBVIEW2_PERMISSION_STATE_DENY
                    };
                    args.SetState(state)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        wv.core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                    args.ProcessFailedKind(&mut kind)?;
                    shell::on_process_failed(tab_id, kind.0);
                }
                Ok(())
            })),
            &mut token,
        )?;
        wv.core.add_WindowCloseRequested(
            // 网页调 window.close()：只有网页自己弹出的标签才关（见 shell::on_window_close_requested——
            // 一个从没显示过页面的新标签把首次导航变成下载时，WebView2 也会发这个事件）
            &WindowCloseRequestedEventHandler::create(Box::new(move |_sender, _args| {
                shell::on_window_close_requested(tab_id);
                Ok(())
            })),
            &mut token,
        )?;
        // 页面有焦点时，组合键先送到这里（Ctrl+T/W/L、F5、F11 这些由壳处理）
        wv.controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                    let mut vk = 0u32;
                    args.KeyEventKind(&mut kind)?;
                    args.VirtualKey(&mut vk)?;
                    let mut handled = false;
                    shell::on_accelerator(tab_id, kind.0, vk, &mut handled);
                    if handled {
                        args.SetHandled(true)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        // 在页面里按 Tab 走到头 / 倒退到头：焦点交回壳的地址栏
        wv.controller.add_MoveFocusRequested(
            &MoveFocusRequestedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut reason = COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC;
                    args.Reason(&mut reason)?;
                    shell::on_move_focus_requested(tab_id, reason == COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT);
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        // 下载：交给壳的下载管理器——它在回调里登记记录、定路径，自带的下载界面由壳关掉
        wv.core.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    shell::on_download_starting(tab_id, args)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        // 广告过滤：开着的时候每个请求先来问一遍（过滤器见 WebView::set_adblock）。
        // 回一个空响应就是拦下，什么都不做就是放行。造空响应要环境，先取好带着
        let env: ICoreWebView2Environment2 = wv.core.cast::<ICoreWebView2_2>()?.Environment()?.cast()?;
        wv.core.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = &args {
                    let mut raw = PWSTR::null();
                    let uri = match args.Request() {
                        Ok(request) => {
                            let _ = request.Uri(&mut raw);
                            take_pwstr(raw)
                        }
                        Err(_) => String::new(),
                    };
                    let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                    args.ResourceContext(&mut context)?;
                    if shell::on_resource_requested(tab_id, &uri, context) {
                        let reason = PCWSTR(crate::win::wide("Blocked").as_ptr());
                        if let Ok(response) = env.CreateWebResourceResponse(None, 403, reason, PCWSTR::null()) {
                            args.SetResponse(&response)?;
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    // Cookie 持久化：响应头才能带 Set-Cookie，所以页面每收到一个响应就记一笔，稍后统一写盘
    unsafe {
        wv.core.cast::<ICoreWebView2_4>()?.add_WebResourceResponseReceived(
            &WebResourceResponseReceivedEventHandler::create(Box::new(move |_sender, _args| {
                shell::cookie_response_received();
                Ok(())
            })),
            &mut token,
        )?;
    }
    // 自检要记控制台消息的：新建的页面引擎也接上
    if testing::console_on() {
        let _ = testing::listen_console(&wv.core);
    }
    Ok(())
}
