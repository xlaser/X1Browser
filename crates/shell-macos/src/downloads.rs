//! 下载管理器：记录、状态流转、取消/续传/打开/移除、保存面板排队、进度采样。
//!
//! 下载本身交给系统 WebKit（`WKDownload`：自带 cookie/代理/浏览器标识，blob: 也能下）。
//! 这里只维护列表需要的数据，并在主线程上处理 WebKit 的下载回调。
//!
//! 实测（macOS 26.7 / WebKit 21624，2026-12-05）：
//! - 下载直接写最终文件，取消/中断后目标路径留下已下载的真实内容（这是「继续」的基础）。
//! - 用户取消后**不一定**再有「失败」回调，续传数据来自取消的完成回调；两种顺序都要容忍。
//! - 续传不会再次询问保存位置，系统按续传数据里的路径直接续写到原文件。
//! - 续传时的进度是绝对字节数（含断点前的部分），不用再加基数。

use crate::shell::with_shell;
use block2::{DynBlock, RcBlock};
use lite_core::download::{
    actions, format_size, format_speed, progress_text, sanitize_filename, status_text, unique_path,
    Action, SpeedWindow, State,
};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSSavePanel, NSWorkspace};
use objc2_foundation::{
    NSData, NSError, NSProgressReporting, NSString, NSURL, NSURLResponse,
};
use objc2_web_kit::WKDownload;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Instant, SystemTime};

pub struct Item {
    pub id: u64,
    pub filename: String,
    pub dest: Option<PathBuf>,
    pub state: State,
    pub received: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
    pub speed: SpeedWindow,
    /// 开始下载的时间（抽屉按日期分组）
    pub started: SystemTime,
    /// 下载地址（抽屉里的「复制链接」）
    pub url: String,
    /// 进行中的下载对象（系统在下载期间也会持有；壳再持有一份直到结束）
    download: Option<Retained<WKDownload>>,
    /// 没下完时保存的续传数据（复制成自己的字节：WebKit 回调里的 NSData 是内部
    /// 包装，引用计数保不住它，直接留着会在续传时崩溃）
    resume: Option<Vec<u8>>,
    /// 用户在保存面板里选的目标位置（None = 还没选，或直接下载模式）
    pending_dest: Option<PathBuf>,
}

/// 列表的一行（绘制与命中测试用；也用于判断要不要重绘）
#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub id: u64,
    pub filename: String,
    /// 第二行文字（状态/进度/速度）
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
            State::Active | State::Halted { resumable: true, .. } => self.total.map(|t| {
                if t > 0 {
                    (self.received as f64 / t as f64).min(1.0)
                } else {
                    0.0
                }
            }),
            _ => None,
        };
        let line2 = match self.state {
            State::Active => {
                if self.received == 0 && self.total.is_none() {
                    "正在连接…".to_string()
                } else if self.total.is_none() {
                    // 总大小未知：文件大小兜底会推着 received 走，显示已下载量
                    let mut s = progress_text(self.received, None);
                    let bps = self.speed.bps();
                    if bps > 0 {
                        s.push_str(&format!(" · {}", format_speed(bps)));
                    }
                    s
                } else {
                    let mut s = progress_text(self.received, self.total);
                    let bps = self.speed.bps();
                    if bps > 0 {
                        s.push_str(&format!(" · {}", format_speed(bps)));
                    }
                    s
                }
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
    /// 等保存面板的项（FIFO）
    queue: VecDeque<u64>,
    panel_busy: bool,
    /// 上次给 UI 的显示快照，变了才重绘
    last_view: Vec<Row>,
    /// 最近一次下载回调的诊断信息（LITE_DL_DEBUG 时显示在抽屉顶部）
    last_event: String,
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
        }
    }

    fn item(&self, id: u64) -> Option<Rc<RefCell<Item>>> {
        self.items.iter().find(|i| i.borrow().id == id).cloned()
    }

    fn find_by_download(&self, download: &WKDownload) -> Option<Rc<RefCell<Item>>> {
        let p = download as *const WKDownload;
        self.items
            .iter()
            .find(|i| {
                i.borrow()
                    .download
                    .as_ref()
                    .is_some_and(|d| std::ptr::eq(Retained::as_ptr(d), p))
            })
            .cloned()
    }

    /// 下载回调找记录：先按对象指针；万一 WebKit 给的包装对象对不上，
    /// 再按下载地址找唯一一个未结束的项，最后按「只有一个进行中项」兜底。
    fn find_for_callbacks(&self, download: &WKDownload) -> Option<Rc<RefCell<Item>>> {
        if let Some(item) = self.find_by_download(download) {
            return Some(item);
        }
        let url = unsafe {
            download
                .originalRequest()
                .and_then(|r| r.URL())
                .and_then(|u| u.absoluteString())
                .map(|s| s.to_string())
                .unwrap_or_default()
        };
        if !url.is_empty() {
            let mut hits: Vec<Rc<RefCell<Item>>> = self
                .items
                .iter()
                .filter(|i| {
                    let b = i.borrow();
                    matches!(b.state, State::Active | State::Pending) && b.url == url
                })
                .cloned()
                .collect();
            if hits.len() == 1 {
                return hits.pop();
            }
        }
        let mut actives: Vec<Rc<RefCell<Item>>> = self
            .items
            .iter()
            .filter(|i| matches!(i.borrow().state, State::Active))
            .cloned()
            .collect();
        if actives.len() == 1 {
            actives.pop()
        } else {
            None
        }
    }

    fn remove(&mut self, id: u64) {
        self.items.retain(|i| i.borrow().id != id);
        self.queue.retain(|q| *q != id);
    }

    /// 最多保留 100 条：超出时丢掉最旧的已结束记录（进行中的不丢）
    fn trim(&mut self) {
        while self.items.len() > 100 {
            let pos = self
                .items
                .iter()
                .rposition(|i| matches!(i.borrow().state, State::Done | State::Halted { .. }));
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
}

thread_local! {
    static MANAGER: RefCell<Option<Manager>> = const { RefCell::new(None) };
    /// 自检用：保存面板模式不弹面板，改为等测试代码调 `test_choose_pending`
    static TEST_PANEL: Cell<bool> = const { Cell::new(false) };
}

/// 自检用：开启后「询问保存位置」模式不再弹面板，排队后由测试代码选路径
#[allow(dead_code)]
pub fn set_test_panel_mode(on: bool) {
    TEST_PANEL.with(|c| c.set(on));
}

/// 自检用：模拟用户在保存面板里点了「存储」——给第一项选下载目录里的路径。
/// 返回选中的最终路径（调用方可据此校验文件）。
#[allow(dead_code)]
pub fn test_choose_pending() -> Option<PathBuf> {
    let id = with_manager(|m| m.queue.pop_front())?;
    let filename = with_manager(|m| {
        m.item(id)
            .map(|i| i.borrow().filename.clone())
            .unwrap_or_else(|| "download".into())
    });
    let dir = with_shell(|sh| Some(PathBuf::from(&sh.prefs.borrow().download_dir))).flatten()?;
    let _ = std::fs::create_dir_all(&dir);
    let taken: Vec<PathBuf> = with_manager(|m| {
        m.items
            .iter()
            .filter_map(|i| {
                let b = i.borrow();
                b.pending_dest
                    .clone()
                    .or_else(|| if b.state == State::Done { b.dest.clone() } else { None })
            })
            .collect()
    });
    let dest = unique_path(&dir, &filename, |p| p.exists() || taken.iter().any(|t| t == p));
    set_pending_dest(id, dest.clone());
    Some(dest)
}

/// 只在设置了 LITE_DL_DEBUG 时输出诊断信息
fn debug_log(msg: &str) {
    if std::env::var_os("LITE_DL_DEBUG").is_some() {
        eprintln!("[dl] {msg}");
    }
}

fn with_manager<R>(f: impl FnOnce(&mut Manager) -> R) -> R {
    MANAGER.with(|cell| {
        let mut slot = cell.borrow_mut();
        let m = slot.get_or_insert_with(Manager::new);
        f(m)
    })
}

/// 把 WebKit 给的 NSData 复制成自己的字节
fn copy_data(data: &NSData) -> Vec<u8> {
    let len = data.length();
    let mut out = vec![0u8; len];
    if len > 0 {
        if let Some(ptr) = std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void) {
            unsafe { data.getBytes_length(ptr, len) };
        }
    }
    out
}

// ============ WebKit 回调入口 ============

/// 系统询问保存位置：登记记录、定路径（或排队弹保存面板）。
pub fn decide_destination(
    download: &WKDownload,
    response: &NSURLResponse,
    suggested_filename: &NSString,
    completion_handler: &DynBlock<dyn Fn(*mut NSURL)>,
) {
    let suggested = sanitize_filename(&suggested_filename.to_string());
    let total = {
        let n = response.expectedContentLength();
        if n >= 0 {
            Some(n as u64)
        } else {
            None
        }
    };
    // 壳持有下载对象直到结束（系统也会持有；这里多一份，保证 cancel 调用一定安全）
    let owned: Option<Retained<WKDownload>> =
        unsafe { Retained::retain(download as *const _ as *mut WKDownload) };
    let url = unsafe {
        download
            .originalRequest()
            .and_then(|r| r.URL())
            .and_then(|u| u.absoluteString())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let prefs = with_shell(|sh| sh.prefs.borrow().clone()).unwrap_or_default();
    let dir = PathBuf::from(&prefs.download_dir);

    debug_log(&format!(
        "decide name={suggested} total={total:?} ask={} dl={:p}",
        prefs.ask_download_path, download
    ));
    if !prefs.ask_download_path {
        let writable = ensure_writable_dir(&dir);
        // 并发下载同名文件时，前一项的目标文件可能还没落盘，要把记录里已占用的路径也算上
        let taken: Vec<PathBuf> = with_manager(|m| {
            m.items
                .iter()
                .filter_map(|i| i.borrow().dest.clone())
                .collect()
        });
        let dest = if writable {
            Some(unique_path(&dir, &suggested, |p| {
                p.exists() || taken.iter().any(|t| t == p)
            }))
        } else {
            None
        };
        let filename = dest
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| suggested.clone());
        with_manager(|m| {
            let id = m.next_id;
            m.next_id += 1;
            let item = Item {
                id,
                filename,
                dest: dest.clone(),
                state: if writable {
                    State::Active
                } else {
                    State::Halted {
                        cancelled: false,
                        resumable: false,
                    }
                },
                received: 0,
                total,
                error: if writable {
                    None
                } else {
                    Some("无法写入下载目录".to_string())
                },
                speed: SpeedWindow::new(),
                started: SystemTime::now(),
                url: url.clone(),
                download: owned,
                resume: None,
                pending_dest: None,
            };
            m.items.insert(0, Rc::new(RefCell::new(item)));
            m.trim();
        });
        if let Some(dest) = dest {
            with_shell(|sh| {
                sh.set_status(Some(&format!("↓ 开始下载：{}", dest.file_name().unwrap_or_default().to_string_lossy())))
            });
            let file_url = NSURL::fileURLWithPath(&NSString::from_str(&dest.to_string_lossy()));
            completion_handler.call((Retained::into_raw(file_url),));
        } else {
            with_shell(|sh| sh.set_status(Some("⚠ 无法写入下载目录")));
            completion_handler.call((std::ptr::null_mut(),));
        }
        crate::download_panel::refresh();
        return;
    }

    // 询问模式：**立即把下载落到临时文件**，保存面板同时弹出；用户选好位置后
    // 再把文件移到目标位置。
    //
    // 不能先弹面板、等用户选完再交出路径：实测（2026-12-05 用户下载 goj.wiki 的签名流式文件）
    // 等待的几秒里这次下载的连接就失效了，WebKit 静默放弃（没有完成/失败回调），列表永远
    // 停在「正在连接」。下载和选择并行就不会有这个问题。
    let id = with_manager(|m| {
        let id = m.next_id;
        m.next_id += 1;
        id
    });
    let dir_ok = ensure_writable_dir(&dir);
    let tmp_dir = if dir_ok { dir.clone() } else { std::env::temp_dir() };
    let tmp = tmp_dir.join(format!(".lite-download-{id}.part"));
    with_manager(|m| {
        let item = Item {
            id,
            filename: suggested.clone(),
            dest: Some(tmp.clone()),
            pending_dest: None,
            state: State::Active,
            received: 0,
            total,
            error: None,
            speed: SpeedWindow::new(),
            started: SystemTime::now(),
            url,
            download: owned,
            resume: None,
        };
        m.items.insert(0, Rc::new(RefCell::new(item)));
        m.queue.push_back(id);
        m.trim();
    });
    with_shell(|sh| sh.set_status(Some(&format!("↓ 开始下载：{suggested}"))));
    let file_url = NSURL::fileURLWithPath(&NSString::from_str(&tmp.to_string_lossy()));
    completion_handler.call((Retained::into_raw(file_url),));
    // 下载已经在临时文件上进行；保存位置的选择并行进行（不阻塞 WebKit 回调）
    ask_destination();
}

pub fn did_finish(download: &WKDownload) {
    let hit = with_manager(|m| {
        let Some(item) = m.find_for_callbacks(download) else {
            m.last_event = format!("finish 未匹配 {:p}", download);
            return false;
        };
        m.last_event = "finish 已匹配".to_string();
        let mut b = item.borrow_mut();
        let done = b
            .download
            .as_ref()
            .map(|d| d.progress().completedUnitCount().max(0) as u64)
            .unwrap_or(b.received);
        b.state = State::Done;
        b.received = b.total.unwrap_or(done).max(b.received);
        b.download = None;
        b.resume = None;
        b.speed.reset();
        move_if_ready(&mut b);
        true
    });
    debug_log(&format!("finish hit={hit}"));
    if hit {
        crate::download_panel::refresh();
    }
}

pub fn did_fail(download: &WKDownload, error: &NSError, resume_data: Option<&NSData>) {
    let code = error.code();
    let desc = error.localizedDescription().to_string();
    debug_log(&format!(
        "fail dl={:p} code={code} resume={}",
        download,
        resume_data.is_some()
    ));
    let resume = resume_data.map(copy_data);
    with_manager(|m| {
        let Some(item) = m.find_for_callbacks(download) else {
            m.last_event = format!("fail 未匹配 {:p}", download);
            return;
        };
        m.last_event = "fail 已匹配".to_string();
        let mut b = item.borrow_mut();
        if b.state == State::Done {
            return;
        }
        let done = b
            .download
            .as_ref()
            .map(|d| d.progress().completedUnitCount().max(0) as u64)
            .unwrap_or(b.received);
        b.received = done.max(b.received);
        b.download = None;
        // -999 = NSURLErrorCancelled：用户取消不算错误；其余是网络中断等原因
        let cancelled = code == -999;
        // 取消完成回调与 didFail 谁先到都可能，已有续传数据不要被后来的空值覆盖
        let resume = resume.or_else(|| b.resume.take());
        b.resume = resume;
        b.state = State::Halted {
            cancelled,
            resumable: b.resume.is_some(),
        };
        b.error = if cancelled { None } else { Some(desc) };
        b.speed.reset();
    });
    crate::download_panel::refresh();
}

/// 记录用户选定的目标位置；如果下载已经完成（先下完再选位置），立刻把文件移过去
fn set_pending_dest(id: u64, dest: PathBuf) {
    with_manager(|m| {
        let Some(item) = m.item(id) else { return };
        let mut b = item.borrow_mut();
        if let Some(name) = dest.file_name() {
            b.filename = name.to_string_lossy().to_string();
        }
        b.pending_dest = Some(dest);
        move_if_ready(&mut b);
    });
    crate::download_panel::refresh();
}

/// 下载完成且用户已选位置时，把临时文件移到目标位置。
/// 同卷 rename；跨卷（或 rename 失败）copy + remove。源文件还没落盘时保持 pending，
/// 由轮询在下一轮重试。
fn move_if_ready(b: &mut Item) {
    if b.state != State::Done {
        return;
    }
    let Some(dst) = b.pending_dest.clone() else { return };
    let Some(src) = b.dest.clone() else {
        b.dest = Some(dst);
        b.pending_dest = None;
        return;
    };
    if src != dst {
        if !src.exists() {
            return; // 完成回调可能早于最后一段写盘
        }
        if std::fs::rename(&src, &dst).is_err() {
            if std::fs::copy(&src, &dst).is_err() {
                return; // 目标不可写：保留 pending，下次再试
            }
            let _ = std::fs::remove_file(&src);
        }
    }
    b.dest = Some(dst);
    b.pending_dest = None;
}

/// 询问模式：从队列里取出一个下载，弹保存面板（一次只弹一个）
fn ask_destination() {
    if TEST_PANEL.with(|t| t.get()) {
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
            // 记录已经不在了（被清除/取消）：跳过它继续下一个
            with_manager(|m| m.panel_busy = false);
            show_next_panel();
        }
    }
}

/// 非模态保存面板（不能在 WebKit 回调栈里跑嵌套模态 runloop）
fn show_panel(id: u64, suggested: String) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let panel = NSSavePanel::new(mtm);
    panel.setNameFieldStringValue(&NSString::from_str(&suggested));
    let prefs = with_shell(|sh| sh.prefs.borrow().clone()).unwrap_or_default();
    let dir = NSURL::fileURLWithPath(&NSString::from_str(&prefs.download_dir));
    panel.setDirectoryURL(Some(&dir));

    let p2 = panel.clone();
    let block = RcBlock::new(move |resp: objc2_app_kit::NSModalResponse| {
        if resp == 1 {
            // NSModalResponseOK
            let chosen = panel.URL().and_then(|u| u.path()).map(|p| p.to_string());
            if let Some(path) = chosen.filter(|p| !p.is_empty()) {
                set_pending_dest(id, PathBuf::from(path));
            } else {
                discard_pending(id);
            }
        } else {
            // 用户取消保存面板：这次下载没有目标位置，放弃
            discard_pending(id);
        }
        with_manager(|m| m.panel_busy = false);
        show_next_panel();
    });
    p2.beginWithCompletionHandler(&block);
}

/// 用户在保存面板里点了取消：关掉下载，删掉临时文件与记录
fn discard_pending(id: u64) {
    cancel_item(id);
    let path = with_manager(|m| m.item(id).map(|i| i.borrow().dest.clone())).flatten();
    if let Some(p) = path {
        let is_temp = p
            .file_name()
            .map(|n| n.to_string_lossy().starts_with(".lite-download-"))
            .unwrap_or(false);
        if is_temp {
            let _ = std::fs::remove_file(&p);
        }
    }
    remove_item(id);
}

/// 状态轮询：读进度、文件大小兜底、完成判定。返回列表是否有变化。
pub fn poll() -> bool {
    let mut changed = false;
    with_manager(|m| {
        let now = Instant::now();
        for item in &m.items {
            let mut b = item.borrow_mut();
            match b.state {
                State::Active => {
                    if let Some(dl) = b.download.as_ref() {
                        let progress = dl.progress();
                        let done = progress.completedUnitCount().max(0) as u64;
                        let total = if progress.isIndeterminate() || progress.totalUnitCount() <= 0
                        {
                            None
                        } else {
                            Some(progress.totalUnitCount() as u64)
                        };
                        let total = total.or(b.total);
                        if done != b.received || total != b.total {
                            b.received = done.max(b.received);
                            b.total = total;
                            let recv = b.received;
                            b.speed.push(now, recv);
                            changed = true;
                        }
                    }
                    // 文件大小兜底：新版 WebKit 直接写最终文件，完成回调偶尔会晚到
                    if let Some(path) = b.dest.clone() {
                        if let Ok(meta) = std::fs::metadata(&path) {
                            let size = meta.len();
                            if size > b.received {
                                b.received = size;
                                b.speed.push(now, size);
                                changed = true;
                            }
                            if let Some(total) = b.total {
                                if total > 0 && size >= total {
                                    b.state = State::Done;
                                    b.received = total.max(b.received);
                                    b.download = None;
                                    b.resume = None;
                                    b.speed.reset();
                                    move_if_ready(&mut b);
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                State::Done => {
                    if b.pending_dest.is_some() {
                        move_if_ready(&mut b);
                        changed = true;
                    }
                }
                _ => {}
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

/// 取消：进行中的停止传输并保留续传数据；已中断的放弃并删除半截文件
pub fn cancel_item(id: u64) {
    let Some(item) = with_manager(|m| m.item(id)) else { return };
    let (state, dl) = {
        let b = item.borrow();
        (b.state, b.download.clone())
    };
    match state {
        State::Active | State::Pending => {
            if let Some(dl) = dl {
                let block = RcBlock::new(move |resume: *mut NSData| {
                    let bytes = if resume.is_null() {
                        None
                    } else {
                        Some(unsafe { copy_data(&*resume) })
                    };
                    with_manager(|m| {
                        let Some(item) = m.item(id) else { return };
                        let mut b = item.borrow_mut();
                        b.download = None;
                        // 与 didFail 的先后顺序不定：已有续传数据时不要清掉
                        if bytes.is_some() {
                            b.resume = bytes;
                        }
                        b.state = State::Halted {
                            cancelled: true,
                            resumable: b.resume.is_some(),
                        };
                        b.error = None;
                        b.speed.reset();
                    });
                    crate::download_panel::refresh();
                });
                unsafe { dl.cancel(Some(&block)) };
            } else {
                with_manager(|m| {
                    let Some(item) = m.item(id) else { return };
                    let mut b = item.borrow_mut();
                    b.state = State::Halted {
                        cancelled: true,
                        resumable: false,
                    };
                });
            }
            crate::download_panel::refresh();
        }
        State::Halted { .. } | State::Done => remove_item(id),
    }
}

/// 继续下载：用保存的续传数据在当前标签的 web view 上重建下载
pub fn resume_item(id: u64) {
    let bytes = with_manager(|m| {
        m.item(id).and_then(|i| {
            let b = i.borrow();
            if matches!(b.state, State::Halted { resumable: true, .. }) {
                b.resume.clone()
            } else {
                None
            }
        })
    });
    let Some(bytes) = bytes else { return };
    let Some(view) = with_shell(|sh| sh.current_tab().and_then(|t| t.webview())).flatten() else {
        with_shell(|sh| sh.set_status(Some("⚠ 继续下载需要一个打开的标签页")));
        return;
    };
    let data = unsafe {
        NSData::dataWithBytes_length(
            bytes.as_ptr() as *const std::ffi::c_void,
            bytes.len(),
        )
    };
    // 立即把状态切回进行中，防止重复点「继续」发起两次
    with_manager(|m| {
        if let Some(item) = m.item(id) {
            let mut b = item.borrow_mut();
            b.state = State::Active;
            b.resume = None;
            b.error = None;
            b.speed.reset();
        }
    });
    let delegate = crate::delegates::shared_download_delegate();
    let block = RcBlock::new(move |dl: NonNull<WKDownload>| {
        let dl = unsafe { dl.as_ref() };
        unsafe { dl.setDelegate(Some(&delegate)) };
        let owned: Option<Retained<WKDownload>> =
            unsafe { Retained::retain(dl as *const _ as *mut WKDownload) };
        with_manager(|m| {
            if let Some(item) = m.item(id) {
                item.borrow_mut().download = owned;
            }
        });
        crate::download_panel::refresh();
    });
    unsafe { view.resumeDownloadFromResumeData_completionHandler(&data, &block) };
    crate::download_panel::refresh();
}

/// 打开已完成的文件
pub fn open_item(id: u64) {
    let path = with_manager(|m| m.item(id).and_then(|i| i.borrow().dest.clone()));
    let Some(path) = path else { return };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().openURL(&url);
}

/// 在 Finder 里显示文件
pub fn show_in_folder(id: u64) {
    let path = with_manager(|m| m.item(id).and_then(|i| i.borrow().dest.clone()));
    let Some(path) = path else { return };
    let p = NSString::from_str(&path.to_string_lossy());
    let root = NSString::from_str("");
    NSWorkspace::sharedWorkspace().selectFile_inFileViewerRootedAtPath(Some(&p), &root);
}

/// 移除一条记录（已中断的项顺带删掉半截文件；完成的文件保留）
pub fn remove_item(id: u64) {
    let info = with_manager(|m| {
        m.item(id).map(|i| {
            let b = i.borrow();
            (b.state, b.dest.clone())
        })
    });
    if let Some((state, Some(path))) = info {
        if matches!(state, State::Halted { .. } | State::Pending) {
            let _ = std::fs::remove_file(&path);
        }
    }
    with_manager(|m| m.remove(id));
    crate::download_panel::refresh();
}

/// 全部清除：去掉所有已结束的记录（进行中的保留）
pub fn clear_finished() {
    with_manager(|m| {
        let alive: Vec<u64> = m
            .items
            .iter()
            .filter(|i| matches!(i.borrow().state, State::Active))
            .map(|i| i.borrow().id)
            .collect();
        m.items.retain(|i| alive.contains(&i.borrow().id));
        m.queue.retain(|id| alive.contains(id));
    });
    crate::download_panel::refresh();
}

/// 抽屉顶部的诊断行（只有设置了 LITE_DL_DEBUG 才返回）
pub fn debug_line() -> Option<String> {
    std::env::var_os("LITE_DL_DEBUG")?;
    with_manager(|m| {
        if m.last_event.is_empty() {
            None
        } else {
            Some(m.last_event.clone())
        }
    })
}

pub fn snapshot() -> Vec<Row> {
    with_manager(|m| m.view())
}

/// 进行中下载的总进度（各项百分比平均；总大小未知的项不计入）
pub fn total_fraction() -> Option<f64> {
    with_manager(|m| {
        let mut sum = 0.0;
        let mut n = 0usize;
        for item in &m.items {
            let b = item.borrow();
            if b.state == State::Active {
                if let Some(t) = b.total {
                    if t > 0 {
                        sum += (b.received as f64 / t as f64).min(1.0);
                        n += 1;
                    }
                }
            }
        }
        (n > 0).then(|| sum / n as f64)
    })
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
