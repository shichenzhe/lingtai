//! M73（MCP OAuth，T-9）Task 1：JWT HS256 原语层 + `[auth.oauth]` 配置段。
//!
//! M73 定位（spec：docs/specs/2026-11-28-lingtai-m73-mcp-oauth-design.md）：
//! 内置轻量 AS（R-M73-1——`/.well-known/oauth-authorization-server` 等端点
//! 组）+ 授权码 + PKCE S256 强制（R-M73-2），token 签发走 JWT HS256
//! （R-M73-4），`/mcp` 面经 auth_mw 识别 `Bearer <JWT>` 第五通道。本模块
//! 只交**密码学原语与配置面**——不挂任何路由、不改任何行为（缺省零漂移
//! R-M73-7：`[auth.oauth]` 段缺席 = 行为逐字节不变；端点接线归 Task 2、
//! 通道接线归 Task 3）。
//!
//! 手写纪律（R-M8-2「手写不引依赖」/ R-M64-6 同源）：base64url（RFC
//! 4648 §5 无 padding）与 JWT 签发/验签手写；HMAC 复用
//! [`crate::webhook_sched::hmac_sha256`] 字节核心（单一构造权威）——
//! 零新依赖。

// ---- base64url（RFC 4648 §5：字母表 A-Za-z0-9-_，无 padding） ----

/// base64url 字母表（标准 base64 的 62/63 位换 `+`/`/` 为 `-`/`_`，
/// URL 安全字符集——JWT 三段式经查询串/头部传递的形态前提）。
const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url 编码（无 padding）：3 字节 → 4 字符组；尾部残组 2 字节 →
/// 3 字符、1 字节 → 2 字符（残组低位补零位后截断，不补 `=`）。
/// Task 1 仅测试消费（PKCE S256 challenge 编码等归 Task 2 接线）——
/// 非测试构建免死代码告警（lingtai-cli ingest.rs 同款豁免）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn b64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        // 残组不足 3 字节按零拼成 24 bit 组，多余的低 6bit 组不输出
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        out.push(B64URL_ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(B64URL_ALPHABET[(n >> 12) as usize & 63] as char);
        match chunk.len() {
            3 => {
                out.push(B64URL_ALPHABET[(n >> 6) as usize & 63] as char);
                out.push(B64URL_ALPHABET[n as usize & 63] as char);
            }
            // 2 字节 → 3 字符（第四 6bit 组是补零产物，丢弃）
            2 => out.push(B64URL_ALPHABET[(n >> 6) as usize & 63] as char),
            // 1 字节 → 2 字符（第三/四组丢弃）
            _ => {}
        }
    }
    out
}

/// base64url 解码（逆运算，fail-closed）：非法字符（含标准 base64 的
/// `+`/`/` 与 padding `=`，及任何字母表外字符）→ `None`；长度残 1 字符
/// （%4==1，不可能来自任何字节组编码）→ `None`。残组的低位填充位
/// （非 canonical 输入）不校验——只守字符集与长度两道硬界。
/// Task 1 仅测试消费（同 [`b64url_encode`] 豁免事由）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn b64url_decode(s: &str) -> Option<Vec<u8>> {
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

// ---- JWT HS256 签发/验签（R-M73-4；JWS RFC 7515 §4.1.1 三段式紧凑形态） ----

/// 签发 JWT（HS256）：header 固定 `{"alg":"HS256","typ":"JWT"}`（键序
/// 固定 alg,typ——本工作区 serde_json 未启 `preserve_order`，Map 按
/// 字典序序列化，`"alg" < "typ"` 恰与固定序一致；验签对 wire 字节重算
/// MAC 不重序列化，claims 键序不影响正确性）。输出 =
/// `b64url(header_json) + "." + b64url(claims_json) + "." +
/// b64url(hmac_sha256(key, signing_input))`，其中 signing_input =
/// `header_b64 + "." + claims_b64` 的 UTF-8 字节（JWS 签名输入是前两段
/// 的 wire 形态，非解码重组）。Task 1 仅测试消费（AS `/oauth/token`
/// 签发归 Task 2 接线）——同 [`b64url_encode`] 豁免事由。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn sign_jwt(claims: &serde_json::Value, key: &[u8]) -> String {
    let header = serde_json::json!({"alg": "HS256", "typ": "JWT"});
    // Value 序列化不会失败（无非法 UTF-8/非字符串键面），unwrap 直取
    let header_json = serde_json::to_string(&header).expect("header 序列化不会失败");
    let claims_json = serde_json::to_string(claims).expect("claims 序列化不会失败");
    let header_b64 = b64url_encode(header_json.as_bytes());
    let claims_b64 = b64url_encode(claims_json.as_bytes());
    let sig =
        crate::webhook_sched::hmac_sha256(key, format!("{header_b64}.{claims_b64}").as_bytes());
    format!("{header_b64}.{claims_b64}.{}", b64url_encode(&sig))
}

/// 验签 JWT（HS256，fail-closed 逐步收紧）：
/// 1. `split('.')` 恰三段，否则 `None`；
/// 2. 各段 b64url 解码 + header/claims UTF-8 解 JSON（任一失败 → `None`）；
/// 3. header.alg == "HS256" 否则 `None`——**算法白名单**（防 `none`/
///    算法混淆攻击：验签方绝不接受 header 自述的其它算法）；
/// 4. 对 wire 字节重算 HMAC，与签名段恒时比较（复用
///    [`crate::auth::constant_time_eq`]——长度差折叠进累加器 + 逐字节
///    XOR 累积，无提前退出；长度非秘密可先行短路，本实现直接交折叠）；
/// 5. claims.exp（u64）> now_secs 否则 `None`（严格大于，等于即过期）；
///    exp 缺失/非 u64 → `None`（fail-closed：无期限的 token 不放行）；
/// 6. 全过 → `Some(claims)`。
///
/// Task 1 仅测试消费（auth_mw 第五通道归 Task 3 接线）——同
/// [`b64url_encode`] 豁免事由。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn verify_jwt(token: &str, key: &[u8], now_secs: u64) -> Option<serde_json::Value> {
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
    let expect = crate::webhook_sched::hmac_sha256(key, signing_input.as_bytes());
    if !crate::auth::constant_time_eq(&sig, &expect) {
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

// ---- [auth.oauth] 配置段（M73 Task 1 配置面；校验接线归 Task 2） ----

/// `[auth.oauth]` 配置段（M73 Task 1）：内置轻量 AS 的 JWT 签发参数。
/// 全部键可缺省（沿 [`crate::LdapCfg`] 形态：`serde(default)` +
/// `deny_unknown_fields`——新键即合法键，未知键解析层即拒）；段缺席 =
/// OAuth 能力整体关闭（R-M73-7 缺省零漂移）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OAuthCfg {
    /// HS256 签名密钥（字节计；[`validate_oauth`] 强制 ≥32 字节——RFC
    /// 7518 对 HS256 的密钥强度建议下限）。
    pub signing_key: String,
    /// access token TTL 秒（缺省 3600；[`validate_oauth`] 拒 <60）。
    pub token_ttl_secs: u64,
}

impl Default for OAuthCfg {
    fn default() -> Self {
        Self {
            signing_key: String::new(),
            token_ttl_secs: 3600,
        }
    }
}

/// `[auth.oauth]` 启动校验（Task 2 挂 `validate_ldap` 同位）：
/// - `signing_key` 字节长 < 32 → 拒（HS256 密钥须与 SHA-256 输出等强，
///   报错附 `openssl rand -base64 48` 生成建议）；
/// - `token_ttl_secs` < 60 → **拒**（本实现选 bail 形态而非钳 ≥60：
///   「配置错误不得静默」铁则——静默钳制会让运维以为配的短 TTL 生效，
///   实际 token 却活 60 秒，排查面反被污染；与 `validate_ldap` 同族）。
pub fn validate_oauth(cfg: &OAuthCfg) -> anyhow::Result<()> {
    if cfg.signing_key.len() < 32 {
        anyhow::bail!(
            "[auth.oauth] signing_key 长度不足：HS256 密钥须 ≥32 字节\
             （当前 {} 字节）——可用 `openssl rand -base64 48` 生成后\
             填入 signing_key；请修正后重启",
            cfg.signing_key.len()
        );
    }
    if cfg.token_ttl_secs < 60 {
        anyhow::bail!(
            "[auth.oauth] token_ttl_secs 过小：须 ≥60（当前 {}）——过短\
             TTL 令客户端拿到 token 即过期；请修正后重启",
            cfg.token_ttl_secs
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4648 §5 base64url 向量：2 字节残组 → 3 字符无 padding
    /// （0xfb 0xff → `-_8`）；常规组（`fo` → `Zm8`）。
    #[test]
    fn b64url_vectors() {
        assert_eq!(b64url_encode(&[0xfb, 0xff]), "-_8");
        assert_eq!(b64url_encode(b"fo"), "Zm8");
        // 往返：0..=5 字节全覆盖（残组三分支：整组 / 1 字节残 / 2 字节残）
        for len in 0..=5usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(
                b64url_decode(&b64url_encode(&data)).as_deref(),
                Some(data.as_slice()),
                "往返失败 len={len}"
            );
        }
        // 非法字符：标准 base64 的 + / 与 padding = 均不在 base64url 字母表
        assert_eq!(b64url_decode("+"), None);
        assert_eq!(b64url_decode("/"), None);
        assert_eq!(b64url_decode("="), None);
        // 长度非法：残 1 字符（%4==1）不可能来自任何字节组编码
        assert_eq!(b64url_decode("A"), None);
    }

    /// JWT HS256 签发→验签往返：三段式；同 key 验签通过且 claims 各键还原。
    #[test]
    fn jwt_roundtrip() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        let claims = serde_json::json!({
            "iss": "lingtai",
            "sub": "alice",
            "exp": now + 600,
            "super": false,
        });
        let token = sign_jwt(&claims, key);
        assert_eq!(token.split('.').count(), 3, "三段式（header.claims.sig）");
        let verified = verify_jwt(&token, key, now).expect("同 key 验签应通过");
        assert_eq!(verified["iss"], "lingtai");
        assert_eq!(verified["sub"], "alice");
        assert_eq!(verified["super"], false);
        assert_eq!(verified["exp"], now + 600);
    }

    /// A key 签 B key 验 → None（密钥不匹配）。
    #[test]
    fn jwt_wrong_key() {
        let now = 1_000_000_000u64;
        let key_a = b"0123456789abcdef0123456789abcdef";
        let key_b = b"fedcba9876543210fedcba9876543210";
        let token = sign_jwt(
            &serde_json::json!({"sub": "alice", "exp": now + 600}),
            key_a,
        );
        assert!(verify_jwt(&token, key_b, now).is_none());
    }

    /// exp 过期：exp=now-1 与 exp=now（边界——严格大于才通过，等于即拒）
    /// 均 None；exp 缺失 fail-closed 亦 None。
    #[test]
    fn jwt_expired() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        let expired = sign_jwt(&serde_json::json!({"sub": "alice", "exp": now - 1}), key);
        assert!(verify_jwt(&expired, key, now).is_none(), "exp=now-1 已过期");
        let boundary = sign_jwt(&serde_json::json!({"sub": "alice", "exp": now}), key);
        assert!(
            verify_jwt(&boundary, key, now).is_none(),
            "exp=now 边界：严格大于"
        );
        let no_exp = sign_jwt(&serde_json::json!({"sub": "alice"}), key);
        assert!(
            verify_jwt(&no_exp, key, now).is_none(),
            "exp 缺失 fail-closed"
        );
    }

    /// 篡改：签名末字符替换（仍合法 b64url 编码，走 MAC 比较失败路径）
    /// 与 claims 段替换（合法 JSON，MAC 对不上）均 None。
    /// b64url 字母表内按值异或 0x10（翻高 2 位；结果仍在字母表内——
    /// A-P↔Q-Z、a-p↔q-z、0-9 越界折返 2-9，取模内安全候选）。
    fn alphabet_flip(c: char) -> char {
        const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let idx = ALPHA.iter().position(|&b| b as char == c).expect("字母表内字符");
        ALPHA[(idx ^ 0x10) % ALPHA.len()] as char
    }

    #[test]
    fn jwt_tampered() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        let token = sign_jwt(&serde_json::json!({"sub": "alice", "exp": now + 600}), key);
        let parts: Vec<&str> = token.split('.').collect();
        // 签名末字符替换：按字母表值异或 0x10 翻转高 2 位（32 字节签名
        // 编码 43 字符时末字符仅高 2 位有效，低 4 位是丢弃的填充位——
        // 换固定字符可能解码字节不变致断言误红；翻高 2 位必改有效位）
        let sig = parts[2];
        let last = sig.as_bytes()[sig.len() - 1] as char;
        let flipped = alphabet_flip(last);
        let mut tampered_sig = sig.to_string();
        tampered_sig.pop();
        tampered_sig.push(flipped);
        let tampered = format!("{}.{}.{}", parts[0], parts[1], tampered_sig);
        assert!(
            verify_jwt(&tampered, key, now).is_none(),
            "签名末字符替换即拒"
        );
        // claims 段替换：另一合法 token 的 claims（JSON 合法可解），
        // 签名输入已变 → MAC 比较失败
        let other = sign_jwt(
            &serde_json::json!({"sub": "mallory", "exp": now + 600}),
            key,
        );
        let other_parts: Vec<&str> = other.split('.').collect();
        let franken = format!("{}.{}.{}", parts[0], other_parts[1], parts[2]);
        assert!(
            verify_jwt(&franken, key, now).is_none(),
            "claims 段替换即拒"
        );
    }

    /// 畸形输入：两段 / 四段 / 非 base64url 字符 / header alg=none
    /// （算法混淆攻击面）均 None。
    #[test]
    fn jwt_malformed() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        assert!(verify_jwt("a.b", key, now).is_none(), "两段");
        assert!(verify_jwt("a.b.c.d", key, now).is_none(), "四段");
        assert!(
            verify_jwt("e30.e30.a+b", key, now).is_none(),
            "非 base64url 字符（+）"
        );
        // alg=none：header 声明 none + 空签名段（经典 none 攻击形态）——
        // 验签只认 HS256，算法面白名单即拒
        let none_header = b64url_encode(br#"{"alg":"none","typ":"JWT"}"#);
        let claims_b64 = b64url_encode(
            serde_json::to_string(&serde_json::json!({"sub": "alice", "exp": now + 600}))
                .unwrap()
                .as_bytes(),
        );
        let none_token = format!("{none_header}.{claims_b64}.");
        assert!(
            verify_jwt(&none_token, key, now).is_none(),
            "alg=none 算法混淆即拒"
        );
    }

    /// [`validate_oauth`]：signing_key 31 字节 → Err（含生成建议文案）；
    /// 32 字节 → Ok；token_ttl_secs 59 → Err（本实现选 bail 形态）。
    #[test]
    fn oauth_cfg_validation() {
        let mk = |key_len: usize, ttl: u64| OAuthCfg {
            signing_key: "k".repeat(key_len),
            token_ttl_secs: ttl,
        };
        let short = validate_oauth(&mk(31, 3600)).unwrap_err();
        let msg = format!("{short:#}");
        assert!(msg.contains("32"), "报错含长度下限：{msg}");
        assert!(
            msg.contains("openssl rand -base64 48"),
            "报错含生成建议：{msg}"
        );
        assert!(validate_oauth(&mk(32, 3600)).is_ok(), "32 字节下限通过");
        assert!(
            validate_oauth(&mk(32, 59)).is_err(),
            "ttl<60 拒（bail 形态）"
        );
        assert!(validate_oauth(&mk(32, 60)).is_ok(), "ttl=60 下限通过");
    }

    /// `[auth.oauth]` TOML 解析面（经 [`crate::ServeConfig`] 全量解析，
    /// 沿 lib.rs `parse_cfg`/`ldap_of` 同款口径）：合法键直解 + 缺省
    /// （ttl=3600）+ 未知键 `deny_unknown_fields` 解析层即拒（沿
    /// R-M50-I1 窄结构语义——新键即合法键，未知键仍拒）。
    #[test]
    fn oauth_cfg_parses_and_denies_unknown() {
        let cfg: crate::ServeConfig = toml::from_str(
            "[auth.oauth]\nsigning_key = \"0123456789abcdef0123456789abcdef\"\
             \ntoken_ttl_secs = 120\n",
        )
        .unwrap();
        let oauth = cfg
            .auth
            .expect("[auth] 段出现")
            .oauth
            .expect("[auth.oauth] 子段出现");
        assert_eq!(oauth.signing_key.len(), 32);
        assert_eq!(oauth.token_ttl_secs, 120);
        // 缺省：只给 signing_key → token_ttl_secs=3600
        let cfg: crate::ServeConfig =
            toml::from_str("[auth.oauth]\nsigning_key = \"0123456789abcdef0123456789abcdef\"\n")
                .unwrap();
        assert_eq!(
            cfg.auth.unwrap().oauth.unwrap().token_ttl_secs,
            3600,
            "ttl 缺省 3600"
        );
        // 未知键解析层即拒且报错指名键
        let err = toml::from_str::<crate::ServeConfig>("[auth.oauth]\nissuer_root = \"x\"\n")
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("issuer_root"), "报错指名未知键：{msg}");
    }
}
