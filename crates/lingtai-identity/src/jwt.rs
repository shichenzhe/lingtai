//! JWT HS256 验签原语（auth_mw 第五通道消费）与 HMAC-SHA256/base64url
//! 字节核心。签发面（sign_jwt）驻 serve 的 oauth AS——AS 端点组迁移时
//! 归位本 crate。

use sha2::Digest as _;

use crate::credentials::constant_time_eq;

/// base64url 解码（RFC 4648 §5 无 padding，fail-closed）：非法字符（含
/// 标准 base64 的 `+`/`/` 与 padding `=`，及任何字母表外字符）→ `None`；
/// 长度残 1 字符（%4==1，不可能来自任何字节组编码）→ `None`。残组的
/// 低位填充位（非 canonical 输入）不校验——只守字符集与长度两道硬界。
/// 消费面：JWT 验签（本模块）与 oauth authorize 的 code_challenge
/// 字符集校验（serve 反向引）。
pub fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    // %4==1 无合法来源：3 字节→4 字符、2→3、1→2、0→0，残数只可能是
    // 0/2/3
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4 + 2);
    // 6bit 流式拼装：攒满 8bit 出一字节，尾部不足 8bit 的填充位丢弃
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &c in s.as_bytes() {
        let v = match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'-' => 62,
            b'_' => 63,
            // 字母表外（含 + / =）即拒
            _ => return None,
        };
        buffer = (buffer << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

/// HMAC-SHA256 字节核心（手写：ipad/opad 两轮 SHA-256，块长 64——SHA-2
/// 家族标准构造；RFC 4231 测试向量在 serve webhook 模块锁定。不引 hmac
/// crate）。字节核心是 JWT HS256 验签（本 crate）与 webhook 签名（serve
/// 反向引）的单一构造权威。
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    // 密钥长于块（64B）先压缩；短于块右填零
    let key_block: [u8; 64] = if key.len() > 64 {
        let digested = sha2::Sha256::digest(key);
        let mut b = [0u8; 64];
        b[..32].copy_from_slice(&digested);
        b
    } else {
        let mut b = [0u8; 64];
        b[..key.len()].copy_from_slice(key);
        b
    };
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = sha2::Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = sha2::Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    outer.finalize().into()
}

/// 验签 JWT（HS256，fail-closed 逐步收紧）：
/// 1. `split('.')` 恰三段，否则 `None`；
/// 2. 各段 b64url 解码 + header/claims UTF-8 解 JSON（任一失败 → `None`）；
/// 3. header.alg == "HS256" 否则 `None`——**算法白名单**（防 `none`/
///    算法混淆攻击：验签方绝不接受 header 自述的其它算法）；
/// 4. 对 wire 字节重算 HMAC，与签名段恒时比较（长度差折叠进累加器 +
///    逐字节 XOR 累积，无提前退出）；
/// 5. claims.exp（u64）> now_secs 否则 `None`（严格大于，等于即过期）；
///    exp 缺失/非 u64 → `None`（fail-closed：无期限的 token 不放行）；
/// 6. 全过 → `Some(claims)`。
///
/// 生产消费：auth_mw 第五通道（Bearer 三段 heuristic 命中后验签注入
/// 身份）。
pub fn verify_jwt(token: &str, key: &[u8], now_secs: u64) -> Option<serde_json::Value> {
    // 1. 恰三段
    let mut parts = token.split('.');
    let header_b64 = parts.next()?;
    let claims_b64 = parts.next()?;
    let sig_b64 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    // 2. 解码 + 解 JSON（from_slice 内含 UTF-8 校验）
    let header: serde_json::Value = serde_json::from_slice(&b64url_decode(header_b64)?).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&b64url_decode(claims_b64)?).ok()?;
    let sig = b64url_decode(sig_b64)?;
    // 3. 算法白名单
    if header.get("alg")?.as_str()? != "HS256" {
        return None;
    }
    // 4. 恒时 MAC 比较（signing_input 用 token 的 wire 段原样，不重组）
    let signing_input = format!("{header_b64}.{claims_b64}");
    let expect = hmac_sha256(key, signing_input.as_bytes());
    if !constant_time_eq(&sig, &expect) {
        return None;
    }
    // 5. exp 严格大于当前时刻（缺失/非 u64 fail-closed）
    let exp = claims.get("exp")?.as_u64()?;
    if exp <= now_secs {
        return None;
    }
    // 6. 全过
    Some(claims)
}
