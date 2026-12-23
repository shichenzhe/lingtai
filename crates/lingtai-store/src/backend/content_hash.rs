//! 向量行的内容哈希：记忆 `title` + 空行 + `body` 原样的 sha256 hex。单源给写入侧与
//! 掉队扫描的 SQLite 臂；PG 臂在 SQL 里用核心函数镜像同一算式（`pg/retrieval.rs`），
//! 逐字节一致由矩阵用例锁（`dual_tests/vector_hash.rs`）。

use sha2::Digest as _;

/// 向量行据以计算的那一行内容的哈希：`title`（`None` 当空串）+ `\n\n` + `body`，
/// 取 UTF-8 字节的 sha256、hex 小写。哈希的是库里那一行的原样内容，不是嵌入文本
/// （嵌入文本形态归检索域，改它使全库存量向量失效）。
pub fn content_hash(title: Option<&str>, body: &str) -> String {
    let mut h = sha2::Sha256::new();
    h.update(title.unwrap_or("").as_bytes());
    h.update(b"\n\n");
    h.update(body.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::content_hash;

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
}
