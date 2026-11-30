//! 收藏夹：数据模型 + 加密持久化 + 收藏夹栏。
//!
//! 加密说明：XOR 流 + base64，目的是防"明文扫描工具"直接 grep 出网址
//! （用户隐私需求），**不是密码学强度**——key 编译在二进制里，取证分析
//! 可解。注释与 README 均如实声明。

use crate::shell::{with_shell, Tab};
use cef::*;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

// ---- 混淆层（XOR 流 + base64，防扫描非防逆向）----

/// 固定混淆密钥（编译进二进制；防 grep 不防逆向）
const OBF_KEY: &[u8] = &[
    0x4c, 0x69, 0x74, 0x65, 0x42, 0x72, 0x6f, 0x77, 0x73, 0x65, 0x72, 0x2d,
    0x6b, 0x65, 0x79, 0x2d, 0x76, 0x31, 0x2d, 0x6b, 0x79, 0x6c, 0x69, 0x6e,
    0x2d, 0x61, 0x72, 0x6d, 0x36, 0x34, 0x2d, 0x7a,
];

fn xor_stream(data: &[u8]) -> Vec<u8> {
    data.iter()
        .enumerate()
        .map(|(i, b)| b ^ OBF_KEY[i % OBF_KEY.len()])
        .collect()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(s.len());
    for c in s.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let v = B64.iter().position(|&x| x == c)? as u32;
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        let mut n = 0u32;
        for (i, v) in chunk.iter().enumerate() {
            n |= v << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

// ---- 数据模型 ----

#[derive(Clone)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

pub struct Bookmarks {
    list: RefCell<Vec<Bookmark>>,
}

fn dat_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    format!("{home}/.config/X1Browser").into()
}

impl Bookmarks {
    pub fn new() -> Rc<Bookmarks> {
        let bs = Rc::new(Bookmarks { list: RefCell::new(Vec::new()) });
        bs.load();
        bs
    }

    fn load(&self) {
        let p = dat_path();
        let _ = std::fs::create_dir_all(&p);
        let file = p.join("bookmarks.dat");
        let Ok(raw) = std::fs::read_to_string(&file) else { return };
        let Some(payload) = raw.strip_prefix("LBMK1:") else { return };
        let Some(plain) = b64_decode(payload).and_then(|d| xor_stream(&d).into_utf8_ok()) else {
            eprintln!("[bm] bookmarks.dat 解密失败，忽略");
            return;
        };
        let mut v = Vec::new();
        for line in plain.lines() {
            // 行格式：url\ttitle（url 无制表符，title 可能有）
            if let Some((url, title)) = line.split_once('\t') {
                if !url.is_empty() {
                    v.push(Bookmark { title: title.to_string(), url: url.to_string() });
                }
            }
        }
        *self.list.borrow_mut() = v;
    }

    fn save(&self) {
        let text: String = self
            .list
            .borrow()
            .iter()
            .map(|b| format!("{}\t{}\n", b.url, b.title))
            .collect();
        let enc = format!("LBMK1:{}", b64_encode(&xor_stream(text.as_bytes())));
        let _ = std::fs::write(dat_path().join("bookmarks.dat"), enc);
    }

    pub fn contains(&self, url: &str) -> bool {
        self.list.borrow().iter().any(|b| b.url == url)
    }

    pub fn all(&self) -> Vec<Bookmark> {
        self.list.borrow().clone()
    }

    /// 切换收藏状态。返回 true=已收藏，false=已取消。
    pub fn toggle(&self, url: &str, title: &str) -> bool {
        let mut l = self.list.borrow_mut();
        if let Some(pos) = l.iter().position(|b| b.url == url) {
            l.remove(pos);
            drop(l);
            self.save();
            false
        } else {
            let t = if title.trim().is_empty() { url.to_string() } else { title.to_string() };
            l.push(Bookmark { title: t, url: url.to_string() });
            drop(l);
            self.save();
            true
        }
    }

    pub fn rename(&self, url: &str, new_title: &str) {
        let mut l = self.list.borrow_mut();
        if let Some(b) = l.iter_mut().find(|b| b.url == url) {
            b.title = new_title.to_string();
        }
        drop(l);
        self.save();
    }

    pub fn remove(&self, url: &str) {
        self.toggle(url, ""); // toggle 对已存在项即删除
    }
}

/// b64/xor 中转：&Vec<u8> → Option<String>
trait IntoUtf8 {
    fn into_utf8_ok(self) -> Option<String>;
}
impl IntoUtf8 for Vec<u8> {
    fn into_utf8_ok(self) -> Option<String> {
        String::from_utf8(self).ok()
    }
}

/// settings.ini 加密（供 Prefs 使用；同 OBF_KEY 流）
pub fn encrypt_ini(plain: &str) -> String {
    b64_encode(&xor_stream(plain.as_bytes()))
}

/// settings.ini 解密（供 Prefs 使用）
pub fn decrypt_ini(body: &str) -> Option<String> {
    b64_decode(body).map(|d| xor_stream(&d)).and_then(|d| String::from_utf8(d).ok())
}

// ---- 收藏夹栏 ----

/// 构建一个标签页的收藏夹栏（数据共享 Shell.bookmarks，变更时全局刷新）
pub fn build_bar(tab: &Rc<Tab>) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bar.set_widget_name("bmbar");
    fill_bar(&bar, tab);
    bar
}

/// 重建某标签页收藏栏内容（数据变更后由 Shell::refresh_bookmark_bars 驱动）
pub fn fill_bar(bar: &gtk::Box, tab: &Rc<Tab>) {
    for child in bar.children() {
        bar.remove(&child);
    }
    let items = with_shell(|sh| sh.bookmarks.all()).unwrap_or_default();
    if items.is_empty() {
        let hint = gtk::Label::new(Some("（收藏栏为空：点工具栏 ☆ 收藏当前页）"));
        hint.set_opacity(0.55);
        hint.set_margin_start(8);
        bar.pack_start(&hint, false, false, 0);
    } else {
        for b in items {
            let shown: String = b.title.chars().take(20).collect();
            let btn = gtk::Button::with_label(&shown);
            btn.set_tooltip_text(Some(&format!("{}\n{}", b.title, b.url)));
            btn.set_relief(gtk::ReliefStyle::None);
            let url = b.url.clone();
            btn.connect_button_press_event(glib::clone!(@weak tab => @default-return glib::Propagation::Proceed, move |_, e| {
                let open = |new_tab: bool| {
                    with_shell(|sh| {
                        if new_tab {
                            sh.new_tab(&url);
                        } else if let Some(t) = sh.current_tab() {
                            *t.url.borrow_mut() = url.clone();
                            if let Some(br) = t.browser.borrow().clone() {
                                br.main_frame()
                                    .expect("frame")
                                    .load_url(Some(&CefString::from(url.as_str())));
                            }
                        }
                    });
                };
                match e.button() {
                    2 => open(true),                            // 中键 = 新标签
                    3 => { popup_item_menu(&url); }             // 右键 = 菜单
                    _ if e.state().contains(gtk::gdk::ModifierType::CONTROL_MASK) => open(true),
                    _ => open(false),                            // 左键 = 当前标签
                }
                glib::Propagation::Stop
            }));
            bar.pack_start(&btn, false, false, 0);
        }
    }
    bar.show_all();
}

/// 收藏项右键菜单：打开 / 新标签打开 / 重命名 / 删除
fn popup_item_menu(url: &str) {
    let menu = gtk::Menu::new();
    let url2 = url.to_string();
    let mi = |label: &str, menu: &gtk::Menu| {
        let m = gtk::MenuItem::with_label(label);
        menu.append(&m);
        m
    };
    let m_open = mi("打开", &menu);
    let url3 = url2.clone();
    m_open.connect_activate(move |_| {
        with_shell(|sh| {
            if let Some(t) = sh.current_tab() {
                if let Some(br) = t.browser.borrow().clone() {
                    br.main_frame()
                        .expect("frame")
                        .load_url(Some(&CefString::from(url3.as_str())));
                }
            }
        });
    });
    let m_new = mi("在新标签页打开", &menu);
    let url4 = url2.clone();
    m_new.connect_activate(move |_| {
        with_shell(|sh| sh.new_tab(&url4));
    });
    menu.append(&gtk::SeparatorMenuItem::new());
    let m_ren = mi("重命名…", &menu);
    let url5 = url2.clone();
    m_ren.connect_activate(move |_| rename_dialog(&url5));
    let m_del = mi("删除", &menu);
    let url6 = url2.clone();
    m_del.connect_activate(move |_| {
        with_shell(|sh| {
            sh.bookmarks.remove(&url6);
            sh.refresh_bookmark_bars();
        });
    });
    menu.show_all();
    menu.popup_at_pointer(None);
}

/// 重命名对话框（模态小窗）
fn rename_dialog(url: &str) {
    let Some(parent) = with_shell(|sh| sh.window.clone()) else { return };
    let dlg = gtk::Dialog::with_buttons(
        Some("重命名收藏"),
        Some(&parent),
        gtk::DialogFlags::MODAL,
        &[("取消", gtk::ResponseType::Cancel), ("确定", gtk::ResponseType::Ok)],
    );
    dlg.set_default_size(360, 100);
    let area = dlg.content_area();
    let entry = gtk::Entry::new();
    let cur = with_shell(|s| {
        s.bookmarks
            .all()
            .into_iter()
            .find(|b| b.url == url)
            .map(|b| b.title)
            .unwrap_or_default()
    })
    .unwrap_or_default();
    entry.set_text(&cur);
    area.pack_start(&entry, true, true, 8);
    area.show_all();
    if dlg.run() == gtk::ResponseType::Ok {
        let t = entry.text().to_string();
        if !t.trim().is_empty() {
            with_shell(|s| {
                s.bookmarks.rename(url, t.trim());
                s.refresh_bookmark_bars();
            });
        }
    }
    dlg.close();
}
