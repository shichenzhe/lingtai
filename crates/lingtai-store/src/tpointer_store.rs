//! transcript 指针的展示语义 resolver：`lt:t:` 两代指针按底账行解析为
//! [`PointerResolution`]（契约同居 StoreBackend）；纯解析原语在
//! lingtai-types::pointer（零 IO）。

use crate::backend::StoreBackend;
use lingtai_types::pointer::{
    PointerResolution, content_hash16, content_pointer_of_str, transcript_id_of_str,
};

/// 单条 `lt:t:` 指针的**展示语义**解析——两代指针分径：
///
/// - **新格式**（末段 hash16，[`content_pointer_of_str`] 形）：按
///   `(owner, machine, session_id)` 取该 owner 会话**最新**行
///   （[`StoreBackend::latest_transcript_for`]，owner 门 + 行级租户隔离
///   ——跨 owner 查无行即 Missing），**行内容 [`content_hash16`] ==
///   指针 hash16 → [`PointerResolution::Exact`]**（原文逐字节在场）；
///   不等（Growth/Rewrite 后）→ [`PointerResolution::Changed`]（如实
///   返回当前行 + 指针哈希——audit 对照语义在彼处分径为跳过防伪矛盾，
///   展示面如实交代）；查无行 → [`PointerResolution::Missing`]；
/// - **旧格式**（末段 26 位 ULID 行 id）：按 id 回表
///   （[`StoreBackend::get_transcript`]），有行 → Exact，无行 → Missing
///   （行 id 全局唯一，无需 owner）；
/// - **非 `lt:t:` 起头**：Missing（调用方防呆——sources 里混入的
///   `lt:file:` 等其他指针不经本口回表）；`lt:t:` 起头的残形（漏段/
///   空段）回落旧格式 id 回表路径（id 段照取、回表查无行 → Missing，
///   不炸管线）。
///
/// 返回 `Err` 仅当底账读失败（store 透传）。`S: ?Sized`——`&dyn
/// StoreBackend` 可直入（REST/MCP 端点经 trait 对象调用，与具体后端
/// 调用方同形）。
pub async fn resolve_pointer<S: StoreBackend + ?Sized>(
    store: &S,
    pointer: &str,
    owner: &str,
) -> anyhow::Result<PointerResolution> {
    if !pointer.starts_with("lt:t:") {
        // 防呆门：非 transcript 指针不回表（audit 侧经 sources 滤入不会
        // 到达本形态；MCP/REST 直接传单指针，显式拒绝）
        return Ok(PointerResolution::Missing);
    }
    if let Some((machine, session, hash)) = content_pointer_of_str(pointer) {
        // 新格式：owner 范围取会话最新行 + 哈希门控
        return Ok(
            match store.latest_transcript_for(owner, machine, session).await? {
                Some(row) if content_hash16(&row.content) == hash => PointerResolution::Exact(row),
                Some(current) => PointerResolution::Changed {
                    current,
                    pointer_hash: hash.to_string(),
                },
                None => PointerResolution::Missing,
            },
        );
    }
    // 旧格式 / 残形回落：末段当行 id 回表（残形 id 段照取，查无行优雅
    // Missing——与 audit resolve_transcript 的回落序一致）
    match transcript_id_of_str(pointer) {
        Some(id) => Ok(store
            .get_transcript(id)
            .await?
            .map_or(PointerResolution::Missing, PointerResolution::Exact)),
        None => Ok(PointerResolution::Missing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::SqliteStore;
    use lingtai_types::model::{NewTranscript, TranscriptRecord};

    /// resolve_pointer 复合测试共用的临时库 + 单行 transcript 落库
    /// （TempDir 随元组返回——store 打开的库文件需活过测试体；落库经
    /// trait 三态形态（timed）走 async 桥接）。
    async fn store_with_row(content: &str) -> (SqliteStore, TranscriptRecord, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        let row = crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record;
        (store, row, dir)
    }

    /// 新格式 Exact：哈希门控命中（行内容 hash16 == 指针末段）→ 原文
    /// 逐字节在场的行。
    #[tokio::test]
    async fn resolve_pointer_exact_on_hash_match() {
        let content = "会话原文：统一用 pnpm。";
        let (store, row, _dir) = store_with_row(content).await;
        let pointer = format!("lt:t:mac-1:s-1:{}", content_hash16(content));
        let r = resolve_pointer(&store, &pointer, "default").await.unwrap();
        assert_eq!(r, PointerResolution::Exact(row));
    }

    /// 新格式 Changed（展示语义与 audit 对照语义的分径点）：Growth/
    /// Rewrite 后最新行内容已非编码时原文——如实返回当前行 + 指针哈希
    /// （不静默对照、不跳过）。
    #[tokio::test]
    async fn resolve_pointer_changed_when_hash_mismatches() {
        let (store, _v1, _dir) = store_with_row("v1 原文").await;
        // 重捕获（同 owner 同会话 upsert 整体替换）→ 最新行 v2
        let v2 = crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: "v2 重写后的更长原文".into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record;
        let stale_hash = content_hash16("v1 原文");
        let pointer = format!("lt:t:mac-1:s-1:{stale_hash}");
        assert_eq!(
            resolve_pointer(&store, &pointer, "default").await.unwrap(),
            PointerResolution::Changed {
                current: v2,
                pointer_hash: stale_hash,
            },
            "哈希不等 → 如实返回当前行 + 指针哈希"
        );
    }

    /// 新格式 Missing：会话无行（含跨 owner——latest_transcript_for 的
    /// owner 门行级租户隔离，他人库指针不串读）。
    #[tokio::test]
    async fn resolve_pointer_missing_without_session_row() {
        let (store, _, _dir) = store_with_row("有行但指针指向别处").await;
        // 会话不存在
        let p = format!("lt:t:mac-1:s-none:{}", content_hash16("任意"));
        assert_eq!(
            resolve_pointer(&store, &p, "default").await.unwrap(),
            PointerResolution::Missing
        );
        // 会话存在但 owner 门拦下（bob 名下无该会话行）
        let p = format!("lt:t:mac-1:s-1:{}", content_hash16("有行但指针指向别处"));
        assert_eq!(
            resolve_pointer(&store, &p, "bob").await.unwrap(),
            PointerResolution::Missing,
            "跨 owner 查无行（行级隔离）"
        );
    }

    /// 旧格式 Exact：末段 26 位 ULID 行 id 直读（无需 owner、无需哈希）。
    #[tokio::test]
    async fn resolve_pointer_exact_on_legacy_id() {
        let (store, row, _dir) = store_with_row("旧格式行的原文").await;
        let date = row.at.split('T').next().unwrap_or("");
        let pointer = format!("lt:t:{}:{}:{}", row.machine, date, row.id);
        assert_eq!(
            resolve_pointer(&store, &pointer, "anyone").await.unwrap(),
            PointerResolution::Exact(row.clone()),
            "行 id 全局唯一，owner 不参与"
        );
    }

    /// 旧格式 Missing + 非 `lt:t:` 防呆 + 残形回落：未知 id 回表无行、
    /// 非 transcript 指针不回表、残形照旧回落 id 路径优雅 Missing。
    #[tokio::test]
    async fn resolve_pointer_missing_legacy_and_frayed_shapes() {
        let (store, _, _dir) = store_with_row("在场行").await;
        // 旧格式未知 id → Missing
        assert_eq!(
            resolve_pointer(
                &store,
                "lt:t:mac-1:2026-11-15:01jdz0zzzzzzzzzzzzzzzzzzzz",
                "default"
            )
            .await
            .unwrap(),
            PointerResolution::Missing
        );
        // 非 lt:t: 起头 → Missing（调用方防呆，不回表）
        assert_eq!(
            resolve_pointer(&store, "lt:file:notes/x.md", "default")
                .await
                .unwrap(),
            PointerResolution::Missing
        );
        assert_eq!(
            resolve_pointer(&store, "", "default").await.unwrap(),
            PointerResolution::Missing
        );
        // 残形（二段，漏 machine）→ 回落 id 路径：末段 hash16 当 id 回表
        // 查无行 → 优雅 Missing（不下溢 panic）
        assert_eq!(
            resolve_pointer(&store, "lt:t:onlyseg:0123456789abcdef", "default")
                .await
                .unwrap(),
            PointerResolution::Missing
        );
    }
}
