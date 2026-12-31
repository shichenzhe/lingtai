//! 向量行的内容哈希：记忆 `title` + 空行 + `body` 原样的 sha256 hex。单源给写入侧与
//! 掉队扫描的 SQLite 臂；PG 臂在 SQL 里用核心函数镜像同一算式（`pg/retrieval.rs`），
//! 逐字节一致由矩阵用例锁（`dual_tests/vector_hash.rs`）。
//! 两个形态：[`content_hash`] 是存量行的算式（只认内容）；[`content_hash_for`] 前面再
//! 拼上嵌入模型指纹——带指纹的行换了模型即掉队、由回填重算，存量行不因指纹掉队。

use sha2::Digest as _;

/// 存量形态：向量行据以计算的那一行内容的哈希：`title`（`None` 当空串）+ `\n\n` + `body`，
/// 取 UTF-8 字节的 sha256、hex 小写。哈希的是库里那一行的原样内容，不是嵌入文本
/// （嵌入文本形态归检索域，改它使全库存量向量失效）。升级前写入的行记的是它，掉队扫描
/// 仍要认；新写入一律走 [`content_hash_for`]。
pub fn content_hash(title: Option<&str>, body: &str) -> String {
    hex(sha2::Sha256::new()
        .chain_update(title.unwrap_or("").as_bytes())
        .chain_update(b"\n\n")
        .chain_update(body.as_bytes())
        .finalize()
        .as_slice())
}

/// 带嵌入模型指纹的形态：`model_fp` + `\n` + `title`（`None` 当空串）+ `\n\n` + `body` 的
/// sha256 hex。指纹换了（地址 / 模型任一变）同一行内容的哈希就变——掉队扫描据此
/// 认出「这份向量是旧模型算的」。
pub fn content_hash_for(model_fp: &str, title: Option<&str>, body: &str) -> String {
    hex(sha2::Sha256::new()
        .chain_update(model_fp.as_bytes())
        .chain_update(b"\n")
        .chain_update(title.unwrap_or("").as_bytes())
        .chain_update(b"\n\n")
        .chain_update(body.as_bytes())
        .finalize()
        .as_slice())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 一次性登录码的存储形态（#20）：码明文的 sha256 hex 小写——库存哈希不存
/// 明文（脱库即失效，不放大泄露面）；兑换按等值查询（无时序侧信道）。
pub fn login_code_hash(code: &str) -> String {
    hex(sha2::Sha256::new()
        .chain_update(code.as_bytes())
        .finalize()
        .as_slice())
}

#[cfg(test)]
mod tests {
    use super::{content_hash, content_hash_for};

    /// 定值锁：算式改了（分隔、`None` 的取法、hex 大小写）这里先红——库里存量的哈希
    /// 会失配。期望值由 `python3 -c "import hashlib; …"` 按 §二-1 的算式独立算出。
    #[test]
    fn content_hash_is_stable() {
        assert_eq!(
            content_hash(Some("标题甲"), "正文甲"),
            "a17d50ece079f3804c3193088fee603a08d897ee95cf294c987d449418c8c7e8"
        );
        assert_eq!(
            content_hash(None, "正文甲"),
            "c2f21ae861aa66ee107e42ce01a2b0d0f7ef547a9d89ac7c01370908e9d22dfa"
        );
        assert_eq!(
            content_hash(Some("标题甲"), "正文乙"),
            "d732b8e1760a2a477f4da86ece7f0bf4cca9e6d15aa289daa3517975db6c29a6"
        );
        assert_eq!(
            content_hash(None, "正文甲"),
            content_hash(Some(""), "正文甲")
        );
    }

    /// 带指纹形态的定值锁：`model_fp` + `\n` + `title` + `\n\n` + `body` 的 sha256 hex，
    /// 期望值同样由 python hashlib 独立算出；`None` 标题当空串；指纹或内容任一变即不同；
    /// 与存量形态互不相同（指纹非空时两种形态的哈希对不上——扫描分别比两个候选）。
    #[test]
    fn content_hash_for_is_stable() {
        let fp = "http://127.0.0.1:11434/v1|bge-m3";
        assert_eq!(
            content_hash_for(fp, Some("标题甲"), "正文甲"),
            "ab227fa4583d470074007c463f5fa333013957d86b239854466584655d212180"
        );
        assert_eq!(
            content_hash_for(fp, None, "正文甲"),
            "11fcc1505e3093374b3e67ae7dc8c0c8eb0f4f80db2679caabc2496f1b19d0bb"
        );
        assert_eq!(
            content_hash_for(fp, Some(""), "正文甲"),
            content_hash_for(fp, None, "正文甲"),
            "空串标题与 NULL 标题同哈希"
        );
        assert_eq!(
            content_hash_for(fp, Some("标题甲"), "正文乙"),
            "da5d97239b547c6176573eb8c198c45226606d0695b7b7929dbd62b5ba1d8fae"
        );
        assert_eq!(
            content_hash_for("x|y", None, "正文甲"),
            "f560808b996142204bdd703b11692357243d80c3539d8ab926057728432af84f"
        );
        // 指纹变 / 内容变 → 不同
        assert_ne!(
            content_hash_for(fp, Some("标题甲"), "正文甲"),
            content_hash_for("http://127.0.0.1:11435/v1|bge-m3", Some("标题甲"), "正文甲"),
            "指纹变即不同"
        );
        assert_ne!(
            content_hash_for(fp, Some("标题甲"), "正文甲"),
            content_hash_for(fp, Some("标题乙"), "正文甲"),
            "标题变即不同"
        );
        assert_ne!(
            content_hash_for(fp, Some("标题甲"), "正文甲"),
            content_hash_for(fp, Some("标题甲"), "正文乙"),
            "正文变即不同"
        );
        // 与存量形态不同：同内容下带指纹的哈希 ≠ 旧算式的哈希（扫描的两个候选各管一种）
        assert_ne!(
            content_hash_for(fp, Some("标题甲"), "正文甲"),
            content_hash(Some("标题甲"), "正文甲")
        );
    }
}
