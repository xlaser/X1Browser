//! 字段级加密（AES-256-CBC + HMAC-SHA256，encrypt-then-MAC）。
//!
//! 数据库里只存密文：即便有人用工具扫描磁盘（grep / 字符串扫描 / SQLite 浏览器），
//! 也看不到网址和标题。
//!
//! 密钥策略（2026-12-05）：
//! - **数据密钥随机生成**（不是编译进程序的固定值），并做一次混淆；
//! - 落盘前再用「本机硬件 UUID 派生密钥」加密包装，存到隐藏文件 `.lite-state`；
//! - 因此密钥文件拷到其它机器无法解密（gethostuuid 不同），仅限本机可用；
//! - 旧版明文 `history.key` / 早期 XOR 混淆格式会自动迁移，历史仍可解密。
//!
//! 目标是防磁盘扫描/取证工具直接读出历史，不追求抗逆向：应用本身能解，拆包
//! 分析算法的人也能解。更换主板（硬件 UUID 变化）或删除密钥后旧历史无法解密，
//! 这是预期行为。
//!
//! 格式：`LITE1` | IV(16B) | 密文 | HMAC-SHA256(32B)
//! HMAC 覆盖 magic+IV+密文，篡改会在解密前被发现。

use std::path::PathBuf;

const MAGIC: &[u8; 5] = b"LITE1";
const IV_LEN: usize = 16;
const TAG_LEN: usize = 32;
const KEY_LEN: usize = 32;

/// 混淆掩码（编译进二进制；只防直接读取，不防逆向）
const STORE_MASK: [u8; KEY_LEN] = [
    0x9e, 0x37, 0x79, 0xb9, 0x7f, 0x4a, 0x7c, 0x15, 0x8e, 0x4f, 0x9a, 0x2c, 0x53, 0xd1, 0x6b,
    0x8a, 0x2f, 0x11, 0xc7, 0x43, 0xa5, 0x60, 0x8d, 0x1e, 0x77, 0x3b, 0x92, 0xee, 0x05, 0xb6,
    0x4c, 0xd9,
];

#[derive(Clone, Copy)]
pub struct Key([u8; KEY_LEN]);

/// 本机绑定的密钥文件（隐藏文件名；内容是加密包装后的数据密钥）
pub fn key_path() -> PathBuf {
    crate::paths::config_dir().join(".lite-state")
}

fn legacy_key_path() -> PathBuf {
    crate::paths::config_dir().join("history.key")
}

fn scramble(data: &[u8; KEY_LEN]) -> [u8; KEY_LEN] {
    let mut out = [0u8; KEY_LEN];
    for i in 0..KEY_LEN {
        out[i] = data[i] ^ STORE_MASK[i];
    }
    out
}

const KEY_MAGIC: &[u8; 5] = b"LITK1";
const SALT_LEN: usize = 16;
/// PBKDF2 迭代次数（只在首次启动/换盐时算一次，之后进程内缓存）
const KDF_ROUNDS: u32 = 100_000;

/// 应用内置秘密（编译进二进制；和 STORE_MASK 不同，单独用于 KDF）
const APP_SECRET: [u8; KEY_LEN] = [
    0x4d, 0x8a, 0xf1, 0x2e, 0x77, 0x19, 0xc4, 0x63, 0x0b, 0x95, 0x3d, 0xe8, 0x51, 0xac, 0x26,
    0x7f, 0x14, 0xbe, 0x68, 0xd2, 0x39, 0x85, 0x0a, 0xf7, 0x1c, 0x6e, 0xb3, 0x40, 0x9a, 0x27,
    0xcb, 0x58,
];

#[cfg(target_os = "macos")]
fn host_uuid() -> Option<[u8; 16]> {
    unsafe {
        let mut uuid = [0u8; 16];
        let ts = libc::timespec {
            tv_sec: 5,
            tv_nsec: 0,
        };
        let r = libc::gethostuuid(uuid.as_mut_ptr(), &ts);
        (r == 0).then_some(uuid)
    }
}

#[cfg(not(target_os = "macos"))]
fn host_uuid() -> Option<[u8; 16]> {
    None
}

/// PBKDF2-HMAC-SHA256(APP_SECRET || 硬件 UUID, 每次安装随机盐)
/// UUID 只是输入之一：拿到 UUID 或盐都推不出包装密钥，还需要应用内置秘密。
fn derive_wrap_key_from(uuid: &[u8; 16], salt: &[u8; SALT_LEN]) -> Option<[u8; KEY_LEN]> {
    let mut password = Vec::with_capacity(KEY_LEN + 16);
    password.extend_from_slice(&APP_SECRET);
    password.extend_from_slice(uuid);
    let mut out = [0u8; KEY_LEN];
    let rc = unsafe {
        ffi::CCKeyDerivationPBKDF(
            ffi::CC_PBKDF2,
            password.as_ptr() as *const _,
            password.len(),
            salt.as_ptr(),
            SALT_LEN,
            ffi::CC_PRF_SHA256,
            KDF_ROUNDS,
            out.as_mut_ptr(),
            KEY_LEN,
        )
    };
    (rc == 0).then_some(out)
}

fn wrap_with(uuid: &[u8; 16], salt: &[u8; SALT_LEN], key: &[u8; KEY_LEN]) -> Option<Vec<u8>> {
    let secret = derive_wrap_key_from(uuid, salt)?;
    let cipher = Key(secret).encrypt(&scramble(key));
    let mut out = Vec::with_capacity(KEY_MAGIC.len() + SALT_LEN + cipher.len());
    out.extend_from_slice(KEY_MAGIC);
    out.extend_from_slice(salt);
    out.extend_from_slice(&cipher);
    Some(out)
}

fn unwrap_with(uuid: &[u8; 16], blob: &[u8]) -> Option<[u8; KEY_LEN]> {
    if blob.len() < KEY_MAGIC.len() + SALT_LEN + 16 + TAG_LEN {
        return None;
    }
    if &blob[..KEY_MAGIC.len()] != KEY_MAGIC {
        return None;
    }
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&blob[KEY_MAGIC.len()..KEY_MAGIC.len() + SALT_LEN]);
    let secret = derive_wrap_key_from(uuid, &salt)?;
    let plain = Key(secret).decrypt(&blob[KEY_MAGIC.len() + SALT_LEN..])?;
    if plain.len() != KEY_LEN {
        return None;
    }
    let mut stored = [0u8; KEY_LEN];
    stored.copy_from_slice(&plain);
    Some(scramble(&stored))
}

/// 上一版格式：HMAC-256(UUID, 固定串) 作为包装密钥（没有盐/KDF），仅用于迁移
fn unwrap_legacy_wrapped(blob: &[u8]) -> Option<[u8; KEY_LEN]> {
    let uuid = host_uuid()?;
    let secret = hmac_sha256(&uuid, b"litebrowser-history-machine-key-v1");
    let plain = Key(secret).decrypt(blob)?;
    if plain.len() != KEY_LEN {
        return None;
    }
    let mut stored = [0u8; KEY_LEN];
    stored.copy_from_slice(&plain);
    Some(scramble(&stored))
}

fn write_key(path: &std::path::Path, key: &[u8; KEY_LEN]) -> std::io::Result<()> {
    let mut salt = [0u8; SALT_LEN];
    random_bytes(&mut salt)?;
    let data = match host_uuid().and_then(|u| wrap_with(&u, &salt, key)) {
        Some(blob) => blob,
        // 取不到硬件 UUID：退回 XOR 混淆，至少不是明文密钥
        None => scramble(key).to_vec(),
    };
    std::fs::write(path, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

thread_local! {
    /// 进程内缓存：Cookie 每次写盘都会取密钥，不能每次都跑 PBKDF2
    static KEY_CACHE: std::cell::RefCell<Option<(PathBuf, Key)>> =
        const { std::cell::RefCell::new(None) };
}

/// 读取密钥；不存在就生成（/dev/urandom，0600）。
/// 兼容旧版明文 `history.key`、早期 XOR 格式和上一版本机包装格式，自动迁移。
pub fn load_or_create_key() -> std::io::Result<Key> {
    let path = key_path();
    if let Some((cached_path, key)) = KEY_CACHE.with(|c| c.borrow().clone()) {
        if cached_path == path {
            return Ok(key);
        }
    }
    let key = load_or_create_key_uncached(&path)?;
    KEY_CACHE.with(|c| *c.borrow_mut() = Some((path, key)));
    Ok(key)
}

fn load_or_create_key_uncached(path: &std::path::Path) -> std::io::Result<Key> {
    if let Ok(bytes) = std::fs::read(path) {
        if &bytes[..KEY_MAGIC.len().min(bytes.len())] == KEY_MAGIC {
            let uuid = host_uuid().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "无法读取本机硬件 UUID，历史密钥不可用",
                )
            })?;
            if let Some(key) = unwrap_with(&uuid, &bytes) {
                return Ok(Key(key));
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "历史密钥无法在本机解密（可能来自其它机器或已损坏）",
            ));
        }
        // 早期格式：32 字节 XOR 混淆
        if bytes.len() == KEY_LEN {
            let mut stored = [0u8; KEY_LEN];
            stored.copy_from_slice(&bytes);
            let key = scramble(&stored);
            write_key(path, &key)?;
            return Ok(Key(key));
        }
        // 上一版：无盐的 HMAC(UUID) 包装
        if let Some(key) = unwrap_legacy_wrapped(&bytes) {
            write_key(path, &key)?;
            return Ok(Key(key));
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "历史密钥无法在本机解密（可能来自其它机器或已损坏）",
        ));
    }
    // 旧版：明文 32 字节密钥
    let legacy = legacy_key_path();
    if let Ok(bytes) = std::fs::read(&legacy) {
        if bytes.len() == KEY_LEN {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&bytes);
            write_key(path, &key)?;
            let _ = std::fs::remove_file(&legacy);
            return Ok(Key(key));
        }
    }
    let mut key = [0u8; KEY_LEN];
    random_bytes(&mut key)?;
    write_key(path, &key)?;
    Ok(Key(key))
}

fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

impl Key {
    /// 加密任意字节；每次随机 IV，同一明文每次结果不同
    pub fn encrypt(&self, plain: &[u8]) -> Vec<u8> {
        let mut iv = [0u8; IV_LEN];
        if random_bytes(&mut iv).is_err() {
            // 极端的系统错误：退化为确定性 IV 也比明文好，但正常不会走到
            for (i, b) in iv.iter_mut().enumerate() {
                *b = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
                    >> (i % 16 * 8)) as u8;
            }
        }
        let cipher = aes_cbc(true, &self.0, &iv, plain).unwrap_or_default();
        let mut out = Vec::with_capacity(MAGIC.len() + IV_LEN + cipher.len() + TAG_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&iv);
        out.extend_from_slice(&cipher);
        let tag = hmac_sha256(&derive_mac_key(&self.0), &out);
        out.extend_from_slice(&tag);
        out
    }

    /// 解密并校验 HMAC；任何不完整/被篡改的数据都返回 None
    pub fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        if data.len() < MAGIC.len() + IV_LEN + 16 + TAG_LEN {
            return None;
        }
        if &data[..MAGIC.len()] != MAGIC {
            return None;
        }
        let tag_start = data.len() - TAG_LEN;
        let expected = hmac_sha256(&derive_mac_key(&self.0), &data[..tag_start]);
        if !constant_time_eq(&expected, &data[tag_start..]) {
            return None;
        }
        let iv = &data[MAGIC.len()..MAGIC.len() + IV_LEN];
        let cipher = &data[MAGIC.len() + IV_LEN..tag_start];
        aes_cbc(false, &self.0, iv, cipher)
    }

    /// 派生子密钥：HMAC-SHA256(自身, purpose)。与原密钥、与其它用途的子密钥互不相同，
    /// 不用另外保存；同一网址用不同子密钥加密，密文也就对不上。
    pub fn derive(&self, purpose: &[u8]) -> Key {
        let mut out = [0u8; KEY_LEN];
        out.copy_from_slice(&hmac_sha256(&self.0, purpose));
        Key(out)
    }

    /// HMAC-SHA256(自身, data)：用作无法还原原文的盲索引（只能等值比较）
    pub fn mac(&self, data: &[u8]) -> [u8; KEY_LEN] {
        let mut out = [0u8; KEY_LEN];
        out.copy_from_slice(&hmac_sha256(&self.0, data));
        out
    }
}

fn derive_mac_key(key: &[u8; KEY_LEN]) -> [u8; KEY_LEN] {
    hmac_sha256(key, b"litebrowser-history-mac-v1")
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ============ CommonCrypto（macOS 自带，不引入第三方 crate） ============

#[cfg(target_os = "macos")]
mod ffi {
    use std::ffi::c_void;

    pub const CC_SUCCESS: i32 = 0;
    pub const CC_ENCRYPT: u32 = 0;
    pub const CC_DECRYPT: u32 = 1;
    pub const CC_ALGORITHM_AES: u32 = 0;
    pub const CC_OPTION_PKCS7: u32 = 0x0001;
    pub const CC_HMAC_SHA256: u32 = 2;
    pub const CC_PBKDF2: u32 = 2;
    pub const CC_PRF_SHA256: u32 = 3;

    extern "C" {
        pub fn CCCrypt(
            op: u32,
            alg: u32,
            options: u32,
            key: *const c_void,
            key_length: usize,
            iv: *const c_void,
            data_in: *const c_void,
            data_in_length: usize,
            data_out: *mut c_void,
            data_out_available: usize,
            data_out_moved: *mut usize,
        ) -> i32;
        pub fn CCKeyDerivationPBKDF(
            algorithm: u32,
            password: *const std::ffi::c_char,
            password_len: usize,
            salt: *const u8,
            salt_len: usize,
            prf: u32,
            rounds: u32,
            derived_key: *mut u8,
            derived_key_len: usize,
        ) -> i32;
        pub fn CCHmac(
            algorithm: u32,
            key: *const c_void,
            key_length: usize,
            data: *const c_void,
            data_length: usize,
            mac_out: *mut c_void,
        );
    }
}

#[cfg(target_os = "macos")]
fn aes_cbc(encrypt: bool, key: &[u8; KEY_LEN], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    use ffi::*;
    // PKCS7 会在末尾补 1..16 字节
    let out_len = (data.len() / 16 + 1) * 16;
    let mut out = vec![0u8; out_len];
    let mut moved = 0usize;
    let status = unsafe {
        CCCrypt(
            if encrypt { CC_ENCRYPT } else { CC_DECRYPT },
            CC_ALGORITHM_AES,
            CC_OPTION_PKCS7,
            key.as_ptr() as *const _,
            KEY_LEN,
            iv.as_ptr() as *const _,
            if data.is_empty() { std::ptr::null() } else { data.as_ptr() as *const _ },
            data.len(),
            out.as_mut_ptr() as *mut _,
            out.len(),
            &mut moved,
        )
    };
    if status != CC_SUCCESS {
        return None;
    }
    out.truncate(moved);
    Some(out)
}

#[cfg(target_os = "macos")]
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; TAG_LEN] {
    let mut out = [0u8; TAG_LEN];
    unsafe {
        ffi::CCHmac(
            ffi::CC_HMAC_SHA256,
            key.as_ptr() as *const _,
            key.len(),
            if data.is_empty() { std::ptr::null() } else { data.as_ptr() as *const _ },
            data.len(),
            out.as_mut_ptr() as *mut _,
        );
    }
    out
}

// 非 macOS 平台（当前 workspace 只编 macOS 壳）：保持可编译的弱兜底，
// 这里不用于发布产物；真正跨平台时应换成对应平台的 AES 实现。
#[cfg(not(target_os = "macos"))]
fn aes_cbc(encrypt: bool, key: &[u8; KEY_LEN], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let stream: Vec<u8> = key
        .iter()
        .chain(iv.iter())
        .cycle()
        .take(data.len())
        .copied()
        .collect();
    Some(data.iter().zip(stream.iter()).map(|(b, k)| b ^ k).collect())
}

#[cfg(not(target_os = "macos"))]
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; TAG_LEN] {
    let mut out = [0u8; TAG_LEN];
    for (i, b) in data.iter().enumerate() {
        out[i % TAG_LEN] ^= b ^ key[i % key.len()];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_file_and_roundtrip() {
        let _home = crate::paths::test_support::TempHome::new("secure");
        let key = load_or_create_key().expect("key");
        let plain = b"https://example.com/secret?q=1";
        let enc = key.encrypt(plain);
        assert_ne!(&enc[..], &plain[..]);
        assert_eq!(key.decrypt(&enc).as_deref(), Some(&plain[..]));
        // 每次 IV 不同
        let enc2 = key.encrypt(plain);
        assert_ne!(enc, enc2);
        // 密钥文件权限 0600，且落盘内容不是原始 AES 密钥
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(key_path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let stored = std::fs::read(key_path()).unwrap();
        assert_ne!(&stored[..], &key.0[..]);
        if host_uuid().is_some() {
            assert!(stored.starts_with(KEY_MAGIC), "应为本机绑定包装格式");
        }
        // 重新加载得到同一把密钥（历史才能继续解密）
        let key2 = load_or_create_key().unwrap();
        assert_eq!(&key.0[..], &key2.0[..]);
        assert!(!legacy_key_path().exists());
    }

    #[test]
    fn derive_and_mac_are_domain_separated() {
        let key = Key([7u8; KEY_LEN]);
        let icons = key.derive(b"litebrowser-site-icons-v1");
        let index = key.derive(b"litebrowser-site-icons-index-v1");
        // 与原密钥、与别的用途都不同；同一用途可重复
        assert_ne!(icons.0, key.0);
        assert_ne!(index.0, key.0);
        assert_ne!(icons.0, index.0);
        assert_eq!(icons.0, key.derive(b"litebrowser-site-icons-v1").0);
        // 盲索引：32 字节、确定、随密钥与内容变化
        assert_eq!(index.mac(b"https://example.com"), index.mac(b"https://example.com"));
        assert_ne!(index.mac(b"https://example.com"), index.mac(b"https://example.org"));
        assert_ne!(index.mac(b"https://example.com"), icons.mac(b"https://example.com"));
    }

    #[test]
    fn wrapped_key_is_machine_bound_and_migrates_old_xor() {
        let _home = crate::paths::test_support::TempHome::new("secure-wrap");
        let Some(uuid) = host_uuid() else {
            return; // 极端环境取不到硬件 UUID，跳过
        };
        let salt = [0x11u8; SALT_LEN];
        let mut key = [0u8; KEY_LEN];
        key[0] = 7;
        let blob = wrap_with(&uuid, &salt, &key).unwrap();
        assert!(blob.starts_with(KEY_MAGIC));
        assert_eq!(unwrap_with(&uuid, &blob).as_ref(), Some(&key));
        // 换一台机器（UUID 不同）解不开
        let mut other = uuid;
        other[0] ^= 0xff;
        assert!(unwrap_with(&other, &blob).is_none());

        // 旧 XOR 格式 → 迁移成本机包装格式，且数据密钥不变
        std::fs::write(key_path(), scramble(&key)).unwrap();
        let loaded = load_or_create_key().unwrap();
        assert_eq!(&loaded.0[..], &key[..]);
        let stored = std::fs::read(key_path()).unwrap();
        assert!(stored.starts_with(KEY_MAGIC), "应迁移为本机绑定包装格式");
        assert_eq!(unwrap_with(&uuid, &stored).as_ref(), Some(&key));
    }

    #[test]
    fn legacy_hmac_wrapped_key_migrates() {
        let _home = crate::paths::test_support::TempHome::new("secure-legacy-wrap");
        let Some(uuid) = host_uuid() else { return };
        let secret = hmac_sha256(&uuid, b"litebrowser-history-machine-key-v1");
        let mut key = [0u8; KEY_LEN];
        key[0] = 0x5a;
        let blob = Key(secret).encrypt(&scramble(&key));
        std::fs::write(key_path(), blob).unwrap();
        let loaded = load_or_create_key().unwrap();
        assert_eq!(&loaded.0[..], &key[..]);
        let stored = std::fs::read(key_path()).unwrap();
        assert!(stored.starts_with(KEY_MAGIC), "应迁移到带盐/KDF 的新格式");
        assert_eq!(unwrap_with(&uuid, &stored).as_ref(), Some(&key));
    }

    #[test]
    fn legacy_plain_key_is_migrated() {
        let _home = crate::paths::test_support::TempHome::new("secure-migrate");
        // 模拟旧版：明文 history.key
        let mut raw = [0u8; KEY_LEN];
        raw[0] = 0x42;
        raw[31] = 0x99;
        let legacy = legacy_key_path();
        std::fs::write(&legacy, raw).unwrap();
        let key = load_or_create_key().unwrap();
        assert_eq!(&key.0[..], &raw[..]);
        assert!(!legacy.exists(), "旧文件应被删除");
        assert!(key_path().exists());
        // 新文件是混淆后的
        let stored = std::fs::read(key_path()).unwrap();
        assert_ne!(&stored[..], &raw[..]);
    }

    #[test]
    fn tampered_data_is_rejected() {
        let _home = crate::paths::test_support::TempHome::new("secure-tamper");
        let key = load_or_create_key().unwrap();
        let mut enc = key.encrypt(b"top secret url");
        let mid = enc.len() / 2;
        enc[mid] ^= 0x01;
        assert!(key.decrypt(&enc).is_none());
        enc.pop();
        assert!(key.decrypt(&enc).is_none());
    }
}
