//! 凭证原语：服务端 token 生成、sha256 哈希与恒时比较（明文永不落库；
//! 静态表比较与签名比较共用恒时纪律）。

/// 服务端生成用户 token：32 字节 CSPRNG → 64 位 hex（随机源与项目
/// 既有 ULID 同栈——rand 0.9）。与 bootstrap token 撞值理论不可达
/// （2^256），不特殊处理。
pub fn generate_user_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `sha256(token)` hex（小写 64 位）——users 表 `token_hash` 的存/查统一
/// 形态（创建/重置存 hash，认证对呈递 token 现算查表）。
pub fn sha256_hex(token: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(token.as_bytes());
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// 恒时字节串相等比较：长度差折叠进累加器（密码学惯例——长度不视作秘密，
/// 内容比较恒时），随后按 `max(len)` 逐字节 XOR 累加，短侧零填充，
/// **无提前退出**；累加器为 0 即相等。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut acc = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = u16::from(a.get(i).copied().unwrap_or(0));
        let y = u16::from(b.get(i).copied().unwrap_or(0));
        acc |= (x ^ y) as usize;
    }
    acc == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 恒时比较：功能面（等值/等长错串/不等长/前缀/空串） ----

    #[test]
    fn constant_time_eq_matrix() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        // 等长错串：单字节差异也被累加器捕获
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"sekret-token-m8", b"sekret-token-m9"));
        // 不等长：长度差折叠进累加器（前缀串不算相等）
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"abcd", b"abc"));
        assert!(!constant_time_eq(b"", b"a"));
        // 差异在超出短串长度之外（零填充侧）
        assert!(!constant_time_eq(b"ab", b"ab\x00"));
    }

    // ---- 凭证原语 ----

    /// token 生成：64 位 hex、逐次不同（32 字节 CSPRNG）；sha256_hex：
    /// 64 位小写 hex（与 openssl 对拍固定向量）。
    #[test]
    fn token_generation_and_hash_shapes() {
        let t1 = generate_user_token();
        let t2 = generate_user_token();
        assert_eq!(t1.len(), 64, "32 字节 hex = 64 字符：{t1}");
        assert!(
            t1.bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
            "hex 小写字母数字：{t1}"
        );
        assert_ne!(t1, t2, "逐次生成必须不同（CSPRNG）");
        // sha256 固定向量（与 `echo -n abc | sha256sum` 对拍）
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha256_hex("").len(), 64);
        assert_eq!(
            sha256_hex("abc"),
            sha256_hex("abc"),
            "同输入同 hash（等值查表的前提）"
        );
    }
}
