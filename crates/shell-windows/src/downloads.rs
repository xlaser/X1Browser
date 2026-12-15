//! 下载管理器：记录、状态流转、取消 / 续传 / 打开 / 移除、保存对话框排队、进度采样。
//!
//! 下载本身交给系统 WebView2（自带 Cookie、代理、浏览器标识，blob: 也能下）。
//! 这里只维护列表要的数据。WebView2 的 DownloadStarting 回调经 webview.rs 转到 [`on_starting`]，
//! 之后的进度和状态在轮询（[`poll`]）里问下载对象，不挂它的事件。
//!
//! 这个模块的形状由 WebView2 的几条实测行为决定（2026-12-09，运行时 158.0.4370.61；
//! 自检 download_selftest 带着服务器日志看的）：
//! - 一个下载每（重新）开始一次就报一次 DownloadStarting：头一回、网络抖动后它自己重试、用户点「继续」。
//!   所以「同一地址、还没下完」的记录又报开始时，是它接着下，要并回原来的记录，不是新下载；
//! - 被接替的旧下载对象不能再更新：进度清零、还报「进行中」。放掉它也不行——实测一放掉，
//!   这个下载新的那个对象也跟着不更新了。所以旧对象留到下载结束再放；
//! - 网络抖一下（连接被掐、超时这类）它自己立刻重试，最多 5 次：服务器认 Range 就续传，
//!   不认就从头重下。试完了才报「中断」，那时 `ICoreWebView2DownloadOperation::CanResume` 仍然是真的；
//! - 「完成」不一定报：常常只有头一两个下载报，后面的一直报「进行中」，文件其实早就写完了。
//!   所以完成看文件（[`file_complete`]）；
//! - 取消是终局：不能继续，半截文件系统直接删掉。
//!
//! 和 macOS 版（WKDownload）的对应：那边取消后留着续传数据、可以继续；这边取消就是没了，能继续的只有中断的。
//! 两种模式都先落到临时文件 `.lite-download-{编号}-{第几次}.part`，下完再改成最终的名字。
//! 「询问保存位置」的做法和 macOS 版一样：保存对话框和下载同时进行，选好位置、并且下载完成后才挪过去。
//! 不能先弹对话框、等选完再交出路径——等待的几秒里这次下载的连接可能就失效了（macOS 版实测，2026-12-05）。
//! 记录只在内存里，不落盘；最多留 100 条，多出来的丢掉最旧的已结束记录。

use crate::shell;
use lite_core::download::{
    actions, format_size, format_speed, progress_text, sanitize_filename, status_text, unique_path, Action,
    SpeedWindow, State,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Deferral, ICoreWebView2DownloadOperation, ICoreWebView2DownloadStartingEventArgs,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED,
    COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
    COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;

/// 用户取消之后，等系统把下载对象改成「中断」最多这么久。被接替的旧对象永远不改，不能干等
const CANCEL_GRACE: Duration = Duration::from_secs(2);
/// 点了「继续」之后，旧对象报的「还是上次那个中断」在这段时间里不算数：新的那一次还没报开始
const RESUME_GRACE: Duration = Duration::from_secs(2);
/// 同一地址还有一条「进行中」的记录时，一次新的开始先等这么久再判定：旧对象一动不动就是被接替了
const PROBE_WAIT: Duration = Duration::from_millis(700);
/// 旧对象被接替之后，新的一次这么久还没报开始：当它中断了收尾（正常情况下一秒内就会报）
const ABANDON_GRACE: Duration = Duration::from_secs(15);
/// 总大小不知道的下载：临时文件这么大一会儿没再长、也没人攥着，就是下完了
const STALL: Duration = Duration::from_secs(2);

pub struct Item {
    pub id: u64,
    pub filename: String,
    /// 最终放到哪：直接下载一开始就定了；询问模式等用户选（None = 还没选）
    pub dest: Option<PathBuf>,
    /// 最终位置是用户在保存对话框里选的（对话框问过「要不要覆盖」，改名时可以盖掉已有的文件）
    chosen: bool,
    /// 这一次下到哪：临时文件 `.lite-download-{编号}-{第几次}.part`，下完才改成最终的名字。
    /// 每次重新开始都要换一个新路径：实测接着用上一次的路径，新的下载对象就不再报进度了
    scratch: Option<PathBuf>,
    /// 第几次开始（头一回是 1；系统自动重试、用户点「继续」各加一）
    attempt: u32,
    pub state: State,
    pub received: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
    pub speed: SpeedWindow,
    /// 开始下载的时间（抽屉按日期分组）
    pub started: SystemTime,
    /// 下载地址（抽屉里的「复制链接」）
    pub url: String,
    /// 下载对象。进行中、还能续传的记录留着它；结束了、续不了了就放掉
    download: Option<ICoreWebView2DownloadOperation>,
    /// 是用户在抽屉里点的取消。WebView2 只报「中断」，分不清取消和出错
    cancelled: bool,
    /// 用户取消的时刻（[`CANCEL_GRACE`] 的兜底用）
    cancel_at: Option<Instant>,
    /// 用户点了「继续」的时刻。新的那一次报开始（`DownloadStarting`）之前先留着
    resuming: Option<Instant>,
    /// 下载对象的进度被清零的时刻：它被新的一次接替了，等新的那次报开始
    reset_at: Option<Instant>,
    /// 总大小不知道时用：临时文件上一次量到的大小和量的时刻（见 [`file_complete`]）
    file_seen: Option<(u64, Instant)>,
    /// 上次记下的中断原因（WebView2 的错误码）。分辨「还是上次那个中断」和「新的中断」
    reason: i32,
}

/// 列表的一行（绘制与命中测试用；也用于判断要不要重绘）
#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub id: u64,
    pub filename: String,
    /// 第二行文字（状态 / 进度 / 速度）
    pub line2: String,
    /// 进度条比例：None 不画
    pub fraction: Option<f64>,
    pub actions: &'static [Action],
    pub state: State,
    pub started: SystemTime,
    pub url: String,
}

impl Item {
    fn row(&self) -> Row {
        let fraction = match self.state {
            State::Active | State::Halted { resumable: true, .. } => {
                self.total.map(|t| if t > 0 { (self.received as f64 / t as f64).min(1.0) } else { 0.0 })
            }
            _ => None,
        };
        let line2 = match self.state {
            State::Active => {
                let bps = self.speed.bps();
                let mut s = if self.received == 0 && self.total.is_none() {
                    "正在连接…".to_string()
                } else {
                    progress_text(self.received, self.total)
                };
                if bps > 0 {
                    s.push_str(&format!(" · {}", format_speed(bps)));
                }
                s
            }
            State::Done => format!("{} · {}", format_size(self.received), status_text(&self.state)),
            _ => {
                let mut s = status_text(&self.state).to_string();
                if let Some(e) = &self.error {
                    s.push_str(&format!(" · {e}"));
                }
                s
            }
        };
        Row {
            id: self.id,
            filename: self.filename.clone(),
            line2,
            fraction,
            actions: actions(&self.state),
            state: self.state,
            started: self.started,
            url: self.url.clone(),
        }
    }
}

struct Manager {
    items: Vec<Rc<RefCell<Item>>>,
    next_id: u64,
    /// 等保存对话框的项（FIFO）
    queue: VecDeque<u64>,
    panel_busy: bool,
    /// 上次给界面的显示快照，变了才重绘
    last_view: Vec<Row>,
    /// 最近一次下载回调的诊断信息（设了 LITE_DL_DEBUG 才显示在抽屉顶部）
    last_event: String,
    /// 被接替的旧下载对象（哪个记录的）。下载没结束之前不能放：实测一放掉，新的对象就不再更新了。
    /// 下载结束（完成、取消、记录被移除）才一起放掉
    retired: Vec<(u64, ICoreWebView2DownloadOperation)>,
}

impl Manager {
    fn new() -> Self {
        Manager {
            items: Vec::new(),
            next_id: 1,
            queue: VecDeque::new(),
            panel_busy: false,
            last_view: Vec::new(),
            last_event: String::new(),
            retired: Vec::new(),
        }
    }

    fn item(&self, id: u64) -> Option<Rc<RefCell<Item>>> {
        self.items.iter().find(|i| i.borrow().id == id).cloned()
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// 一个下载换到了新的下载对象上：旧的那个先留着（见 [`Manager::retired`]）
    fn retire(&mut self, id: u64, op: ICoreWebView2DownloadOperation) {
        if self.retired.len() < 400 {
            self.retired.push((id, op));
        }
    }

    /// 这个下载结束了：被接替的旧对象可以放了
    fn forget(&mut self, id: u64) {
        self.retired.retain(|(i, _)| *i != id);
    }

    fn remove(&mut self, id: u64) {
        self.items.retain(|i| i.borrow().id != id);
        self.queue.retain(|q| *q != id);
        self.forget(id);
    }

    /// 最多保留 100 条：超出时丢掉最旧的已结束记录（进行中的不丢）
    fn trim(&mut self) {
        while self.items.len() > 100 {
            let pos = self.items.iter().rposition(|i| matches!(i.borrow().state, State::Done | State::Halted { .. }));
            match pos {
                Some(p) => {
                    self.items.remove(p);
                }
                None => break,
            }
        }
    }

    fn view(&self) -> Vec<Row> {
        self.items.iter().map(|i| i.borrow().row()).collect()
    }

    /// 同一地址、还没下完的最近一条（进行中，或中断了还能继续的）。新的在前，所以找头一条
    fn unfinished(&self, url: &str) -> Option<Rc<RefCell<Item>>> {
        self.items
            .iter()
            .find(|i| {
                let b = i.borrow();
                b.url == url && (b.state == State::Active || matches!(b.state, State::Halted { resumable: true, .. }))
            })
            .cloned()
    }
}

/// 一次拿不准的开始：同一地址还有一条「进行中」的记录。拿了一个延迟，等轮询看旧对象还动不动
struct Probe {
    deferral: ICoreWebView2Deferral,
    args: ICoreWebView2DownloadStartingEventArgs,
    op: ICoreWebView2DownloadOperation,
    /// 疑似被它接替的记录，和开始等的时候直接问旧对象得到的进度
    id: u64,
    first: u64,
    since: Instant,
}

thread_local! {
    static MANAGER: RefCell<Option<Manager>> = const { RefCell::new(None) };
    static PROBES: RefCell<Vec<Probe>> = const { RefCell::new(Vec::new()) };
    /// 自检用：保存对话框模式不弹对话框，改为等测试代码调 [`test_choose_pending`]
    static TEST_PANEL: Cell<bool> = const { Cell::new(false) };
    /// 自检用：不碰真的剪贴板（自检会覆盖用户复制着的东西）
    static NO_CLIPBOARD: Cell<bool> = const { Cell::new(false) };
}

fn with_manager<R>(f: impl FnOnce(&mut Manager) -> R) -> R {
    MANAGER.with(|cell| {
        let mut slot = cell.borrow_mut();
        let m = slot.get_or_insert_with(Manager::new);
        f(m)
    })
}

/// 只在设置了 LITE_DL_DEBUG 时输出诊断信息（带着离模块第一次用过了多少毫秒）
fn debug_log(msg: &str) {
    if std::env::var_os("LITE_DL_DEBUG").is_some() {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let t = START.get_or_init(Instant::now).elapsed().as_millis();
        eprintln!("[dl {t:6}] {msg}");
    }
}

/// 抽屉顶部的诊断行（只有设置了 LITE_DL_DEBUG 才返回）
pub fn debug_line() -> Option<String> {
    std::env::var_os("LITE_DL_DEBUG")?;
    with_manager(|m| (!m.last_event.is_empty()).then(|| m.last_event.clone()))
}

// ---- 给自检程序用的入口 ----

/// 自检用：开启后「询问保存位置」模式不再弹对话框，排队后由测试代码选路径
pub fn set_test_panel_mode(on: bool) {
    TEST_PANEL.with(|c| c.set(on));
}

/// 自检用：开启后「复制链接」不动真的剪贴板
pub fn set_test_clipboard(off: bool) {
    NO_CLIPBOARD.with(|c| c.set(off));
}

/// 自检用：模拟用户在保存对话框里点了「保存」——给队首那一项选下载目录里的路径。
/// 返回选中的最终路径（调用方可据此校验文件）
pub fn test_choose_pending() -> Option<PathBuf> {
    let id = with_manager(|m| m.queue.pop_front())?;
    let filename = with_manager(|m| m.item(id).map_or_else(|| "download".into(), |i| i.borrow().filename.clone()));
    let dir = shell::with_shell(|sh| PathBuf::from(sh.prefs.borrow().download_dir.clone()))?;
    let _ = std::fs::create_dir_all(&dir);
    let taken: Vec<PathBuf> = with_manager(|m| m.items.iter().filter_map(|i| i.borrow().dest.clone()).collect());
    let dest = unique_path(&dir, &filename, |p| p.exists() || taken.iter().any(|t| t == p));
    set_pending_dest(id, dest.clone());
    Some(dest)
}

pub fn snapshot() -> Vec<Row> {
    with_manager(|m| m.view())
}

/// 进行中下载的总进度（各项百分比平均；总大小未知的项不计入）。没有进行中的是 None
pub fn total_fraction() -> Option<f64> {
    with_manager(|m| {
        let mut sum = 0.0;
        let mut n = 0usize;
        for item in &m.items {
            let b = item.borrow();
            if b.state == State::Active {
                if let Some(t) = b.total.filter(|t| *t > 0) {
                    sum += (b.received as f64 / t as f64).min(1.0);
                    n += 1;
                }
            }
        }
        (n > 0).then(|| sum / n as f64)
    })
}

// ---- 开始 ----

impl Item {
    fn new(
        id: u64,
        filename: String,
        dest: Option<PathBuf>,
        total: Option<u64>,
        url: String,
        download: Option<ICoreWebView2DownloadOperation>,
    ) -> Self {
        Item {
            id,
            filename,
            dest,
            chosen: false,
            scratch: None,
            attempt: 0,
            state: State::Active,
            received: 0,
            total,
            error: None,
            speed: SpeedWindow::new(),
            started: SystemTime::now(),
            url,
            download,
            cancelled: false,
            cancel_at: None,
            resuming: None,
            reset_at: None,
            file_seen: None,
            reason: 0,
        }
    }

    /// 下一次开始写到哪：`dir` 里一个带编号的临时名，记在记录上
    fn next_scratch(&mut self, dir: &Path) -> PathBuf {
        self.attempt += 1;
        let path = dir.join(format!(".lite-download-{}-{}.part", self.id, self.attempt));
        self.scratch = Some(path.clone());
        path
    }
}

fn file_name_of(path: Option<&Path>) -> Option<String> {
    path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string())
}

fn insert(item: Item) {
    with_manager(|m| {
        m.items.insert(0, Rc::new(RefCell::new(item)));
        m.trim();
    });
}

/// 下载对象报的总大小。还没定下来的（chunked 这类没有 Content-Length 的响应）它报 0，当成不知道
fn total_of(op: &ICoreWebView2DownloadOperation) -> Option<u64> {
    let mut total = -1i64;
    (unsafe { op.TotalBytesToReceive(&mut total) }.is_ok() && total > 0).then_some(total as u64)
}

/// 回调刚到时能拿到的三样：建议的文件名、总大小（可能还不知道）、下载地址
fn read_start(
    op: &ICoreWebView2DownloadOperation,
    args: &ICoreWebView2DownloadStartingEventArgs,
) -> windows::core::Result<(String, Option<u64>, String)> {
    unsafe {
        // WebView2 自己的默认路径，最后一段就是它建议的文件名
        let mut raw = PWSTR::null();
        args.ResultFilePath(&mut raw)?;
        let suggested = sanitize_filename(&webview2_com::take_pwstr(raw));
        let mut raw = PWSTR::null();
        let url = op.Uri(&mut raw).map(|_| webview2_com::take_pwstr(raw)).unwrap_or_default();
        Ok((suggested, total_of(op), url))
    }
}

/// 一次开始该怎么归
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Verdict {
    /// 还看不出那条进行中的记录动没动，再等一轮
    Wait,
    /// 就是它接着下
    Continue,
    /// 另一次下载
    New,
    /// 那条等的过程中被用户取消了：这次开始多半是它的自动重试，一起取消
    Cancel,
}

/// WebView2 要开始一个下载。在它的回调里同步调用：登记记录、告诉它写到哪（或者不要了）。
/// 自带的下载界面由调用方关掉——进度和按钮都画在壳的抽屉里
pub fn on_starting(args: &ICoreWebView2DownloadStartingEventArgs) -> windows::core::Result<()> {
    let op = unsafe { args.DownloadOperation()? };
    let (suggested, total, url) = read_start(&op, args)?;
    debug_log(&format!("starting name={suggested} total={total:?} op={:p}", windows::core::Interface::as_raw(&op)));

    // 同一地址、还没下完的一条：中断了的、刚点了「继续」的、旧对象已经被接替的，一定是它接着下。
    // 还开着、旧对象看着也正常的拿不准——也许用户又下了一次同一个文件，也许它刚被接替：
    // 先拿一个延迟，等轮询看旧对象动不动（resolve_probes）
    let found = with_manager(|m| {
        m.unfinished(&url).map(|item| {
            let b = item.borrow();
            (b.id, b.cancelled, b.state != State::Active || b.resuming.is_some(), b.received, b.download.clone())
        })
    });
    if let Some((id, cancelled, sure, received, old)) = found {
        if cancelled {
            debug_log(&format!("cancel start id={id}：那条已经被用户取消了"));
            return unsafe { args.SetCancel(true) };
        }
        // 旧对象已经被接替的迹象：进度被清零（进行中的下载不会越下越少），或者它已经报了中断
        let first = old.as_ref().and_then(read_progress);
        let stale = first.is_some_and(|p| p.0 < received || p.2 == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED);
        debug_log(&format!(
            "found id={id} sure={sure} stale={stale}（记录 {received}，旧对象 {:?}）",
            first.map(|p| (p.0, p.2))
        ));
        if sure || stale {
            return continue_item(id, &op, args);
        }
        if !PROBES.with_borrow(|probes| probes.iter().any(|probe| probe.id == id)) {
            debug_log(&format!("probe id={id}：同一地址还开着，等一轮看旧对象动不动"));
            let deferral = unsafe { args.GetDeferral()? };
            PROBES.with_borrow_mut(|probes| {
                probes.push(Probe { deferral, args: args.clone(), op, id, first: first.map_or(received, |p| p.0), since: Instant::now() })
            });
            return Ok(());
        }
    }
    start_new(&op, args, &suggested, total, url)
}

/// 新的一次下载。不管哪种模式都先落到临时文件，下完再改成最终的名字（见 [`move_if_ready`]）
fn start_new(
    op: &ICoreWebView2DownloadOperation,
    args: &ICoreWebView2DownloadStartingEventArgs,
    suggested: &str,
    total: Option<u64>,
    url: String,
) -> windows::core::Result<()> {
    let prefs = shell::with_shell(|sh| sh.prefs.borrow().clone()).unwrap_or_default();
    let ask = prefs.ask_download_path;
    let dir = PathBuf::from(&prefs.download_dir);
    let dir_ok = ensure_writable_dir(&dir);
    if !dir_ok && !ask {
        return cancel_unwritable(args, suggested, op, total, url);
    }
    let id = with_manager(|m| m.next_id());
    // 直接下载一开始就定下最终的名字。并发下载同名文件时前一项还没落盘，要把记录里已占用的路径也算上
    let taken: Vec<PathBuf> = with_manager(|m| m.items.iter().filter_map(|i| i.borrow().dest.clone()).collect());
    let dest = (!ask).then(|| unique_path(&dir, suggested, |p| p.exists() || taken.iter().any(|t| t == p)));
    let name = file_name_of(dest.as_deref()).unwrap_or_else(|| suggested.to_string());
    let mut item = Item::new(id, name.clone(), dest, total, url, Some(op.clone()));
    // 目录写不进去（询问模式下才走到这儿）：临时文件先放系统的临时目录，用户在对话框里另选
    let scratch_dir = if dir_ok { dir.clone() } else { std::env::temp_dir() };
    let scratch = item.next_scratch(&scratch_dir);
    insert(item);
    if ask {
        // 询问模式：下载已经在往临时文件里写；保存对话框稍后从消息循环里弹（不占着 WebView2 的回调）
        with_manager(|m| m.queue.push_back(id));
    }
    shell::set_status(format!("↓ 开始下载：{name}"));
    refresh();
    set_path(args, &scratch)?;
    if ask {
        shell::post(shell::Action::AskDownloadPath);
    }
    Ok(())
}

/// 下载目录写不进去：登记一条中断的记录，这次下载不要了
fn cancel_unwritable(
    args: &ICoreWebView2DownloadStartingEventArgs,
    suggested: &str,
    op: &ICoreWebView2DownloadOperation,
    total: Option<u64>,
    url: String,
) -> windows::core::Result<()> {
    let mut item = Item::new(with_manager(|m| m.next_id()), suggested.to_string(), None, total, url, Some(op.clone()));
    item.state = State::Halted { cancelled: false, resumable: false };
    item.error = Some("无法写入下载目录".to_string());
    insert(item);
    shell::set_status("⚠ 无法写入下载目录");
    refresh();
    unsafe { args.SetCancel(true) }
}

/// 同一个下载又开始了（系统自动重试，或者用户点了「继续」）：记录换到新的下载对象上，最终的名字不变。
/// 临时路径换一个新的——接着用上一次的，新的对象就不再报进度（实测）
fn continue_item(
    id: u64,
    op: &ICoreWebView2DownloadOperation,
    args: &ICoreWebView2DownloadStartingEventArgs,
) -> windows::core::Result<()> {
    let scratch = with_manager(|m| {
        let item = m.item(id)?;
        let mut b = item.borrow_mut();
        // 旧对象先留着，不能在这儿放掉（见 Manager::retired）
        if let Some(old) = b.download.take() {
            m.retire(id, old);
        }
        b.download = Some(op.clone());
        b.state = State::Active;
        b.cancelled = false;
        b.cancel_at = None;
        b.resuming = None;
        b.reason = 0;
        b.error = None;
        b.speed.reset();
        b.reset_at = None;
        b.file_seen = None;
        // 新的一次可能从头下（服务器不认 Range）：进度以它报的为准，不拿旧数去比大小
        b.received = 0;
        let dir = b.scratch.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(std::env::temp_dir);
        Some(b.next_scratch(&dir))
    });
    let shown = scratch.as_ref().map_or_else(|| "—".to_string(), |p| p.to_string_lossy().to_string());
    debug_log(&format!("continue id={id} → {shown}"));
    refresh();
    match scratch {
        Some(path) => set_path(args, &path),
        None => unsafe { args.SetCancel(true) },
    }
}

/// 告诉 WebView2 这次下载写到哪
fn set_path(args: &ICoreWebView2DownloadStartingEventArgs, dest: &Path) -> windows::core::Result<()> {
    let w = crate::win::wide(&dest.to_string_lossy());
    unsafe { args.SetResultFilePath(PCWSTR(w.as_ptr())) }
}

/// 拿不准的那几次开始：疑似被接替的那条过了 [`PROBE_WAIT`] 还一动不动，就是它接着下；
/// 动了、或者已经不在进行中，就是另一次下载
fn resolve_probes() {
    let probes: Vec<Probe> = PROBES.with_borrow_mut(std::mem::take);
    if probes.is_empty() {
        return;
    }
    let mut waiting = Vec::new();
    for probe in probes {
        // 直接问旧对象（先把它克隆出来：跨进程调用不攥着借用在手里）
        let old = with_manager(|m| m.item(probe.id).and_then(|i| i.borrow().download.clone()));
        let interrupted = COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED;
        let now = old.as_ref().and_then(read_progress).map(|p| (p.0, p.2 == interrupted));
        let verdict = with_manager(|m| {
            // 记录已经不在了（用户移除了）：另一次下载
            m.item(probe.id)
                .map_or(Verdict::New, |item| verdict(&item.borrow(), now, probe.first, probe.since.elapsed()))
        });
        debug_log(&format!("probe id={} → {verdict:?}", probe.id));
        if verdict == Verdict::Wait {
            waiting.push(probe);
            continue;
        }
        let _ = match verdict {
            Verdict::Continue => continue_item(probe.id, &probe.op, &probe.args),
            Verdict::Cancel => unsafe { probe.args.SetCancel(true) },
            _ => match read_start(&probe.op, &probe.args) {
                Ok((suggested, total, url)) => start_new(&probe.op, &probe.args, &suggested, total, url),
                Err(e) => Err(e),
            },
        };
        unsafe {
            let _ = probe.deferral.Complete();
        }
    }
    PROBES.with_borrow_mut(|probes| *probes = waiting);
}

/// 那条拿不准的记录此刻的情况 → 这次开始该怎么归。
/// `now` 是此刻直接问旧对象得到的（已收到多少, 报没报中断），`first` 是开始等的时候它报的；
/// `waited` 是已经等了多久
fn verdict(b: &Item, now: Option<(u64, bool)>, first: u64, waited: Duration) -> Verdict {
    let mut verdict = match b.state {
        State::Active if b.cancelled => Verdict::Cancel,
        // 还在动：是另一次下载（问不出来的当作没动）
        State::Active if now.is_some_and(|(bytes, _)| bytes != first) => Verdict::New,
        State::Active => Verdict::Wait,
        State::Halted { resumable: true, .. } => Verdict::Continue,
        State::Halted { cancelled: true, .. } => Verdict::Cancel,
        _ => Verdict::New,
    };
    // 旧对象自己已经报了中断，或者等够了还一动不动：就是它接着下
    if verdict == Verdict::Wait && (now.is_some_and(|(_, interrupted)| interrupted) || waited >= PROBE_WAIT) {
        verdict = Verdict::Continue;
    }
    verdict
}

// ---- 轮询 ----

/// 问下载对象：收到了多少、一共多少（可能还不知道）、它自己的状态和中断原因。
/// 页面引擎没了之类的情况问不出来，是 None
fn read_progress(
    op: &ICoreWebView2DownloadOperation,
) -> Option<(u64, Option<u64>, COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON)> {
    let mut state = COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED;
    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(0);
    let (mut done, mut total) = (-1i64, -1i64);
    unsafe {
        op.State(&mut state).ok()?;
        op.BytesReceived(&mut done).ok()?;
        let _ = op.TotalBytesToReceive(&mut total);
        if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
            let _ = op.InterruptReason(&mut reason);
        }
    }
    Some((done.max(0) as u64, (total > 0).then_some(total as u64), state, reason))
}

/// 状态轮询（0.3 秒一次）：拿不准的开始、进度、完成 / 中断、文件大小兜底。返回列表有没有变
pub fn poll() -> bool {
    drain_deletions();
    resolve_probes();
    let mut changed = false;
    with_manager(|m| {
        let now = Instant::now();
        let ids: Vec<u64> = m.items.iter().map(|i| i.borrow().id).collect();
        for id in ids {
            let Some(item) = m.item(id) else { continue };
            // 问下载对象之前先把记录放了：那是跨进程调用，不能攥着借用在手里
            let op = {
                let b = item.borrow();
                (b.state == State::Active).then(|| b.download.clone()).flatten()
            };
            let progress = op.as_ref().and_then(read_progress);
            let mut b = item.borrow_mut();
            match b.state {
                State::Active => {
                    if let (Some(op), Some((done, total, state, reason))) = (&op, progress) {
                        // 只有进行中的进度可信：被接替和中断之后它都把进度清零，条上的进度留着上次的
                        if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS && done != b.received {
                            // 进度往回走（被清零）：进行中的下载不会越下越少，这个对象已经被新的一次接替了。
                            // 新的那次紧接着就会报开始（on_starting 把它并回来）
                            if done < b.received {
                                if b.reset_at.is_none() {
                                    debug_log(&format!("reset id={} {} → {done}", b.id, b.received));
                                    b.reset_at = Some(now);
                                }
                            } else {
                                b.reset_at = None;
                            }
                            b.received = done;
                            b.speed.push(now, done);
                            changed = true;
                            debug_log(&format!("poll id={} bytes={done} total={total:?}", b.id));
                        }
                        // 点了「继续」之后的新的一次还没报开始：旧对象报的还是上次那个中断，不算数
                        let same_interrupt =
                            state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED && reason.0 == b.reason;
                        let resuming = b.resuming.is_some_and(|t| t.elapsed() < RESUME_GRACE);
                        if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                            finish(&mut b);
                            changed = true;
                        } else if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED && !(resuming && same_interrupt) {
                            interrupt(&mut b, Some(op), reason);
                            changed = true;
                        }
                    }
                    if b.state == State::Active {
                        // 用户取消了，系统却迟迟不改状态：自己收尾。被接替之后新的一次迟迟不报开始：同样
                        let cancelled = b.cancelled && b.cancel_at.is_some_and(|t| t.elapsed() > CANCEL_GRACE);
                        let abandoned = b.reset_at.is_some_and(|t| t.elapsed() > ABANDON_GRACE);
                        if cancelled || abandoned {
                            let reason =
                                if cancelled { COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED } else { COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(0) };
                            interrupt(&mut b, None, reason);
                            changed = true;
                        } else if file_complete(&mut b, now) {
                            finish(&mut b);
                            changed = true;
                        }
                    }
                }
                State::Done => {
                    // 临时文件还没改成最终的名字：改名那一下没成，或者最终位置是下完之后才选的
                    if b.scratch.is_some() && b.dest.is_some() && move_if_ready(&mut b) {
                        changed = true;
                    }
                }
                _ => {}
            }
            // 下载结束了（完成，或者中断了续不了）：被接替的旧对象可以放了
            if b.download.is_none() {
                drop(b);
                m.forget(id);
            }
        }
        let view = m.view();
        if view != m.last_view {
            m.last_view = view;
            changed = true;
        }
    });
    changed
}

/// 文件的真实大小。打开文件问，不看目录项：刚写完的文件，目录项上的大小可能还是旧的
fn file_size(path: &Path) -> Option<u64> {
    std::fs::File::open(path).ok()?.metadata().ok().map(|m| m.len())
}

/// 临时文件是不是已经下完了。WebView2 不一定报「完成」：常常只有头一两个下载报，后面的一直报「进行中」，
/// 其实文件早写完了（系统已经放开它、Mark of the Web 也打上了）。所以看文件：
/// 写的时候下载引擎一直攥着它，没人攥着了就是它收工了；总大小知道的要到数，
/// 不知道的（chunked）等大小停了一会儿没再长
fn file_complete(b: &mut Item, now: Instant) -> bool {
    // 这几种情况 engine 还可能有动作：被用户取消、点了「继续」、旧对象已被接替（新的一次马上来）
    if b.cancelled || b.resuming.is_some() || b.reset_at.is_some() {
        return false;
    }
    let Some(path) = b.scratch.clone() else { return false };
    if std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).is_err() {
        return false;
    }
    let Some(size) = file_size(&path) else { return false };
    if let Some(t) = b.total.filter(|t| *t > 0) {
        return size >= t;
    }
    let grown = b.file_seen.is_none_or(|(seen, _)| seen != size);
    if grown {
        b.file_seen = Some((size, now));
        return false;
    }
    size > 0 && b.file_seen.is_some_and(|(_, since)| since.elapsed() >= STALL)
}

/// 完成：以后再没有进度可问，下载对象放掉；最终位置定了的把临时文件改成最终的名字
fn finish(b: &mut Item) {
    debug_log(&format!("finish id={} received={}", b.id, b.received));
    b.state = State::Done;
    b.error = None;
    b.download = None;
    b.speed.reset();
    b.resuming = None;
    b.cancel_at = None;
    b.reset_at = None;
    // 大小以下好的文件为准（最后一段进度偶尔会晚一步）
    if let Some(size) = b.scratch.as_deref().and_then(file_size) {
        b.received = size;
    }
    move_if_ready(b);
}

/// 下载对象报「中断」：分清是用户取消的，记下还能不能续传。
/// `op` 是 None 时是用户取消后系统一直没改状态、轮询自己收的尾
fn interrupt(b: &mut Item, op: Option<&ICoreWebView2DownloadOperation>, reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) {
    let cancelled = b.cancelled || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED;
    // 用户取消也可能能续传：macOS 保留续传数据，这里同样按 WebView2 实际能力判断，
    // 不再把「用户取消」直接当成终局
    let resumable = op.is_some_and(|op| {
            let mut can = windows::core::BOOL(0);
            unsafe { op.CanResume(&mut can) }.is_ok() && can.as_bool()
        });
    debug_log(&format!("interrupt id={} reason={} cancelled={cancelled} resumable={resumable}", b.id, reason.0));
    b.state = State::Halted { cancelled, resumable };
    b.error = (!cancelled).then(|| reason_text(reason));
    b.reason = reason.0;
    b.speed.reset();
    b.resuming = None;
    b.cancel_at = None;
    b.reset_at = None;
    if !resumable {
        b.download = None;
    }
}

/// 中断原因 → 一句人话
fn reason_text(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> String {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => "没有权限写入文件",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "磁盘空间不足",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG => "文件名太长",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_FAILED | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TRANSIENT_ERROR => "文件写入失败",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED => "网络已断开",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT => "连接超时",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => "服务器出错",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE => "服务器不支持续传",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH => "下载中断（数据不完整）",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY => "文件没有通过安全检查",
        _ => "下载中断",
    }
    .to_string()
}

/// 用户选定的目标位置记下来；下载已经完成（先下完才选位置）就立刻把文件改成最终的名字
fn set_pending_dest(id: u64, dest: PathBuf) {
    with_manager(|m| {
        let Some(item) = m.item(id) else { return };
        let mut b = item.borrow_mut();
        b.chosen = true;
        if let Some(name) = file_name_of(Some(&dest)) {
            b.filename = name;
        }
        b.dest = Some(dest);
        move_if_ready(&mut b);
    });
    refresh();
}

/// 下载完成、最终位置也定了：把临时文件改成最终的名字。同卷改名；改不了（跨卷）就复制再删。
/// 临时文件还被系统攥着、目标写不进去时先不动，轮询的下一轮再试。返回改没改成
fn move_if_ready(b: &mut Item) -> bool {
    if b.state != State::Done {
        return false;
    }
    let (Some(src), Some(mut dst)) = (b.scratch.clone(), b.dest.clone()) else {
        return false;
    };
    if src != dst {
        if !src.exists() {
            return false;
        }
        if dst.exists() {
            if b.chosen {
                // 保存对话框问过「要不要覆盖」
                let _ = std::fs::remove_file(&dst);
            } else if let Some(dir) = dst.parent() {
                // 下载期间有人在这个目录里建了同名文件：不盖人家的，换个名字
                dst = unique_path(dir, &b.filename, |p| p.exists());
                b.filename = file_name_of(Some(&dst)).unwrap_or_else(|| b.filename.clone());
            }
        }
        let moved = std::fs::rename(&src, &dst).is_ok()
            || (std::fs::copy(&src, &dst).is_ok() && std::fs::remove_file(&src).is_ok());
        if !moved {
            return false;
        }
    }
    b.dest = Some(dst);
    b.scratch = None;
    true
}

/// 目录存在且可写（写一个临时文件再删掉，用来提前发现「下载目录不可写」）
fn ensure_writable_dir(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".lite-write-test");
    match std::fs::File::create(&probe) {
        Ok(f) => {
            drop(f);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 记录变了：工具栏的下载按钮、开着的下载抽屉重画
fn refresh() {
    crate::window::chrome_changed();
    crate::download_panel::refresh();
}

// ---- 动作 ----

/// 取消：进行中的停掉传输；已中断 / 已完成的，这一下是「移除」
pub fn cancel_item(id: u64) {
    let Some(item) = with_manager(|m| m.item(id)) else { return };
    let (state, op) = {
        let b = item.borrow();
        (b.state, b.download.clone())
    };
    match state {
        // 记下是用户取消的：WebView2 只报「中断」。停掉之后下一次轮询把它记成「已取消」；
        // 它要是已经被接替了（永远不改状态），轮询等一会儿自己收尾
        State::Active | State::Pending => {
            {
                let mut b = item.borrow_mut();
                b.cancelled = true;
                b.cancel_at = Some(Instant::now());
            }
            if let Some(op) = op {
                // 用户「取消」用可恢复暂停，而不是 Cancel：Pause 保留半截数据和 Resume 能力，
                // 列表里才能像 macOS 一样出现「继续」
                unsafe {
                    let _ = op.Pause();
                }
            }
        }
        State::Halted { .. } | State::Done => return remove_item(id),
    }
    refresh();
}

/// 继续下载：留着的下载对象自己接着下（服务器认 Range 就续传，不认就从头重下），不会再问保存位置
pub fn resume_item(id: u64) {
    let item = with_manager(|m| m.item(id));
    let Some(item) = item else { return };
    let op = {
        let b = item.borrow();
        matches!(b.state, State::Halted { resumable: true, .. }).then(|| b.download.clone()).flatten()
    };
    let Some(op) = op else { return };
    if unsafe { op.Resume() }.is_err() {
        shell::set_status("⚠ 继续不了这个下载");
        return;
    }
    {
        let mut b = item.borrow_mut();
        // 立刻切回进行中，防止重复点「继续」。新的一次要过一会儿才报开始（见 resuming 字段）
        b.state = State::Active;
        b.error = None;
        b.cancelled = false;
        b.cancel_at = None;
        b.speed.reset();
        b.resuming = Some(Instant::now());
    }
    refresh();
}

fn dest_of(id: u64) -> Option<PathBuf> {
    with_manager(|m| m.item(id).and_then(|i| i.borrow().dest.clone()))
}

/// 打开已完成的文件
pub fn open_item(id: u64) {
    if let Some(path) = dest_of(id) {
        crate::win::open_path(&path);
    }
}

/// 在资源管理器里显示文件
pub fn show_in_folder(id: u64) {
    if let Some(path) = dest_of(id) {
        reveal_path(&path);
    }
}

/// 复制下载地址
pub fn copy_link(id: u64) {
    let url = with_manager(|m| m.item(id).map(|i| i.borrow().url.clone())).unwrap_or_default();
    if !url.is_empty() {
        copy_text(&url);
        shell::set_status("✓ 已复制下载链接");
    }
}

/// 移除一条记录：没下完的（中断的、还没选位置的）连临时文件一起删掉；下好的文件保留
pub fn remove_item(id: u64) {
    let info = with_manager(|m| {
        m.item(id).map(|i| {
            let b = i.borrow();
            (b.state, b.scratch.clone(), b.download.clone())
        })
    });
    let Some((state, scratch, op)) = info else { return };
    // 还能继续的那条，系统手里还留着半截数据：取消掉它，系统就把那份删了
    if let Some(op) = op {
        unsafe {
            let _ = op.Cancel();
        }
    }
    if state != State::Done {
        if let Some(path) = scratch {
            delete_later(path);
        }
    }
    with_manager(|m| m.remove(id));
    refresh();
}

/// 全部清除：去掉所有已结束的记录（进行中的保留），不删任何文件
pub fn clear_finished() {
    with_manager(|m| {
        let alive: Vec<u64> = m.items.iter().filter(|i| i.borrow().state == State::Active).map(|i| i.borrow().id).collect();
        m.items.retain(|i| alive.contains(&i.borrow().id));
        m.queue.retain(|id| alive.contains(id));
    });
    refresh();
}

// 等着删的文件：下载刚停掉时系统还攥着它，删不掉，下一次轮询再试。
// 只重试一小会儿：拖久了这个路径上可能已经是另一次下载的新文件
thread_local! {
    static TO_DELETE: RefCell<Vec<(PathBuf, Instant)>> = const { RefCell::new(Vec::new()) };
}
const DELETE_RETRY: Duration = Duration::from_secs(30);

/// 删一个文件；这会儿删不掉（已经不在了除外）就记下来，轮询时再试
fn delete_later(path: PathBuf) {
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            TO_DELETE.with_borrow_mut(|list| {
                if list.len() < 64 {
                    list.push((path, Instant::now()));
                }
            });
        }
        _ => {}
    }
}

fn drain_deletions() {
    TO_DELETE.with_borrow_mut(|list| {
        list.retain(|(path, since)| since.elapsed() < DELETE_RETRY && std::fs::remove_file(path).is_err());
    });
}

// ---- 询问保存位置 ----

/// 询问模式：队列里有等着选位置的下载就弹保存对话框（一次只弹一个）。
/// 从消息循环里调（动作 AskDownloadPath），不在 WebView2 的回调里
pub fn ask_destination() {
    if TEST_PANEL.with(Cell::get) {
        return; // 自检模式：由测试代码直接从队列取
    }
    show_next_panel();
}

fn show_next_panel() {
    let next = with_manager(|m| {
        if m.panel_busy {
            return None;
        }
        let id = m.queue.pop_front()?;
        m.panel_busy = true;
        Some(id)
    });
    let Some(id) = next else { return };
    let name = with_manager(|m| m.item(id).map(|i| i.borrow().filename.clone()));
    match name {
        Some(name) => show_panel(id, name),
        None => {
            // 记录已经不在了（被取消 / 清除）：跳过它继续下一个
            with_manager(|m| m.panel_busy = false);
            show_next_panel();
        }
    }
}

fn show_panel(id: u64, suggested: String) {
    let owner = shell::with_shell(|sh| sh.hwnd).unwrap_or_default();
    let dir = shell::with_shell(|sh| PathBuf::from(sh.prefs.borrow().download_dir.clone())).unwrap_or_default();
    let chosen = save_dialog(owner, &suggested, &dir);
    with_manager(|m| m.panel_busy = false);
    match chosen {
        Some(path) => set_pending_dest(id, path),
        // 用户取消保存对话框：这次下载没有目标位置，放弃
        None => discard_pending(id),
    }
    show_next_panel();
}

/// 用户在保存对话框里点了取消：关掉下载，删掉临时文件与记录
fn discard_pending(id: u64) {
    let scratch = with_manager(|m| m.item(id).and_then(|i| i.borrow().scratch.clone()));
    cancel_item(id);
    if let Some(path) = scratch {
        delete_later(path);
    }
    remove_item(id);
}

// ---- 系统调用 ----

/// 在资源管理器里打开文件所在的文件夹，并选中它
fn reveal_path(path: &Path) {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{ILFindLastID, ILRemoveLastID, SHOpenFolderAndSelectItems, SHParseDisplayName};
    let w = crate::win::wide(&path.to_string_lossy());
    unsafe {
        // 完整路径拆成「所在的文件夹」+「文件自己这一段」
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
            // 先记下文件自己这一段，再把路径截短成所在的文件夹
            let child = ILFindLastID(pidl);
            let _ = ILRemoveLastID(Some(pidl));
            let _ = SHOpenFolderAndSelectItems(pidl, Some(&[child]), 0);
            CoTaskMemFree(Some(pidl.cast()));
        }
    }
}

/// 文字放进剪贴板
fn copy_text(text: &str) {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    let wide = crate::win::wide(text);
    if NO_CLIPBOARD.with(Cell::get) {
        return;
    }
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        if let Ok(held) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(held);
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p.cast(), wide.len());
                let _ = GlobalUnlock(held);
                // 先清空再放。放进去了这块内存就归系统管；没放进去自己收回来
                let put = EmptyClipboard().and_then(|_| SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(held.0))));
                if put.is_err() {
                    let _ = GlobalFree(Some(held));
                }
            } else {
                let _ = GlobalFree(Some(held));
            }
        }
        let _ = CloseClipboard();
    }
}

/// 系统的「另存为」对话框（模态，自己跑消息循环：期间下载照常进行）。
/// 取消、出错是 None
fn save_dialog(owner: HWND, suggested: &str, dir: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        FileSaveDialog, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = crate::win::wide(suggested);
        dialog.SetFileName(PCWSTR(name.as_ptr())).ok()?;
        let wdir = crate::win::wide(&dir.to_string_lossy());
        if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wdir.as_ptr()), None) {
            let _ = dialog.SetFolder(&folder);
        }
        dialog.Show(Some(owner)).ok()?;
        let raw = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = PathBuf::from(crate::win::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.0.cast()));
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE,
    };

    fn item(state: State) -> Item {
        let mut it = Item::new(1, "a.zip".into(), None, None, String::new(), None);
        it.state = state;
        it
    }

    #[test]
    fn second_line_follows_the_state() {
        // 刚开始：总大小还不知道、一个字节都没收到
        assert_eq!(item(State::Active).row().line2, "正在连接…");
        // 总大小未知：已下载量 + 速度
        let mut it = item(State::Active);
        let t0 = Instant::now();
        it.speed.push(t0, 0);
        it.speed.push(t0 + Duration::from_secs(1), 2048);
        it.received = 2048;
        let r = it.row();
        assert_eq!(r.line2, "已下载 2.0 KB · 2.0 KB/s");
        assert!(r.fraction.is_none(), "不知道总大小就不画进度条");
        it.total = Some(4096);
        let r = it.row();
        assert_eq!(r.line2, "50% · 2.0 KB / 4.0 KB · 2.0 KB/s");
        assert_eq!(r.fraction, Some(0.5));
        // 完成：大小 + 状态，不画进度条
        let mut it = item(State::Done);
        it.received = 4096;
        let r = it.row();
        assert_eq!(r.line2, "4.0 KB · 已完成");
        assert!(r.fraction.is_none());
        // 中断：状态 + 原因；可续传的还画着进度条
        let mut it = item(State::Halted { cancelled: false, resumable: true });
        it.received = 1024;
        it.total = Some(4096);
        it.error = Some("连接超时".to_string());
        let r = it.row();
        assert_eq!(r.line2, "已中断 · 连接超时");
        assert_eq!(r.fraction, Some(0.25));
        let mut it = item(State::Halted { cancelled: true, resumable: false });
        it.error = None;
        let r = it.row();
        assert_eq!(r.line2, "已取消");
        assert!(r.fraction.is_none());
        // 等待选保存位置
        assert_eq!(item(State::Pending).row().line2, "等待选择保存位置");
    }

    #[test]
    fn interrupt_reasons_have_a_short_text() {
        use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED;
        // 取消的原因不显示成文字（状态已经是「已取消」），照样给个说法
        assert_eq!(reason_text(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED), "下载中断");
        assert_eq!(reason_text(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE), "磁盘空间不足");
        assert_eq!(reason_text(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE), "服务器不支持续传");
        assert_eq!(reason_text(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(999)), "下载中断");
    }

    #[test]
    fn ensure_writable_dir_reports_unwritable_dirs() {
        let dir = std::env::temp_dir().join(format!("lite-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ensure_writable_dir(&dir), "建得出来的目录可写");
        assert_eq!(std::fs::read_dir(&dir).expect("读目录").count(), 0, "试探用的文件删掉了");
        // 文件占着这个路径，建不出目录
        let file = std::env::temp_dir().join(format!("lite-dl-file-{}", std::process::id()));
        std::fs::write(&file, b"x").expect("写一个文件");
        assert!(!ensure_writable_dir(&file));
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_start_joins_the_unfinished_download() {
        let mut m = Manager::new();
        let url = "http://x/a.zip";
        m.items.push(Rc::new(RefCell::new(Item::new(1, "a.zip".into(), None, None, url.into(), None))));
        assert_eq!(m.unfinished(url).map(|i| i.borrow().id), Some(1));
        assert!(m.unfinished("http://x/b.zip").is_none(), "地址不同不相干");
        // 下完了、用户取消了的不算
        m.items[0].borrow_mut().state = State::Done;
        assert!(m.unfinished(url).is_none());
        m.items[0].borrow_mut().state = State::Halted { cancelled: true, resumable: false };
        assert!(m.unfinished(url).is_none());
        m.items[0].borrow_mut().state = State::Halted { cancelled: false, resumable: true };
        assert_eq!(m.unfinished(url).map(|i| i.borrow().id), Some(1), "中断了还能继续的算");
        // 新的记录在前：两条都没下完时归最新的那条
        m.items[0].borrow_mut().state = State::Done;
        m.items.insert(0, Rc::new(RefCell::new(Item::new(2, "a.zip".into(), None, None, url.into(), None))));
        m.items.push(Rc::new(RefCell::new(Item::new(3, "a.zip".into(), None, None, url.into(), None))));
        assert_eq!(m.unfinished(url).map(|i| i.borrow().id), Some(2));
    }

    #[test]
    fn probes_wait_for_a_moving_download() {
        let mut it = item(State::Active);
        let (early, late) = (Duration::from_millis(300), PROBE_WAIT);
        let idle = Some((0, false));
        // 旧对象一动不动：先等等，等够了就是它接着下
        assert_eq!(verdict(&it, idle, 0, early), Verdict::Wait);
        assert_eq!(verdict(&it, idle, 0, late), Verdict::Continue);
        // 旧对象还在动：是另一次下载
        assert_eq!(verdict(&it, Some((4096, false)), 0, early), Verdict::New);
        // 旧对象自己报了中断：正是它的重试，不用等
        assert_eq!(verdict(&it, Some((0, true)), 0, early), Verdict::Continue);
        // 问不出来：当作没动
        assert_eq!(verdict(&it, None, 0, late), Verdict::Continue);
        // 等的过程中被取消：一起取消
        it.cancelled = true;
        assert_eq!(verdict(&it, idle, 0, late), Verdict::Cancel);
        // 等的过程中下完：另一次下载
        it.cancelled = false;
        it.state = State::Done;
        assert_eq!(verdict(&it, idle, 0, early), Verdict::New);
        // 等的过程中系统报了中断（记录跟着改了）：还是它接着下
        it.state = State::Halted { cancelled: false, resumable: true };
        assert_eq!(verdict(&it, idle, 0, early), Verdict::Continue);
        it.state = State::Halted { cancelled: true, resumable: false };
        assert_eq!(verdict(&it, idle, 0, early), Verdict::Cancel);
    }
}
