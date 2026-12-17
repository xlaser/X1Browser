//! 跨平台标签/窗口会话状态机（通用引擎）。
//!
//! 只保存与平台无关的状态与策略：标签顺序、当前标签、窗口归属、撕离移交、
//! 关闭邻选、休眠挑选、地址栏 pending 消费规则。平台视图句柄（WKWebView /
//! WebView2 controller）留在各壳里按 id 侧表管理，引擎不持有。
//!
//! 先例：download.rs 的纯状态机；mac 壳守护语义（tab_move/close_tab/tab_sleep/
//! url_sync 自检）逐条移植为本模块单测，win 壳对齐时复用同一套断言。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

/// 标签的纯状态（不含平台视图）。字段语义与 mac 壳 Tab 一致。
pub struct TabState {
    /// 稳定 ID：重排、关闭后晚到的异步结果都不能按下标认领
    pub id: u64,
    pub title: RefCell<String>,
    pub url: RefCell<String>,
    pub loading: Cell<bool>,
    pub can_go_back: Cell<bool>,
    pub can_go_forward: Cell<bool>,
    /// 已休眠（壳里视图为 None）
    pub suspended: Cell<bool>,
    /// 最后一次成为当前标签的时间（决定何时休眠）
    pub last_active: Cell<Instant>,
    /// 正在加载的目标 URL：提交前地址栏先显示它，避免被旧 URL 覆盖
    pub pending_url: RefCell<Option<String>>,
    /// 规则未就绪时暂缓的导航；就绪/失败后释放
    pub deferred_url: RefCell<Option<String>>,
    /// 图标来源（异步结果核对依据）
    pub favicon_url: RefCell<String>,
    pub favicon_generation: Cell<u64>,
}

impl TabState {
    fn new(id: u64, url: String) -> Self {
        TabState {
            id,
            title: RefCell::new(String::new()),
            url: RefCell::new(url),
            loading: Cell::new(false),
            can_go_back: Cell::new(false),
            can_go_forward: Cell::new(false),
            suspended: Cell::new(false),
            last_active: Cell::new(Instant::now()),
            pending_url: RefCell::new(None),
            deferred_url: RefCell::new(None),
            favicon_url: RefCell::new(String::new()),
            favicon_generation: Cell::new(0),
        }
    }
}

/// 一个窗口的标签会话
pub struct WindowSession {
    pub id: u64,
    pub tabs: RefCell<Vec<Rc<TabState>>>,
    pub current: Cell<usize>,
}

impl WindowSession {
    pub fn tab(&self, idx: usize) -> Option<Rc<TabState>> {
        self.tabs.borrow().get(idx).cloned()
    }
    pub fn current_tab(&self) -> Option<Rc<TabState>> {
        self.tab(self.current.get())
    }
    pub fn len(&self) -> usize {
        self.tabs.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.borrow().iter().position(|t| t.id == id)
    }
}

/// 合并后的两侧状态
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MergeOutcome {
    /// 源窗已无标签（壳应关闭该窗口）
    pub source_empty: bool,
    pub source_current: usize,
    /// 目标窗当前标签 = 合并进来的标签下标
    pub target_current: usize,
}

/// 关闭标签后的后续动作
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloseOutcome {
    /// 关闭后应选中的下标（窗口空时为 None）
    pub next: Option<usize>,
    /// 窗口已无标签（壳应关闭该窗口）
    pub empty: bool,
}

/// 内存/播放探针：平台注入（mac 用 sysctl/proc_pid_rusage/JS 音频探测）
pub trait MemoryProbe {
    /// 系统内存压力：1 正常 / 2 警告 / 4 严重
    fn pressure(&self) -> i32;
    /// 全部网页进程占用字节
    fn page_total(&self) -> u64;
    /// 物理内存字节
    fn total_ram(&self) -> u64;
    /// 该标签是否在播放音视频
    fn playing(&self, tab_id: u64) -> bool;
}

pub struct Engine {
    pub windows: RefCell<Vec<Rc<WindowSession>>>,
    next_tab_id: Cell<u64>,
    next_window_id: Cell<u64>,
}

impl Engine {
    pub fn new() -> Self {
        Engine {
            windows: RefCell::new(Vec::new()),
            next_tab_id: Cell::new(1),
            next_window_id: Cell::new(1),
        }
    }

    pub fn new_window(&self) -> Rc<WindowSession> {
        let id = self.next_window_id.get();
        self.next_window_id.set(id + 1);
        let w = Rc::new(WindowSession {
            id,
            tabs: RefCell::new(Vec::new()),
            current: Cell::new(0),
        });
        self.windows.borrow_mut().push(w.clone());
        w
    }

    /// 用壳里的现有标签快照建会话（id/顺序/current 对齐），
    /// 供壳把撕离等移交操作交给引擎决策后再写回。
    pub fn window_from(&self, tabs: &[(u64, String)], current: usize) -> Rc<WindowSession> {
        let w = self.new_window();
        {
            let mut v = w.tabs.borrow_mut();
            for (id, url) in tabs {
                v.push(Rc::new(TabState {
                    id: *id,
                    title: RefCell::new(String::new()),
                    url: RefCell::new(url.clone()),
                    loading: Cell::new(false),
                    can_go_back: Cell::new(false),
                    can_go_forward: Cell::new(false),
                    suspended: Cell::new(false),
                    last_active: Cell::new(Instant::now()),
                    pending_url: RefCell::new(None),
                    deferred_url: RefCell::new(None),
                    favicon_url: RefCell::new(String::new()),
                    favicon_generation: Cell::new(0),
                }));
            }
        }
        w.current.set(current.min(w.len().saturating_sub(1)));
        w
    }

    pub fn window(&self, id: u64) -> Option<Rc<WindowSession>> {
        self.windows.borrow().iter().find(|w| w.id == id).cloned()
    }

    pub fn remove_window(&self, id: u64) {
        self.windows.borrow_mut().retain(|w| w.id != id);
    }

    /// 追加标签（不切换；是否切换由 settle 决定）。返回 (标签, 下标)。
    pub fn new_tab(&self, win: &WindowSession, url: &str) -> (Rc<TabState>, usize) {
        let id = self.next_tab_id.get();
        self.next_tab_id.set(id + 1);
        let t = Rc::new(TabState::new(id, url.to_string()));
        let mut tabs = win.tabs.borrow_mut();
        tabs.push(t.clone());
        (t, tabs.len() - 1)
    }

    /// 新标签是否立即切换：第一个标签或偏好「打开新标签后自动切换」
    pub fn settle(&self, idx: usize, auto_switch: bool) -> bool {
        idx == 0 || auto_switch
    }

    /// 条内重排；current 跟随同一个标签（三分支修正）
    pub fn move_tab(&self, win: &WindowSession, from: usize, to: usize) {
        let mut tabs = win.tabs.borrow_mut();
        let n = tabs.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let t = tabs.remove(from);
        tabs.insert(to, t);
        let cur = win.current.get();
        let new_cur = if cur == from {
            to
        } else if from < cur && to >= cur {
            cur - 1
        } else if from > cur && to <= cur {
            cur + 1
        } else {
            cur
        };
        win.current.set(new_cur);
    }

    /// 关闭标签：返回邻选下标与窗口是否空。邻选规则 idx.min(len-1)。
    pub fn close_tab(&self, win: &WindowSession, idx: usize) -> CloseOutcome {
        let mut tabs = win.tabs.borrow_mut();
        if idx >= tabs.len() {
            return CloseOutcome {
                next: Some(win.current.get().min(tabs.len().saturating_sub(1))),
                empty: tabs.is_empty(),
            };
        }
        tabs.remove(idx);
        if tabs.is_empty() {
            win.current.set(0);
            return CloseOutcome {
                next: None,
                empty: true,
            };
        }
        let next = idx.min(tabs.len() - 1);
        win.current.set(next);
        CloseOutcome {
            next: Some(next),
            empty: false,
        }
    }

    /// 切换当前标签：旧标签开始计后台时间，新标签刷新活跃时间
    pub fn switch_tab(&self, win: &WindowSession, idx: usize) {
        let tabs = win.tabs.borrow();
        if idx >= tabs.len() {
            return;
        }
        let now = Instant::now();
        if let Some(old) = tabs.get(win.current.get()) {
            old.last_active.set(now);
        }
        tabs[idx].last_active.set(now);
        drop(tabs);
        win.current.set(idx);
    }

    /// 循环切换（Ctrl+Tab 语义），返回新下标
    pub fn cycle_tab(&self, win: &WindowSession, delta: i32) -> usize {
        let n = win.len();
        if n == 0 {
            return 0;
        }
        let cur = win.current.get() as i32;
        let next = (cur + delta).rem_euclid(n as i32) as usize;
        self.switch_tab(win, next);
        next
    }

    /// 撕离：把标签移入一个新窗口。源窗 current 修正；新窗 current=0。
    /// 返回新窗口（源窗可能因此变空，由壳决定关窗）。
    pub fn tear_off(&self, tab_id: u64, from_win_id: u64) -> Option<Rc<WindowSession>> {
        let from = self.window(from_win_id)?;
        let idx = from.index_of(tab_id)?;
        let tab = from.tabs.borrow_mut().remove(idx);
        // 源窗 current 修正（与 move_tab 移除语义一致）
        let cur = from.current.get();
        let n = from.len();
        let new_cur = if n == 0 {
            0
        } else if cur == idx {
            idx.min(n - 1)
        } else if idx < cur {
            cur - 1
        } else {
            cur
        };
        from.current.set(new_cur);
        let to = self.new_window();
        to.tabs.borrow_mut().push(tab);
        to.current.set(0);
        Some(to)
    }

    /// 合并：把标签从源窗移入**现有**目标窗的 index 处（Chrome 拼合语义）。
    /// 合并进来的标签成为目标窗当前标签；源窗 current 修正、可能变空。
    pub fn merge_tab(
        &self,
        tab_id: u64,
        from_win_id: u64,
        to_win_id: u64,
        index: usize,
    ) -> Option<MergeOutcome> {
        if from_win_id == to_win_id {
            return None;
        }
        let from = self.window(from_win_id)?;
        let to = self.window(to_win_id)?;
        let idx = from.index_of(tab_id)?;
        let tab = from.tabs.borrow_mut().remove(idx);
        let cur = from.current.get();
        let n = from.len();
        let source_current = if n == 0 {
            0
        } else if cur == idx {
            idx.min(n - 1)
        } else if idx < cur {
            cur - 1
        } else {
            cur
        };
        from.current.set(source_current);
        let at = index.min(to.len());
        to.tabs.borrow_mut().insert(at, tab);
        to.current.set(at);
        Some(MergeOutcome {
            source_empty: n == 0,
            source_current,
            target_current: at,
        })
    }

    /// 跨窗口按 id 找标签：返回 (窗口, 标签, 下标)
    pub fn tab_by_id(&self, id: u64) -> Option<(Rc<WindowSession>, Rc<TabState>, usize)> {
        for w in self.windows.borrow().iter() {
            if let Some(idx) = w.index_of(id) {
                let t = w.tabs.borrow()[idx].clone();
                return Some((w.clone(), t, idx));
            }
        }
        None
    }

    /// 地址栏 pending 消费：返回是否允许用真实 URL 覆盖地址栏。
    /// 仍在加载且 webview 报旧 URL 时保持用户目标，不覆盖。
    pub fn consume_pending(&self, tab: &TabState, shown: &str, loading: bool) -> bool {
        let pending = tab.pending_url.borrow().clone();
        match pending {
            Some(p) => {
                if shown == p || !loading {
                    *tab.pending_url.borrow_mut() = None;
                    true
                } else {
                    false
                }
            }
            None => true,
        }
    }

    /// 地址栏回车策略：偏好新标签且当前不是空白新标签页 → 开新标签
    pub fn navigate_opens_new_tab(&self, new_tab_links: bool, current_is_new_page: bool) -> bool {
        new_tab_links && !current_is_new_page
    }

    /// 休眠挑选：和两个壳的休眠检查同一份规则（见 [`crate::tab_sleep::plan`]）。
    /// `minutes` 是休眠时长（0 = 永不休眠）。一轮只挑一个最久没看的后台标签；到点但正在
    /// 播放音视频的顺延（把活跃时间改到现在）。
    pub fn suspend_pick(
        &self,
        win: &WindowSession,
        now: Instant,
        minutes: i32,
        probe: &dyn MemoryProbe,
    ) -> Option<usize> {
        let budget = (probe.total_ram() / 4).clamp(512 * 1024 * 1024, 8 * 1024 * 1024 * 1024);
        let over_budget = probe.page_total() > budget;
        let tabs = win.tabs.borrow();
        let cur = win.current.get();
        let status: Vec<crate::tab_sleep::TabStatus> = tabs
            .iter()
            .enumerate()
            .map(|(i, t)| crate::tab_sleep::TabStatus {
                current: i == cur,
                suspended: t.suspended.get(),
                loading: t.loading.get(),
                idle: now.saturating_duration_since(t.last_active.get()),
            })
            .collect();
        let plan = crate::tab_sleep::plan(minutes, probe.pressure(), over_budget, &status, |i| {
            probe.playing(tabs[i].id)
        });
        for i in plan.defer {
            tabs[i].last_active.set(now); // 播放中顺延
        }
        plan.suspend
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct FakeProbe {
        pressure: i32,
        total: u64,
        ram: u64,
        playing_ids: Vec<u64>,
    }
    impl MemoryProbe for FakeProbe {
        fn pressure(&self) -> i32 {
            self.pressure
        }
        fn page_total(&self) -> u64 {
            self.total
        }
        fn total_ram(&self) -> u64 {
            self.ram
        }
        fn playing(&self, id: u64) -> bool {
            self.playing_ids.contains(&id)
        }
    }
    fn probe() -> FakeProbe {
        FakeProbe {
            pressure: 1,
            total: 0,
            ram: 16 * 1024 * 1024 * 1024,
            playing_ids: vec![],
        }
    }

    fn engine_with(n: usize) -> (Engine, Rc<WindowSession>) {
        let e = Engine::new();
        let w = e.new_window();
        for i in 0..n {
            e.new_tab(&w, &format!("https://example.com/{i}"));
        }
        (e, w)
    }

    #[test]
    fn move_keeps_current_on_same_tab() {
        let (e, w) = engine_with(3);
        e.switch_tab(&w, 2);
        let cur_id = w.current_tab().unwrap().id;
        e.move_tab(&w, 2, 0);
        assert_eq!(w.current.get(), 0);
        assert_eq!(w.current_tab().unwrap().id, cur_id);
        // 非当前标签跨过 current：current 下标修正但仍是同一标签
        e.move_tab(&w, 2, 0);
        assert_eq!(w.current.get(), 1);
        assert_eq!(w.current_tab().unwrap().id, cur_id);
        let urls: Vec<String> = w
            .tabs
            .borrow()
            .iter()
            .map(|t| t.url.borrow().clone())
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/1".to_string(),
                "https://example.com/2".to_string(),
                "https://example.com/0".to_string()
            ]
        );
    }

    #[test]
    fn close_selects_neighbor_and_reports_empty() {
        let (e, w) = engine_with(3);
        e.switch_tab(&w, 1);
        let out = e.close_tab(&w, 1);
        assert_eq!(out.next, Some(1));
        assert!(!out.empty);
        assert_eq!(w.len(), 2);
        let out = e.close_tab(&w, 0);
        assert_eq!(out.next, Some(0));
        let out = e.close_tab(&w, 0);
        assert!(out.empty);
        assert_eq!(out.next, None);
    }

    #[test]
    fn cycle_wraps_both_directions() {
        let (e, w) = engine_with(3);
        assert_eq!(e.cycle_tab(&w, 1), 1);
        assert_eq!(e.cycle_tab(&w, 1), 2);
        assert_eq!(e.cycle_tab(&w, 1), 0);
        assert_eq!(e.cycle_tab(&w, -1), 2);
    }

    #[test]
    fn settle_first_tab_or_pref() {
        let (e, w) = engine_with(1);
        assert!(e.settle(0, false));
        let (_, idx) = e.new_tab(&w, "https://example.com/x");
        assert!(!e.settle(idx, false));
        assert!(e.settle(idx, true));
    }

    #[test]
    fn tear_off_moves_tab_and_fixes_both_cursors() {
        let (e, w) = engine_with(3);
        e.switch_tab(&w, 1);
        let mid_id = w.tab(1).unwrap().id;
        let nw = e.tear_off(mid_id, w.id).unwrap();
        assert_eq!(nw.len(), 1);
        assert_eq!(nw.current.get(), 0);
        assert_eq!(nw.current_tab().unwrap().id, mid_id);
        assert_eq!(w.len(), 2);
        // 源窗 current 原为 1，移除下标 1 后邻选 1（原下标 2 的标签）
        assert_eq!(w.current.get(), 1);
        assert_eq!(w.tab(1).unwrap().url.borrow().as_str(), "https://example.com/2");
        // 跨窗查找能找到撕离出去的标签
        let (found_win, _, idx) = e.tab_by_id(mid_id).unwrap();
        assert_eq!(found_win.id, nw.id);
        assert_eq!(idx, 0);
        assert_eq!(e.windows.borrow().len(), 2);
    }

    #[test]
    fn tear_off_last_tab_leaves_source_empty() {
        let (e, w) = engine_with(1);
        let id = w.tab(0).unwrap().id;
        let nw = e.tear_off(id, w.id).unwrap();
        assert!(w.is_empty());
        assert_eq!(nw.len(), 1);
        // 源窗空 → 壳关窗后移除注册
        e.remove_window(w.id);
        assert_eq!(e.windows.borrow().len(), 1);
    }

    #[test]
    fn tear_off_non_current_keeps_source_current_tab() {
        let (e, w) = engine_with(3);
        e.switch_tab(&w, 2);
        let cur_id = w.current_tab().unwrap().id;
        let id0 = w.tab(0).unwrap().id;
        e.tear_off(id0, w.id).unwrap();
        assert_eq!(w.current.get(), 1);
        assert_eq!(w.current_tab().unwrap().id, cur_id);
    }

    #[test]
    fn merge_moves_tab_and_sets_both_cursors() {
        let (e, w) = engine_with(3);
        let to = e.new_window();
        e.new_tab(&to, "https://target.example/0");
        e.new_tab(&to, "https://target.example/1");
        e.switch_tab(&w, 2);
        let mid_id = w.tab(1).unwrap().id;
        let out = e.merge_tab(mid_id, w.id, to.id, 1).unwrap();
        assert!(!out.source_empty);
        assert_eq!(out.source_current, 1); // 源窗原 current 2，移除下标 1 后修正为 1
        assert_eq!(out.target_current, 1);
        assert_eq!(w.len(), 2);
        assert_eq!(to.len(), 3);
        assert_eq!(to.tab(1).unwrap().id, mid_id);
        assert_eq!(to.current.get(), 1);
        // index 越界 clamp 到末尾
        let other = w.tab(0).unwrap().id;
        let out = e.merge_tab(other, w.id, to.id, 99).unwrap();
        assert_eq!(out.target_current, 3);
        assert_eq!(to.len(), 4);
        // 同窗拒绝
        assert!(e.merge_tab(to.tab(0).unwrap().id, to.id, to.id, 0).is_none());
    }

    #[test]
    fn merge_last_tab_empties_source() {
        let (e, w) = engine_with(1);
        let to = e.new_window();
        e.new_tab(&to, "https://target.example/");
        let id = w.tab(0).unwrap().id;
        let out = e.merge_tab(id, w.id, to.id, 0).unwrap();
        assert!(out.source_empty);
        assert!(w.is_empty());
        assert_eq!(to.len(), 2);
        assert_eq!(to.current.get(), 0);
    }

    #[test]
    fn pending_holds_target_while_loading_old_url() {
        let (e, w) = engine_with(1);
        let t = w.tab(0).unwrap();
        *t.pending_url.borrow_mut() = Some("https://target.example/".into());
        // 仍在加载、webview 报旧 URL → 不覆盖
        assert!(!e.consume_pending(&t, "https://old.example/", true));
        assert!(t.pending_url.borrow().is_some());
        // 提交到目标 → 清 pending 并允许覆盖
        assert!(e.consume_pending(&t, "https://target.example/", true));
        assert!(t.pending_url.borrow().is_none());
        // 加载结束但 URL 仍是旧的（失败/重定向回落）→ 也清
        *t.pending_url.borrow_mut() = Some("https://target.example/".into());
        assert!(e.consume_pending(&t, "https://old.example/", false));
        assert!(t.pending_url.borrow().is_none());
        // 无 pending → 总是允许
        assert!(e.consume_pending(&t, "https://old.example/", true));
    }

    #[test]
    fn navigate_pref_opens_new_tab_only_on_used_page() {
        let e = Engine::new();
        assert!(e.navigate_opens_new_tab(true, false));
        assert!(!e.navigate_opens_new_tab(true, true));
        assert!(!e.navigate_opens_new_tab(false, false));
    }

    #[test]
    fn suspend_pick_thresholds_and_playing_defer() {
        let (e, w) = engine_with(3);
        e.switch_tab(&w, 0);
        let now = Instant::now();
        let old = now - Duration::from_secs(31 * 60);
        w.tab(1).unwrap().last_active.set(old);
        w.tab(2).unwrap().last_active.set(now - Duration::from_secs(60));
        let minutes = crate::tab_sleep::DEFAULT_MINUTES;
        // 无压力：只有 30 分钟那条到期
        assert_eq!(e.suspend_pick(&w, now, minutes, &probe()), Some(1));
        // 播放中顺延：1 被跳过，2 仍不到期 → None
        let p = FakeProbe {
            playing_ids: vec![w.tab(1).unwrap().id],
            ..probe()
        };
        assert_eq!(e.suspend_pick(&w, now, minutes, &p), None);
        // 内存压力 ≥2：≥10s 即到期，挑最久的 1（上一步顺延刷新过 1 的时间，先还原）
        w.tab(1).unwrap().last_active.set(old);
        let p = FakeProbe {
            pressure: 2,
            ..probe()
        };
        assert_eq!(e.suspend_pick(&w, now, minutes, &p), Some(1));
        // 超预算：≥60s 到期 → 2
        let p = FakeProbe {
            total: 16 * 1024 * 1024 * 1024,
            ..probe()
        };
        w.tab(1).unwrap().last_active.set(now); // 1 刚活跃
        assert_eq!(e.suspend_pick(&w, now, minutes, &p), Some(2));
        // 当前标签与 loading 不参与
        w.tab(2).unwrap().loading.set(true);
        assert_eq!(e.suspend_pick(&w, now, minutes, &p), None);
    }

    #[test]
    fn suspend_pick_honours_the_configured_minutes_and_never() {
        let (e, w) = engine_with(2);
        e.switch_tab(&w, 0);
        let now = Instant::now();
        w.tab(1).unwrap().last_active.set(now - Duration::from_secs(6 * 60));
        assert_eq!(e.suspend_pick(&w, now, 5, &probe()), Some(1), "5 分钟档：6 分钟没看就休眠");
        w.tab(1).unwrap().last_active.set(now - Duration::from_secs(4 * 60));
        assert_eq!(e.suspend_pick(&w, now, 5, &probe()), None, "5 分钟档：4 分钟还没到");
        w.tab(1).unwrap().last_active.set(now - Duration::from_secs(25 * 3600));
        assert_eq!(e.suspend_pick(&w, now, 1440, &probe()), Some(1), "24 小时档：25 小时没看才睡");
        assert_eq!(e.suspend_pick(&w, now, 0, &probe()), None, "永不休眠：再久也不睡");
    }
}
