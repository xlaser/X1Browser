//! 字段级加密（AES-256-CBC + HMAC-SHA256，encrypt-then-MAC）。
//!
//! 数据库里只存密文：即便有人用工具扫描磁盘（grep / 字符串扫描 / SQLite 浏览器），
//! 也看不到网址和标题。
//!
//! 密钥策略（2026-12-05）：
//! - **数据密钥随机生成**（不是编译进程序的固定值），并做一次混淆；
//! - 落盘前再用「本机硬件 UUID 派生密钥」加密包装，存到隐藏文件 `.lite-state`；
//! - 因此密钥文件拷到其它机器无法解密（硬件 UUID 不同），仅限本机可用；
//! - 旧版明文 `history.key` / 早期 XOR 混淆格式会自动迁移，历史仍可解密。
//!
//! 目标是防磁盘扫描/取证工具直接读出历史，不追求抗逆向：应用本身能解，拆包
//! 分析算法的人也能解。更换主板（硬件 UUID 变化）或删除密钥后旧历史无法解密，
//! 这是预期行为。
//!
//! 格式：`LITE1` | IV(16B) | 密文 | HMAC-SHA256(32B)
//! HMAC 覆盖 magic+IV+密文，篡改会在解密前被发现。
//!
//! 原语取自系统库（见文末）：macOS 用 CommonCrypto，Windows 用 CNG；
//! 密钥文件格式与派生算法各平台完全一致。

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

#[cfg(target_os = "windows")]
fn host_uuid() -> Option<[u8; 16]> {
    // 与 macOS 的 gethostuuid 同性质：主板 UUID，换主板才变；
    // 个别机器固件里没写，退回系统安装时生成的 MachineGuid
    cng::smbios_uuid().or_else(cng::machine_guid)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn host_uuid() -> Option<[u8; 16]> {
    None
}

/// PBKDF2-HMAC-SHA256(口令, 盐, 轮数) → 32 字节；失败返回 false
#[cfg(target_os = "macos")]
fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8; KEY_LEN]) -> bool {
    use ffi::*;
    unsafe {
        CCKeyDerivationPBKDF(
            CC_PBKDF2,
            password.as_ptr() as *const _,
            password.len(),
            salt.as_ptr(),
            salt.len(),
            CC_PRF_SHA256,
            rounds,
            out.as_mut_ptr(),
            KEY_LEN,
        ) == CC_SUCCESS
    }
}

/// PBKDF2-HMAC-SHA256(APP_SECRET || 硬件 UUID, 每次安装随机盐)
/// UUID 只是输入之一：拿到 UUID 或盐都推不出包装密钥，还需要应用内置秘密。
fn derive_wrap_key_from(uuid: &[u8; 16], salt: &[u8; SALT_LEN]) -> Option<[u8; KEY_LEN]> {
    let mut password = Vec::with_capacity(KEY_LEN + 16);
    password.extend_from_slice(&APP_SECRET);
    password.extend_from_slice(uuid);
    let mut out = [0u8; KEY_LEN];
    pbkdf2_sha256(&password, salt, KDF_ROUNDS, &mut out).then_some(out)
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
    // 派生标签属于落盘格式（旧版密钥文件靠它解开），不能改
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

/// 读取密钥；不存在就生成。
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

#[cfg(not(target_os = "windows"))]
fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

#[cfg(target_os = "windows")]
fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    let status = unsafe {
        cng::BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            cng::BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status >= 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(status))
    }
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
    // 派生标签属于落盘格式（已加密的历史靠它校验/解密），不能改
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
    // CommonCrypto 成功时已剥 PKCS7（moved < 输入长）；坏补位时不剥（moved == 输入长）
    // 且不报错——后者手动校验补位，保证篡改密文必失败
    if !encrypt && moved == data.len() {
        let n = *out.last()? as usize;
        if n == 0 || n > 16 || out.len() < n || out[out.len() - n..].iter().any(|&b| b as usize != n) {
            return None;
        }
        out.truncate(out.len() - n);
    }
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

#[cfg(target_os = "windows")]
use cng::{aes_cbc, hmac_sha256, pbkdf2_sha256};

// 其他平台（当前 workspace 只编 macOS / Windows 壳）：保持可编译的弱兜底，
// 这里不用于发布产物；真正跨平台时应换成对应平台的 AES 实现。
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8; KEY_LEN]) -> bool {
    // 输出只有一个 HMAC 长（32 字节）：U1 = HMAC(口令, 盐 || 1)，之后 U_n = HMAC(口令, U_{n-1})，全部异或
    let mut input: Vec<u8> = salt.to_vec();
    input.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac_sha256(password, &input);
    *out = u;
    for _ in 1..rounds {
        u = hmac_sha256(password, &u);
        for (o, b) in out.iter_mut().zip(u) {
            *o ^= b;
        }
    }
    true
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn aes_cbc(_encrypt: bool, key: &[u8; KEY_LEN], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let stream: Vec<u8> = key
        .iter()
        .chain(iv.iter())
        .cycle()
        .take(data.len())
        .copied()
        .collect();
    Some(data.iter().zip(stream.iter()).map(|(b, k)| b ^ k).collect())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; TAG_LEN] {
    let mut out = [0u8; TAG_LEN];
    for (i, b) in data.iter().enumerate() {
        out[i % TAG_LEN] ^= b ^ key[i % key.len()];
    }
    out
}

// ============ CNG（Windows 自带 bcrypt.dll，不引入第三方 crate） ============

#[cfg(target_os = "windows")]
mod cng {
    #![allow(non_snake_case)]

    use super::{IV_LEN, KEY_LEN, TAG_LEN};
    use std::ffi::c_void;
    use std::sync::OnceLock;

    pub type Handle = *mut c_void;
    /// NTSTATUS：负值即失败（注册表函数返回 0 才是成功，另行判断）
    type Status = i32;

    pub const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x0000_0008;
    /// PKCS7 补位
    pub const BCRYPT_BLOCK_PADDING: u32 = 0x0000_0001;
    pub const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

    /// 字符串字面量 → 以 0 结尾的 UTF-16 数组
    macro_rules! wide {
        ($s:literal) => {{
            const BYTES: &[u8] = concat!($s, "\0").as_bytes();
            let mut out = [0u16; BYTES.len()];
            let mut i = 0;
            while i < BYTES.len() {
                out[i] = BYTES[i] as u16;
                i += 1;
            }
            out
        }};
    }

    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptOpenAlgorithmProvider(
            phAlgorithm: *mut Handle,
            pszAlgId: *const u16,
            pszImplementation: *const u16,
            dwFlags: u32,
        ) -> Status;
        fn BCryptSetProperty(
            hObject: Handle,
            pszProperty: *const u16,
            pbInput: *mut u8,
            cbInput: u32,
            dwFlags: u32,
        ) -> Status;
        fn BCryptGenerateSymmetricKey(
            hAlgorithm: Handle,
            phKey: *mut Handle,
            pbKeyObject: *mut c_void,
            cbKeyObject: u32,
            pbSecret: *mut u8,
            cbSecret: u32,
            dwFlags: u32,
        ) -> Status;
        fn BCryptDestroyKey(hKey: Handle) -> Status;
        fn BCryptCloseAlgorithmProvider(hAlgorithm: Handle, dwFlags: u32) -> Status;
        fn BCryptEncrypt(
            hKey: Handle,
            pbInput: *const u8,
            cbInput: u32,
            pPaddingInfo: *mut c_void,
            pbIV: *mut u8,
            cbIV: u32,
            pbOutput: *mut u8,
            cbOutput: u32,
            pcbResult: *mut u32,
            dwFlags: u32,
        ) -> Status;
        fn BCryptDecrypt(
            hKey: Handle,
            pbInput: *const u8,
            cbInput: u32,
            pPaddingInfo: *mut c_void,
            pbIV: *mut u8,
            cbIV: u32,
            pbOutput: *mut u8,
            cbOutput: u32,
            pcbResult: *mut u32,
            dwFlags: u32,
        ) -> Status;
        fn BCryptHash(
            hAlgorithm: Handle,
            pbSecret: *mut u8,
            cbSecret: u32,
            pbInput: *const u8,
            cbInput: u32,
            pbOutput: *mut u8,
            cbOutput: u32,
        ) -> Status;
        pub(super) fn BCryptGenRandom(
            hAlgorithm: Handle,
            pbBuffer: *mut u8,
            cbBuffer: u32,
            dwFlags: u32,
        ) -> Status;
        fn BCryptDeriveKeyPBKDF2(
            hPrf: Handle,
            pbPassword: *const u8,
            cbPassword: u32,
            pbSalt: *const u8,
            cbSalt: u32,
            cIterations: u64,
            pbDerivedKey: *mut u8,
            cbDerivedKey: u32,
            dwFlags: u32,
        ) -> Status;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemFirmwareTable(
            firmware_table_provider_signature: u32,
            firmware_table_id: u32,
            firmware_table_buffer: *mut c_void,
            buffer_size: u32,
        ) -> u32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: Handle,
            lpSubKey: *const u16,
            lpValue: *const u16,
            dwFlags: u32,
            pdwType: *mut u32,
            pvData: *mut c_void,
            pcbData: *mut u32,
        ) -> Status;
    }

    /// AES-CBC 的算法提供者：进程内只开一次（句柄存成 usize 才能放进 static）。
    /// CBC 是 CNG 里 AES 的默认链模式；显式设置不一定成功（实测 Win11 21H2 拒收文档里的
    /// 简写 "CBC"、只认全名 "ChainingModeCBC"），所以两种写法都试、不看成败，
    /// 最后用标准向量自检：结果对不上就当不可用——宁可历史/图标功能停用，也不能用错模式加密。
    fn aes_alg() -> Option<Handle> {
        static ALG: OnceLock<Option<usize>> = OnceLock::new();
        ALG.get_or_init(|| {
            let mut alg: Handle = std::ptr::null_mut();
            if unsafe {
                BCryptOpenAlgorithmProvider(&mut alg, wide!("AES").as_ptr(), std::ptr::null(), 0)
            } < 0
            {
                return None;
            }
            let short = wide!("CBC");
            let full = wide!("ChainingModeCBC");
            let property = wide!("ChainingMode");
            for mode in [&short[..], &full[..]] {
                unsafe {
                    BCryptSetProperty(
                        alg,
                        property.as_ptr(),
                        mode.as_ptr() as *mut u8,
                        std::mem::size_of_val(mode) as u32,
                        0,
                    );
                }
            }
            if !self_test(alg) {
                unsafe { BCryptCloseAlgorithmProvider(alg, 0) };
                return None;
            }
            Some(alg as usize)
        })
        .map(|h| h as Handle)
    }

    /// 用 NIST SP 800-38A F.2.5（CBC-AES256）的第一块确认提供者确实在 CBC + PKCS7 下工作
    fn self_test(alg: Handle) -> bool {
        const KEY: [u8; KEY_LEN] = [
            0x60, 0x3d, 0xeb, 0x10, 0x15, 0xca, 0x71, 0xbe, 0x2b, 0x73, 0xae, 0xf0, 0x85, 0x7d,
            0x77, 0x81, 0x1f, 0x35, 0x2c, 0x07, 0x3b, 0x61, 0x08, 0xd7, 0x2d, 0x98, 0x10, 0xa3,
            0x09, 0x14, 0xdf, 0xf4,
        ];
        const IV: [u8; IV_LEN] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f];
        const PLAIN: [u8; 16] = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        const CIPHER: [u8; 16] = [
            0xf5, 0x8c, 0x4c, 0x04, 0xd6, 0xe5, 0xf1, 0xba, 0x77, 0x9e, 0xab, 0xfb, 0x5f, 0x7b,
            0xfb, 0xd6,
        ];
        let Some(key) = generate_key(alg, &KEY) else { return false };
        // 16 字节明文后面跟一整块 PKCS7 补位，所以密文是 32 字节；解密要能原样还原
        let ok = crypt(key, true, &IV, &PLAIN).is_some_and(|out| {
            out.len() == 32
                && out[..16] == CIPHER
                && crypt(key, false, &IV, &out).as_deref() == Some(&PLAIN[..])
        });
        unsafe { BCryptDestroyKey(key) };
        ok
    }

    fn generate_key(alg: Handle, key: &[u8; KEY_LEN]) -> Option<Handle> {
        let mut key_handle: Handle = std::ptr::null_mut();
        // 密钥对象由 CNG 自己分配（pbKeyObject 传空）
        if unsafe {
            BCryptGenerateSymmetricKey(
                alg,
                &mut key_handle,
                std::ptr::null_mut(),
                0,
                key.as_ptr() as *mut u8,
                KEY_LEN as u32,
                0,
            )
        } < 0
        {
            return None;
        }
        Some(key_handle)
    }

    /// 一把已生成的密钥下加/解密；IV 传副本，CBC 会就地推进它
    fn crypt(key_handle: Handle, encrypt: bool, iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
        let len = u32::try_from(data.len()).ok()?;
        let mut chain = [0u8; IV_LEN];
        chain.copy_from_slice(iv);
        let run: unsafe extern "system" fn(
            Handle,
            *const u8,
            u32,
            *mut c_void,
            *mut u8,
            u32,
            *mut u8,
            u32,
            *mut u32,
            u32,
        ) -> Status = if encrypt { BCryptEncrypt } else { BCryptDecrypt };
        let mut moved = 0u32;
        // 第一遍只问需要多少输出空间（PKCS7 补位后密文多出一块；解密时含要去掉的补位）
        if unsafe {
            run(
                key_handle,
                data.as_ptr(),
                len,
                std::ptr::null_mut(),
                chain.as_mut_ptr(),
                IV_LEN as u32,
                std::ptr::null_mut(),
                0,
                &mut moved,
                BCRYPT_BLOCK_PADDING,
            )
        } < 0
        {
            return None;
        }
        let mut buf = vec![0u8; moved as usize];
        if unsafe {
            run(
                key_handle,
                data.as_ptr(),
                len,
                std::ptr::null_mut(),
                chain.as_mut_ptr(),
                IV_LEN as u32,
                buf.as_mut_ptr(),
                moved,
                &mut moved,
                BCRYPT_BLOCK_PADDING,
            )
        } < 0
        {
            return None;
        }
        buf.truncate(moved as usize);
        Some(buf)
    }

    pub(super) fn aes_cbc(encrypt: bool, key: &[u8; KEY_LEN], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
        let key_handle = generate_key(aes_alg()?, key)?;
        let out = crypt(key_handle, encrypt, iv, data);
        unsafe { BCryptDestroyKey(key_handle) };
        out
    }

    /// HMAC-SHA256 的算法提供者（带 HMAC 标志）；PBKDF2 的 PRF 也用它
    fn hmac_alg() -> Option<Handle> {
        static ALG: OnceLock<Option<usize>> = OnceLock::new();
        ALG.get_or_init(|| {
            let mut alg: Handle = std::ptr::null_mut();
            if unsafe {
                BCryptOpenAlgorithmProvider(
                    &mut alg,
                    wide!("SHA256").as_ptr(),
                    std::ptr::null(),
                    BCRYPT_ALG_HANDLE_HMAC_FLAG,
                )
            } < 0
            {
                return None;
            }
            Some(alg as usize)
        })
        .map(|h| h as Handle)
    }

    pub(super) fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; TAG_LEN] {
        let mut out = [0u8; TAG_LEN];
        let Some(alg) = hmac_alg() else { return out };
        // 长度超出 u32 的情况这里不会出现；真出现了宁可算出全零（解密校验不过）也不能截断着算
        if key.len() > u32::MAX as usize || data.len() > u32::MAX as usize {
            return out;
        }
        if unsafe {
            BCryptHash(
                alg,
                key.as_ptr() as *mut u8,
                key.len() as u32,
                data.as_ptr(),
                data.len() as u32,
                out.as_mut_ptr(),
                TAG_LEN as u32,
            )
        } < 0
        {
            out = [0u8; TAG_LEN];
        }
        out
    }

    pub(super) fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8; KEY_LEN]) -> bool {
        let Some(alg) = hmac_alg() else { return false };
        let (Ok(password_len), Ok(salt_len)) =
            (u32::try_from(password.len()), u32::try_from(salt.len()))
        else {
            return false;
        };
        unsafe {
            BCryptDeriveKeyPBKDF2(
                alg,
                password.as_ptr(),
                password_len,
                salt.as_ptr(),
                salt_len,
                u64::from(rounds),
                out.as_mut_ptr(),
                KEY_LEN as u32,
                0,
            ) >= 0
        }
    }

    /// 主板 UUID：SMBIOS「系统信息」（类型 1）结构里偏移 8 起的 16 字节。
    /// 固件里没写时是全 0 或全 FF，当作没有。
    pub(super) fn smbios_uuid() -> Option<[u8; 16]> {
        /// GetSystemFirmwareTable 的 'RSMB' 提供者（原始 SMBIOS 表）
        const RSMB: u32 = 0x5253_4d42;
        let needed = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let got = unsafe { GetSystemFirmwareTable(RSMB, 0, buf.as_mut_ptr().cast(), needed) };
        if got == 0 {
            return None;
        }
        buf.truncate(got as usize);
        // 结构逐个相连：类型(1) 长度(1) 句柄(2)，之后是字符串组，以连续两个 0 结束；类型 127 是结束标记
        let mut i = 0;
        while i + 4 <= buf.len() {
            let (kind, len) = (buf[i], buf[i + 1] as usize);
            if len < 4 || kind == 0x7f {
                break;
            }
            if kind == 0x01 && i + 0x18 <= buf.len() {
                let mut uuid = [0u8; 16];
                uuid.copy_from_slice(&buf[i + 8..i + 24]);
                let unset = uuid.iter().all(|b| *b == 0x00) || uuid.iter().all(|b| *b == 0xff);
                return (!unset).then_some(uuid);
            }
            let mut end = i + len;
            while end + 1 < buf.len() && !(buf[end] == 0 && buf[end + 1] == 0) {
                end += 1;
            }
            i = end + 2;
        }
        None
    }

    /// HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid：系统安装时生成；没有返回 None
    pub(super) fn machine_guid() -> Option<[u8; 16]> {
        /// 预定义的 HKEY_LOCAL_MACHINE
        const HKEY_LOCAL_MACHINE: Handle = 0x8000_0002_usize as Handle;
        /// RRF_RT_REG_SZ：只接受字符串值
        const RRF_RT_REG_SZ: u32 = 0x0000_0002;

        let mut buf = [0u16; 128];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide!(r"SOFTWARE\Microsoft\Cryptography").as_ptr(),
                wide!("MachineGuid").as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if status != 0 {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..len as usize / 2]);
        // 形如 03082211-1234-5678-9abc-def012345678：去掉连字符后是 32 个十六进制位
        let hex: String = text.trim().chars().filter(|c| *c != '-').collect();
        let bytes: Option<Vec<u8>> = (0..16)
            .map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok())
            .collect();
        let bytes = bytes?;
        (bytes.len() == 16).then(|| bytes.try_into().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap())
            .collect()
    }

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

        // 旧 XOR 格式 → 迁移成本机绑定包装格式，且数据密钥不变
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

    /// 各平台的系统库必须算出同样的结果：密钥文件和历史库才不会因为换了平台就对不上
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn primitives_match_standard_vectors() {
        // HMAC-SHA256：RFC 4231 测试用例 2
        assert_eq!(
            hmac_sha256(b"Jefe", b"what do ya want for nothing?").to_vec(),
            unhex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
        );
        // AES-256-CBC：NIST SP 800-38A F.2.5 的第一块（这里的实现带 PKCS7，16 字节明文后面跟一整块补位）
        let key: [u8; KEY_LEN] =
            unhex("603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4")
                .try_into()
                .unwrap();
        let iv = unhex("000102030405060708090a0b0c0d0e0f");
        let plain = unhex("6bc1bee22e409f96e93d7e117393172a");
        let enc = aes_cbc(true, &key, &iv, &plain).unwrap();
        assert_eq!(enc.len(), 32);
        assert_eq!(enc[..16], unhex("f58c4c04d6e5f1ba779eabfb5f7bfbd6")[..]);
        assert_eq!(aes_cbc(false, &key, &iv, &enc).unwrap(), plain);
        // 多块、非 16 字节对齐的明文也要能原样解回
        let long: Vec<u8> = (0..77u8).collect();
        let enc = aes_cbc(true, &key, &iv, &long).unwrap();
        assert_eq!(enc.len(), 80);
        assert_eq!(aes_cbc(false, &key, &iv, &enc).unwrap(), long);
        // 篡改密文（补位被破坏）解密必须失败
        let mut bad = enc.clone();
        bad[79] ^= 0x80;
        assert!(aes_cbc(false, &key, &iv, &bad).is_none());
        // PBKDF2-HMAC-SHA256：口令 password、盐 salt、1 轮
        let mut out = [0u8; KEY_LEN];
        assert!(pbkdf2_sha256(b"password", b"salt", 1, &mut out));
        assert_eq!(
            out.to_vec(),
            unhex("120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_machine_id_is_stable() {
        // 这台开发机上应能拿到；拿不到（极端环境）至少不能两次给出不同结果
        let a = host_uuid();
        assert_eq!(a, host_uuid());
    }
}
