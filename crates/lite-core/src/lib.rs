//! X1Browser 平台无关核心：收藏/设置/URL/路径/缓存。
//! 存储格式与加密（XOR+base64 防扫描，非密码学强度）与 Linux 版完全一致。

pub mod crypto;