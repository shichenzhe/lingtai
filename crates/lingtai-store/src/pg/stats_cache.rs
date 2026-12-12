//! stats_cache 域 DAO（pg 侧真体）。镜像：`sqlite/stats_cache.rs`
use super::*;

impl PgStore {
    /// 读取 dream 水位/状态键。
    pub(crate) async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let value = sqlx::query("SELECT value FROM dream_state WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .context("get dream state")?
            .map(|r| r.try_get::<Option<String>, _>(0))
            .transpose()
            .context("decode dream state value")?;
        Ok(value.flatten())
    }

    /// 写 dream 水位/状态键（UPSERT：同 key 覆盖）。
    pub(crate) async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO dream_state (key, value) VALUES ($1, $2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await
        .context("set dream state")?;
        Ok(())
    }

    /// 读 `gen_cache` 行（缺行 None）。
    pub(crate) async fn get_gen_cache(
        &self,
        cache_key: &str,
    ) -> anyhow::Result<Option<GenCacheRow>> {
        let row = sqlx::query(
            "SELECT payload, fingerprint, updated_at FROM gen_cache WHERE cache_key = $1",
        )
        .bind(cache_key)
        .fetch_optional(&self.pool)
        .await
        .context("get gen cache")?;
        row.map(|r| {
            Ok(GenCacheRow {
                payload: r
                    .try_get::<String, _>(0)
                    .context("decode gen cache payload")?,
                fingerprint: r
                    .try_get::<String, _>(1)
                    .context("decode gen cache fingerprint")?,
                updated_at: r
                    .try_get::<String, _>(2)
                    .context("decode gen cache updated_at")?,
            })
        })
        .transpose()
    }

    /// `gen_cache` 行 UPSERT（同 key 整行覆盖；`updated_at` 在 Rust 侧生成
    /// RFC3339 定长纳秒串写入 TEXT 列——与 SQLite 实现同形）。
    pub(crate) async fn set_gen_cache(
        &self,
        cache_key: &str,
        payload: &str,
        fingerprint: &str,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO gen_cache (cache_key, payload, fingerprint, updated_at)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT(cache_key) DO UPDATE SET
               payload = excluded.payload,
               fingerprint = excluded.fingerprint,
               updated_at = excluded.updated_at",
        )
        .bind(cache_key)
        .bind(payload)
        .bind(fingerprint)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .execute(&self.pool)
        .await
        .context("set gen cache")?;
        Ok(())
    }

    /// `/api/stats` 计数聚合：**单条语句**——标量子查询收拢三个
    /// COUNT 与两个 `jsonb_object_agg` pivot（分布 = GROUP BY 后聚成
    /// JSONB，空表聚合为 NULL，COALESCE 回 `'{}'`；`::text` 后与 SQLite
    /// 侧 `json_group_object` 产物走同一 Rust 解析归一，双后端等价）。
    pub(crate) async fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        let row = sqlx::query(
            "SELECT
               (SELECT COUNT(*) FROM memories)::BIGINT,
               COALESCE((SELECT jsonb_object_agg(k, n)
                         FROM (SELECT type AS k, COUNT(*)::BIGINT AS n
                               FROM memories GROUP BY type) t), '{}'::jsonb)::text,
               COALESCE((SELECT jsonb_object_agg(k, n)
                         FROM (SELECT status AS k, COUNT(*)::BIGINT AS n
                               FROM memories GROUP BY status) t), '{}'::jsonb)::text,
               (SELECT COUNT(*) FROM transcripts)::BIGINT,
               (SELECT COUNT(*) FROM memory_vectors)::BIGINT",
        )
        .fetch_one(&self.pool)
        .await
        .context("stats counts")?;
        let counts = |idx: usize, what: &str| -> anyhow::Result<u64> {
            let n: i64 = row.try_get(idx).with_context(|| format!("decode {what}"))?;
            u64::try_from(n).with_context(|| format!("{what} overflow"))
        };
        let dist = |idx: usize, what: &str| -> anyhow::Result<Vec<(String, u64)>> {
            let json: String = row
                .try_get(idx)
                .with_context(|| format!("decode {what} distribution json"))?;
            let map: std::collections::BTreeMap<String, u64> = serde_json::from_str(&json)
                .with_context(|| format!("decode {what} distribution json"))?;
            Ok(map.into_iter().collect())
        };
        Ok(StatsCounts {
            memories_total: counts(0, "memories count")?,
            memories_by_type: dist(1, "memories by_type")?,
            memories_by_status: dist(2, "memories by_status")?,
            transcripts: counts(3, "transcripts count")?,
            vectors: counts(4, "vectors count")?,
        })
    }

    /// kv 删除（attempts 真清理；幂等）。
    pub(crate) async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM dream_state WHERE key = $1")
            .bind(key)
            .execute(&self.pool)
            .await
            .context("delete dream_state")?;
        Ok(())
    }

    /// 取走 kv 行（DELETE … RETURNING 单语句原子；缺键 None）。
    pub(crate) async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let value = sqlx::query("DELETE FROM dream_state WHERE key = $1 RETURNING value")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .context("take dream state")?
            .map(|r| r.try_get::<Option<String>, _>(0))
            .transpose()
            .context("decode dream state value")?;
        Ok(value.flatten())
    }

    /// trait [`StoreBackend::list_dream_state_prefix`] 的 PG
    /// 实现：`left(key, length($1)) = $1` 定长截取等值（left 按字符计数
    /// ——UTF-8 边界唯一性下与字节前缀等价，同 SQLite substr 口径，
    /// 不走 LIKE——键含文件路径，`%`/`_` 合法文件名）；value 列
    /// 理论可空（get 面容缺同源），NULL 视同空串（解析侧容缺跳过清理，
    /// 宁多留勿误清）。
    pub(crate) async fn list_dream_state_prefix(
        &self,
        prefix: &str,
    ) -> anyhow::Result<Vec<(String, String)>> {
        let rows = sqlx::query(
            "SELECT key, COALESCE(value, '') FROM dream_state
             WHERE left(key, length($1)) = $1
             ORDER BY key ASC",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .context("list dream_state by prefix")?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>("key")
                        .context("decode dream_state.key")?,
                    r.try_get::<String, _>(1)
                        .context("decode dream_state.value")?,
                ))
            })
            .collect()
    }
}
