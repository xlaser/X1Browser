//! 混淆层（XOR 流 + base64，防扫描非防逆向）——迁自原 bookmarks.rs，算法与密钥不变。
//!
//! 加密说明：目的是防"明文扫描工具"直接 grep 出网址（用户隐私需求），
//! **不是密码学强度**——key 编译在二进制里，取证分析可解。

/// 固定混淆密钥（编译进二进制；防 grep 不防逆向）
const OBF_KEY: &[u8] = &[
    0x4c, 0x69, 0x74, 0x65, 0x42, 0x72, 0x6f, 0x77, 0x73, 0x65, 0x72, 0x2d,
    0x6b, 0x65, 0x79, 0x2d, 0x76, 0x31, 0x2d, 0x6b, 0x79, 0x6c, 0x69, 0x6e,
    0x2d, 0x61, 0x72, 0x6d, 0x36, 0x34, 0x2d, 0x7a,
];

pub(crate) fn xor_stream(data: &[u8]) -> Vec<u8> {
    data.iter()
        .enumerate()
        .map(|(i, b)| b ^ OBF_KEY[i % OBF_KEY.len()])
        .collect()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn b64_encode(data: &[u8]) -> String {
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

pub(crate) fn b64_decode(s: &str) -> Option<Vec<u8>> {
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

/// settings.ini 加密（同 OBF_KEY 流）
pub fn encrypt_ini(plain: &str) -> String {
    b64_encode(&xor_stream(plain.as_bytes()))
}

/// settings.ini 解密
pub fn decrypt_ini(body: &str) -> Option<String> {
    b64_decode(body).map(|d| xor_stream(&d)).and_then(|d| String::from_utf8(d).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_roundtrip() {
        let plain = "homepage=https://example.com/\nsearch_engine=bing\n";
        let enc = encrypt_ini(plain);
        assert_ne!(enc, plain);
        assert_eq!(decrypt_ini(&enc).as_deref(), Some(plain));
    }

    #[test]
    fn decrypt_garbage_returns_none() {
        // 非法 base64 → None
        assert!(decrypt_ini("!!!not-base64!!!").is_none());
    }
}