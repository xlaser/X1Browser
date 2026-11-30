//! 收藏夹栏 GTK UI（数据模型与加密已迁 lite-core::bookmarks）。

use crate::shell::{with_shell, Tab};
use cef::*;
use gtk::prelude::*;
use std::rc::Rc;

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
