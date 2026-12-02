//! transcript 指针的展示语义复合 resolver：`lt:t:` 两代指针按底账行
//! 解析为 [`PointerResolution`]。纯解析原语已迁 lingtai-types::pointer
//! （此处 glob re-export 保路径兼容——重构期过渡 shim，同 model.rs 先例）。

use crate::backend::StoreBackend;

pub use lingtai_types::pointer::*;

/// （M31，spec §A4-2）单条 `lt:t:` 指针的**展示语义**解析——两代指针
/// 分径沿 audit 级既有实现（哈希门控口径一致）：
///
/// - **新格式**（末段 hash16，[`content_pointer_of`] 形）：按
///   `(owner, machine, session_id)` 取该 owner 会话**最新**行
///   （[`StoreBackend::latest_transcript_for`]，owner 门 + 行级租户隔离，
///   M18 口径——跨 owner 查无行即 Missing），**行内容的
///   [`content_hash16`] == 指针 hash16 → [`PointerResolution::Exact`]**
///   （原文逐字节在场）；不等（Growth/Rewrite 后）→
///   [`PointerResolution::Changed`]（如实返回当前行 + 指针哈希——与
///   audit 对照语义的分径点：audit 跳过防伪矛盾，展示面如实交代）；
///   查无行 → [`PointerResolution::Missing`]；
/// - **旧格式**（末段 26 位 ULID 行 id）：按 id 回表
///   （[`StoreBackend::get_transcript`]），有行 → Exact，无行 → Missing
///   （行 id 全局唯一，无需 owner）；
/// - **非 `lt:t:` 起头**：Missing（调用方防呆——sources 里混入的
///   `lt:file:` 等其他指针不经本口回表）；`lt:t:` 起头的残形（漏段/
///   空段）回落旧格式 id 回表路径（与 audit `resolve_transcript` 同序：
///   id 段照取、回表查无行 → Missing，不炸管线）。
///
/// 返回 `Err` 仅当底账读失败（store 透传）。`S: ?Sized`——`&dyn
/// StoreBackend` 可直入（M31 Task 2：REST 端点经 `Lingtai.store` 的
/// trait 对象调用，与具体后端调用方同形）。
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
    use crate::model::{NewTranscript, TranscriptRecord};
    use crate::sqlite::SqliteStore;

    /// 测试用 sources 构造（core 侧无 Memory 依赖——原语签名是 `&[String]`，
    /// dream 侧的 `&Memory` 适配在其 audit.rs 内）。
    fn srcs(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn transcript_id_takes_first_lt_t_pointer_last_segment() {
        let sources = srcs(&[
            "lt:file:notes/x.md",
            "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa",
            "lt:t:mac-2:2026-11-16:01jdz0bbbbbbbbbbbbbbbbbbbbbb",
        ]);
        assert_eq!(
            transcript_id_of(&sources).as_deref(),
            Some("01jdz0aaaaaaaaaaaaaaaaaaaaaa"),
            "取首个 lt:t: 指针的 id 段"
        );
        // 无 lt:t: 指针 → None
        assert_eq!(transcript_id_of(&srcs(&["lt:file:x.md"])), None);
        assert_eq!(transcript_id_of(&srcs(&[])), None);
        // 畸形指针（id 段为空）→ None
        assert_eq!(transcript_id_of(&srcs(&["lt:t:"])), None);
    }

    /// （M14，R-M14-7）三段解析：machine/session/hash16 借用直取；旧格式
    /// （末段 ULID）→ None；machine 含 `:` 只剥尾两段仍稳；空段 → None。
    /// M31 随原语自 dream audit.rs 迁入（断言逐字保留，入参改 sources 切片）。
    #[test]
    fn content_pointer_parses_three_segments_new_format_only() {
        let sources = srcs(&["lt:t:mac-1:s-1:0123456789abcdef"]);
        assert_eq!(
            content_pointer_of(&sources),
            Some(("mac-1", "s-1", "0123456789abcdef")),
            "新格式三段直取"
        );
        // 跨过非 lt:t: 前导；machine 含 ':' 只剥尾两段
        let sources = srcs(&["lt:file:x.md", "lt:t:mac:1:s-2:abcdef0123456789"]);
        assert_eq!(
            content_pointer_of(&sources),
            Some(("mac:1", "s-2", "abcdef0123456789"))
        );
        // 旧格式（末段 26 位 ULID）→ None（走 transcript_id_of 回表路径）
        let legacy = srcs(&["lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa"]);
        assert_eq!(content_pointer_of(&legacy), None);
        // 无指针 / 空段 → None
        assert_eq!(content_pointer_of(&srcs(&["lt:file:x.md"])), None);
        assert_eq!(content_pointer_of(&srcs(&[])), None);
        assert_eq!(
            content_pointer_of(&srcs(&["lt:t:mac-1::0123456789abcdef"])),
            None,
            "空 session → None"
        );
        assert_eq!(
            content_pointer_of(&srcs(&["lt:t::s-1:0123456789abcdef"])),
            None,
            "空 machine → None"
        );
    }

    /// （Fix R1，审查 F1）二段残形 `lt:t:<非空段>:<hash16>`（漏 session 段，
    /// machine 段整个缺失——首段被 rsplit 当作 session，剥尾两段的减数超
    /// 余长）：不得 usize 下溢 panic，优雅返回 None。F2：空 machine 三段形
    /// （`lt:t::s:<hash>`）钉死为 None（两种都优雅，统一按残形拒绝，测试
    /// 钉死现行为防漂移）。M31 随原语自 dream audit.rs 迁入。
    #[test]
    fn content_pointer_rejects_residual_shapes_without_underflow() {
        // 二段残形：session 守卫拦不住（首段非空、hash16 合法），
        // 减法下溢点必须优雅让位
        let residual = srcs(&["lt:t:onlyseg:0123456789abcdef"]);
        assert_eq!(
            content_pointer_of(&residual),
            None,
            "二段残形 → None（不得下溢 panic）"
        );
        // F2：空 machine 三段形现行为 = None（钉死）
        let empty_machine = srcs(&["lt:t::s-9:0123456789abcdef"]);
        assert_eq!(content_pointer_of(&empty_machine), None);
    }

    /// owner 反解（M35 Task 1，core 面）：personal 前缀切首段；三段子
    /// scope 取首段 owner；team:/无前缀/空段 → None（R-M31-5 递延面在
    /// core 的等价物——rerank 精排日期回溯与 eval qa-context-date 共用）。
    #[test]
    fn owner_of_scope_strips_personal_prefix() {
        assert_eq!(owner_of_scope("personal:default"), Some("default"));
        assert_eq!(owner_of_scope("personal:hjx"), Some("hjx"));
        // M32 三段子 scope：取首段（取整段会令会话行定位查错 owner）
        assert_eq!(owner_of_scope("personal:hjx:lingtai"), Some("hjx"));
        assert_eq!(owner_of_scope("personal::proj"), None, "空首段 → None");
        assert_eq!(owner_of_scope("team:eng"), None);
        assert_eq!(owner_of_scope("personal:"), None, "空 owner 段 → None");
        assert_eq!(owner_of_scope(""), None);
    }

    /// 日期面形状门（M35 Task 1）：前 10 字符 `YYYY-MM-DD`；畸形/过短 →
    /// None 不猜日期。
    #[test]
    fn rfc3339_date_face_validates_shape() {
        assert_eq!(
            rfc3339_date_face("2026-03-15T12:00:00Z"),
            Some("2026-03-15")
        );
        assert_eq!(rfc3339_date_face("2026-03-15"), Some("2026-03-15"));
        assert_eq!(rfc3339_date_face("2026/03/15T"), None, "分隔符不符");
        assert_eq!(rfc3339_date_face("2026-0x-15T"), None, "非数字");
        assert_eq!(rfc3339_date_face("2026-03"), None, "过短");
        assert_eq!(rfc3339_date_face(""), None);
    }

    /// FNV-1a 64 标准向量（宽 x 定参；`{h:016x}` 定宽 16 位小写）。
    /// M31 随原语自 dream encode.rs 迁入（断言逐字保留）。
    #[test]
    fn content_hash16_fnv1a_vectors() {
        assert_eq!(content_hash16(""), "cbf29ce484222325");
        assert_eq!(content_hash16("a"), "af63dc4c8601ec8c");
        assert_eq!(content_hash16("foobar"), "85944171f73967e8");
        assert_eq!(content_hash16("会话内容").len(), 16, "定宽 16 hex");
        // 内容差一字节 → 哈希全变（判重键的内容敏感性）
        assert_ne!(content_hash16("内容甲"), content_hash16("内容乙"));
    }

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

    /// 新格式 Changed（spec §A4-2 展示语义与 audit 对照语义的分径点）：
    /// Growth/Rewrite 后最新行内容已非编码时原文——如实返回当前行 +
    /// 指针哈希（不静默对照、不跳过）。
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
    /// owner 门，M18 行级租户隔离，他人库指针不串读）。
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
            "跨 owner 查无行（M18 行级隔离）"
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
