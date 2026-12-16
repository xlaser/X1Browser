//! 历史「合并相同网站」自检：子域名归主域、组头计数、默认收起、展开铺子条目
#![allow(dead_code)]
#[path = "../src/adblock.rs"] mod adblock;
#[path = "../src/drawer.rs"] mod drawer;
#[path = "../src/bookmarks_panel.rs"] mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"] mod bookmark_bar;
#[path = "../src/cookies.rs"] mod cookies;
#[path = "../src/delegates.rs"] mod delegates;
#[path = "../src/download_panel.rs"] mod download_panel;
#[path = "../src/downloads.rs"] mod downloads;
#[path = "../src/history_panel.rs"] mod history_panel;
#[path = "../src/hover.rs"] mod hover;
#[path = "../src/settings.rs"] mod settings;
#[path = "../src/site_list_editor.rs"] mod site_list_editor;
#[path = "../src/favicon.rs"] mod favicon;
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"] mod shell;
#[path = "../src/stats.rs"] mod stats;
#[path = "../src/tabbar.rs"] mod tabbar;
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplicationActivationPolicy;
use shell::Shell;
fn expect(ok: bool, what: &str) -> bool { println!("{} {what}", if ok {"✓"} else {"❌"}); ok }
fn main(){ objc2::rc::autoreleasepool(|_| unsafe {
 let mtm=MainThreadMarker::new().unwrap(); objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
 let root=std::env::temp_dir().join(format!("lite-hmerge-{}",std::process::id())); let _=std::fs::remove_dir_all(&root);
 std::fs::create_dir_all(root.join("Library/Application Support/X1Browser")).unwrap(); std::env::set_var("HOME",&root);
 { let mut p=lite_core::prefs::Prefs::default(); p.history_enabled=true; p.cache_backend="memory".into(); p.adblock_enabled=false; p.persist_cookies=false; p.save(); }
 let sh=Shell::build("about:blank");
 let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
 { let h=sh.history.borrow(); let h=h.as_ref().unwrap();
   h.add("https://www.163.com/a","网易A",now-60);
   h.add("https://dy.163.com/b","网易B",now-120);
   h.add("https://www.163.com/c","网易C",now-180);
   h.add("https://example.com/x","例X",now-240);
   h.add("https://example.com/y","例Y",now-300);
   h.add("https://deepseek.com/z","深Z",now-360); }
 sh.show_drawer(drawer::Drawer::History);
 let mut ok=true;
 ok &= expect(history_panel::debug_sites().is_empty(), "默认不合并：无站点组头");
 history_panel::debug_set_merge(true);
 ok &= expect(lite_core::prefs::Prefs::load().history_merge_sites, "开关的选法记进设置文件");
 let sites=history_panel::debug_sites();
 ok &= expect(sites.len()==3, "合并后 3 个站点组");
 ok &= expect(sites.iter().any(|(k,c,e)| k=="163.com" && *c==3 && !*e), "163.com 归组 3 条默认收起");
 ok &= expect(sites.iter().any(|(k,c,_)| k=="example.com" && *c==2), "example.com 2 条");
 history_panel::debug_expand("163.com");
 let sites2=history_panel::debug_sites();
 ok &= expect(sites2.iter().any(|(k,_,e)| k=="163.com" && *e), "展开 163.com");
 ok &= expect(history_panel::debug_entries().len()==6, "页内条目=6（含展开子条目）");
 history_panel::debug_set_merge(false);
 ok &= expect(!lite_core::prefs::Prefs::load().history_merge_sites, "关掉后设置文件里也关了");
 ok &= expect(history_panel::debug_sites().is_empty(), "关闭合并恢复平铺");
 if ok { println!("✅ 历史合并自检全部通过"); std::process::exit(0); }
 println!("❌ 历史合并自检有失败项"); std::process::exit(1);
});}
