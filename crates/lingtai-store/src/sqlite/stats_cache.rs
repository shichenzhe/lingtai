//! stats/gen_cache/dream_state 域 DAO（sqlite 侧真体）。镜像：`pg/stats_cache.rs`
use super::retrieval::count_pairs;
use super::*;

impl SqliteStore {
    /// 读取 dream 水位/状态键（v3 `dream_state` 表）。
    pub(crate) fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT value FROM dream_state WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// 写 dream 水位/状态键（UPSERT：同 key 覆盖）。
    pub(crate) fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO dream_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// 取走 kv 行（DELETE … RETURNING 单语句，连接锁内原子；缺键
    /// None；值为 NULL 的行同样取走并答 None——与 PG 同口径）。
    pub(crate) fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let conn = self.inner.conn.lock().unwrap();
        // 列可空：行在场但值为 NULL → None（外层 Option = 行是否取到）
        Ok(conn
            .query_row(
                "DELETE FROM dream_state WHERE key = ?1 RETURNING value",
                params![key],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(anyhow::Error::from)?
            .flatten())
    }

    // ---- L0 输入窗口 + gen_cache DAO（v7 表；与 PG 实现等价） ----

    /// 读 `gen_cache` 行（缺行 None）。
    pub(crate) fn get_gen_cache(&self, cache_key: &str) -> anyhow::Result<Option<GenCacheRow>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT payload, fingerprint, updated_at FROM gen_cache WHERE cache_key = ?1",
            params![cache_key],
            |r| {
                Ok(GenCacheRow {
                    payload: r.get(0)?,
                    fingerprint: r.get(1)?,
                    updated_at: r.get(2)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// `gen_cache` 行 UPSERT（同 key 整行覆盖；`updated_at` 写当前
    /// RFC3339 定长纳秒串，与 PG 实现同形）。
    pub(crate) fn set_gen_cache(
        &self,
        cache_key: &str,
        payload: &str,
        fingerprint: &str,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO gen_cache (cache_key, payload, fingerprint, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(cache_key) DO UPDATE SET
               payload = excluded.payload,
               fingerprint = excluded.fingerprint,
               updated_at = excluded.updated_at",
            params![cache_key, payload, fingerprint, now_rfc3339()],
        )?;
        Ok(())
    }

    // ---- scope_acl DAO（v6 表；与 PG 实现等价，双后端参数化测试） ----

    /// `/api/stats` 计数聚合：**单条语句**——标量子查询收拢三个
    /// COUNT 与两个 `json_group_object` 动态 pivot（分布 = GROUP BY 后
    /// 聚成 JSON 对象；空表聚合为 NULL，COALESCE 回 `'{}'`）。分布键序
    /// 由 [`count_pairs`] 在 Rust 侧归一为 key 升序。
    pub(crate) fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        let conn = self.inner.conn.lock().unwrap();
        let (total, by_type, by_status, transcripts, vectors): (i64, String, String, i64, i64) =
            conn.query_row(
                "SELECT
               (SELECT COUNT(*) FROM memories),
               (SELECT COALESCE(json_group_object(k, n), '{}')
                FROM (SELECT type AS k, COUNT(*) AS n FROM memories GROUP BY type)),
               (SELECT COALESCE(json_group_object(k, n), '{}')
                FROM (SELECT status AS k, COUNT(*) AS n FROM memories GROUP BY status)),
               (SELECT COUNT(*) FROM transcripts),
               (SELECT COUNT(*) FROM mem_vec)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        Ok(StatsCounts {
            memories_total: u64::try_from(total).context("memories count overflow")?,
            memories_by_type: count_pairs(&by_type)?,
            memories_by_status: count_pairs(&by_status)?,
            transcripts: u64::try_from(transcripts).context("transcripts count overflow")?,
            vectors: u64::try_from(vectors).context("vectors count overflow")?,
        })
    }
}
