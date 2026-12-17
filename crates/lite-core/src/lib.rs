//! X1Browser 平台无关核心：收藏/设置/URL/路径/缓存/浏览器标识。
//! 存储格式与加密（XOR+base64 防扫描，非密码学强度）与 Linux 版完全一致。
//!
//! 读/改数据目录环境变量（HOME；Windows 是 APPDATA / LOCALAPPDATA）的测试经
//! `paths::test_support` 串行并在结束时恢复原值，直接 `cargo test` 即可，无需额外参数。

pub mod adblock;
pub mod automation;
pub mod bookmarks;
pub mod cache;
pub mod crypto;
pub mod download;
pub mod drawer_resize;
pub mod history;
pub mod history_view;
pub mod icons;
pub mod paths;
pub mod prefs;
pub mod scripts;
pub mod secure;
pub mod session;
pub mod site_list;
pub mod sqlite;
pub mod tab_layout;
pub mod tab_sleep;
pub mod ua;
pub mod whitelist;
pub mod url;