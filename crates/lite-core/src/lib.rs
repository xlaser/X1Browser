//! X1Browser 平台无关核心：收藏/设置/URL/路径/缓存。
//! 存储格式与加密（XOR+base64 防扫描，非密码学强度）与 Linux 版完全一致。
//!
//! 注意：部分测试用临时 HOME 隔离数据，进程级副作用——
//! 验证请用 `cargo test -p lite-core -- --test-threads=1`。

pub mod bookmarks;
pub mod cache;
pub mod crypto;
pub mod paths;
pub mod prefs;
pub mod url;