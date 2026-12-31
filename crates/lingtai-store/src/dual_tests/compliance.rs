//! 合规域双后端等价用例（保留 purge/导出/分层抹除）。

use super::harness::*;
use crate::backend::StoreBackend;
use crate::backend::{PurgeCounts, PurgeScope, TranscriptFilter};
use lingtai_types::model::{MemoryStatus, NewEvent, NewHandoff, NewMemory, NewTranscript};
use std::sync::Arc;

/// （与 sqlite.rs
/// `purge_expired_transcripts_semantics` 逐断言等价——PG 独用宿主：
/// at 直改需 sqlx〔harness 的 dyn trait 面〕无同步 conn 口）：
/// 过期 tombstone 化 + active 引用豁免（**双形态**：旧
/// 行 id 指针 + 内容寻址 session_id 指针）+ 水位豁免 + 未到期不动 +
/// 幂等 + list 过滤/unprocessed 排除 + count 同口径。
#[tokio::test]
async fn purge_expired_transcripts_semantics_pg() {
    let Some(c) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，保留清理 PG 用例跳过");
        return;
    };
    let b = &c.store;
    let mut ids = Vec::new();
    for (i, sess) in ["s-normal", "s-cc", "s-refd", "s-unenc", "s-recent"]
        .iter()
        .enumerate()
    {
        ids.push(
            b.upsert_transcript_tristate_timed(&nt(sess, &format!("内容{i}")), None)
                .await
                .unwrap()
                .record
                .id,
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // at 直改（TIMESTAMPTZ）
    let old = "2026-10-19T00:00:00Z";
    let fresh = "2026-11-25T00:00:00Z";
    for (i, id) in ids.iter().enumerate() {
        let at = if i == 4 { fresh } else { old };
        sqlx::query("UPDATE transcripts SET at = $1::timestamptz WHERE id = $2")
            .bind(at)
            .bind(id)
            .execute(&b.pool)
            .await
            .unwrap();
    }
    // 水位 = 第三条 ids[2]（normal/cc/refd 已提炼；unenc/recent 未）
    b.set_dream_state("enc:o:default", &ids[2]).await.unwrap();
    // active 记忆引用第三条（旧行 id 指针）
    let mut m = nm("引用宿主");
    m.status = MemoryStatus::Active;
    m.scope = "personal:default".into();
    m.sources = vec![format!("lt:t:mac1:20261019:{}", ids[2])];
    b.add_memory(&m).await.unwrap();
    // active 记忆引用第二条（内容寻址指针，双形态豁免）
    let mut m_cc = nm("新代指针宿主");
    m_cc.status = MemoryStatus::Active;
    m_cc.scope = "personal:default".into();
    m_cc.sources = vec![format!("lt:t:mac1:s-cc:{}", "ab".repeat(8))];
    b.add_memory(&m_cc).await.unwrap();

    let now = "2026-11-28T12:00:00.000000000Z";
    assert_eq!(
        b.count_expired_transcripts(30, now, "default")
            .await
            .unwrap(),
        1,
        "预警口径：仅 normal 会清"
    );
    assert_eq!(
        b.purge_expired_transcripts_ids(30, 100, now, "default")
            .await
            .unwrap()
            .len(),
        1
    );

    let purged = b.get_transcript(&ids[0]).await.unwrap().unwrap();
    assert_eq!(purged.content, "");
    assert!(purged.purged_at.is_some());
    assert_eq!(purged.machine, "mac1", "元数据留驻");
    for id in &ids[1..] {
        let row = b.get_transcript(id).await.unwrap().unwrap();
        assert!(row.purged_at.is_none(), "{id} 不应被清理");
    }
    // 幂等
    assert_eq!(
        b.purge_expired_transcripts_ids(30, 100, now, "default")
            .await
            .unwrap()
            .len(),
        0
    );
    // list 默认滤 / include 可见
    let listed = b
        .list_transcripts(&TranscriptFilter::default(), 10, 0)
        .await
        .unwrap();
    assert_eq!(listed.len(), 4);
    assert!(listed.iter().all(|t| t.id != ids[0]));
    let f = TranscriptFilter {
        include_purged: true,
        ..TranscriptFilter::default()
    };
    let listed = b.list_transcripts(&f, 10, 0).await.unwrap();
    assert_eq!(listed.len(), 5);
    // unprocessed 排除 purged
    let un = b.unprocessed_transcripts(None, 100, false).await.unwrap();
    assert!(un.iter().all(|t| t.id != ids[0]));
}

/// （与 sqlite.rs `purge_expired_transcripts_ids_form` 逐断言
/// 等价——PG 独用宿主）[`PgStore::purge_expired_transcripts_ids`]：
/// `UPDATE ... RETURNING t.id` 单语句——同谓词同批次同豁免，返回实际
/// tombstone 化行 id 集（保留清理的索引联动消费面）；行确已清；
/// 幂等空集。
#[tokio::test]
async fn purge_expired_transcripts_ids_form_pg() {
    let Some(c) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，ids 形态 PG 用例跳过");
        return;
    };
    let b = &c.store;
    let mut ids = Vec::new();
    for (i, sess) in ["s-ids-a", "s-ids-b", "s-ids-new"].iter().enumerate() {
        ids.push(
            b.upsert_transcript_tristate_timed(&nt(sess, &format!("内容{i}")), None)
                .await
                .unwrap()
                .record
                .id,
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // at 直改（TIMESTAMPTZ）：前两条过期、第三条未到期
    let old = "2026-10-19T00:00:00Z";
    let fresh = "2026-11-25T00:00:00Z";
    for (i, id) in ids.iter().enumerate() {
        let at = if i == 2 { fresh } else { old };
        sqlx::query("UPDATE transcripts SET at = $1::timestamptz WHERE id = $2")
            .bind(at)
            .bind(id)
            .execute(&b.pool)
            .await
            .unwrap();
    }
    // 水位 = 第二条（前两条已提炼；第三条未提炼豁免）
    b.set_dream_state("enc:o:default", &ids[1]).await.unwrap();

    let now = "2026-11-28T12:00:00.000000000Z";
    let purged = b
        .purge_expired_transcripts_ids(30, 100, now, "default")
        .await
        .unwrap();
    assert_eq!(purged.len(), 2, "仅前两条过期且无豁免：{purged:?}");
    assert!(
        purged.contains(&ids[0]) && purged.contains(&ids[1]),
        "{purged:?}"
    );
    assert!(!purged.contains(&ids[2]), "未到期不入 id 集：{purged:?}");
    for id in &purged {
        let row = b.get_transcript(id).await.unwrap().unwrap();
        assert_eq!(row.content, "", "{id} content 清空");
        assert!(row.purged_at.is_some(), "{id} purged_at 落时刻");
    }
    // 幂等空集
    assert!(
        b.purge_expired_transcripts_ids(30, 100, now, "default")
            .await
            .unwrap()
            .is_empty()
    );
}

/// （GDPR full 档段向量的 PG 同构对照）
/// CASCADE 免疫面：`transcript_vectors` 对 transcripts(id) FK ON
/// DELETE CASCADE——`purge_user_data(Full)` 物理删段行后向量行连带清
/// （sqlite 臂 vec0 虚表无 FK 须显式 [`crate::Lingtai::
/// deindex_transcript`]，PG 臂 CASCADE 自愈——本用例锁死该免疫面；
/// tantivy 段文档是门面层清理，与后端正交，sqlite 臂
/// `purge_full_cleans_transcript_vectors_and_segment_index` 锁）。
#[tokio::test]
async fn purge_user_data_full_cascades_transcript_vectors_pg() {
    let Some(c) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，GDPR 段向量 CASCADE PG 用例跳过");
        return;
    };
    let b = &c.store;
    let seg = |owner: &str, sess: &str| NewTranscript {
        owner: owner.into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: sess.into(),
        agent: "claude-code".into(),
        content: "会话段正文".into(),
        untrusted: false,
    };
    let u1a = b
        .upsert_transcript_tristate_timed(&seg("u1", "s-u1-a"), None)
        .await
        .unwrap()
        .record;
    let u1b = b
        .upsert_transcript_tristate_timed(&seg("u1", "s-u1-b"), None)
        .await
        .unwrap()
        .record;
    let u2 = b
        .upsert_transcript_tristate_timed(&seg("u2", "s-u2"), None)
        .await
        .unwrap()
        .record;
    for id in [&u1a.id, &u1b.id, &u2.id] {
        b.transcript_upsert_vec(id, &[0.9, 0.1]).await.unwrap();
    }
    let pool = b.pool.clone();
    let vecs = |pred: &'static str| {
        let q = format!(
            "SELECT COUNT(*) FROM transcript_vectors v \
             JOIN transcripts t ON t.id = v.transcript_id WHERE {pred}"
        );
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(&q)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(vecs("t.owner = 'u1'").await, 2, "前置：u1 两段向量行");

    b.purge_user_data("u1", PurgeScope::Full, "human:admin")
        .await
        .unwrap();

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcripts WHERE owner = 'u1'")
        .fetch_one(&b.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "u1 段行全清");
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcript_vectors")
        .fetch_one(&b.pool)
        .await
        .unwrap();
    assert_eq!(left, 1, "u1 向量行 CASCADE 清、u2 留驻");
    let row = b.get_transcript(&u2.id).await.unwrap().unwrap();
    assert_eq!(row.owner, "u2", "u2 段行不动");
}

/// `tombstone_transcript_sessions` 双后端等价：
/// 按会话键精确清空（content=''、purged_at 落时刻、行/id/元数据留驻）
/// ；幂等（IS NULL 门，重跑 0 且 purged_at 值稳定）；同会话键的他人
/// owner 行与他 machine 行不误伤；不存在的会话键 = 0 非错误；空清单
/// = 0。**保留期清理的两档豁免不适用**（目标是调用方显式会话键非保留期候选
/// ——被 active 记忆引用的行照清，SDD T10 设计分叉）。
#[tokio::test]
async fn tombstone_transcript_sessions_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let r1 = b
            .upsert_transcript_tristate_timed(&nt("docs/a-w001", "甲文档全文"), None)
            .await
            .unwrap()
            .record;
        let r2 = b
            .upsert_transcript_tristate_timed(&nt("docs/b-w001", "乙文档全文"), None)
            .await
            .unwrap()
            .record;
        // 同会话键他人 owner 行 + 同 owner 他 machine 行：键三元组
        // 精确匹配的负例
        let r_other_owner = b
            .upsert_transcript_tristate_timed(&nt_owner("alice", "docs/a-w001", "他人行"), None)
            .await
            .unwrap()
            .record;
        let mut other_machine = nt("docs/a-w001", "他机行");
        other_machine.machine = "mac9".into();
        let r_other_machine = b
            .upsert_transcript_tristate_timed(&other_machine, None)
            .await
            .unwrap()
            .record;
        // 被 active 记忆引用 r1（保留期被引用豁免的对照——本面不豁免）
        let mut m = nm("引用宿主");
        m.status = MemoryStatus::Active;
        m.sources = vec![format!("lt:t:mac1:20261130:{}", r1.id)];
        b.add_memory(&m).await.unwrap();

        assert!(
            b.tombstone_transcript_sessions(
                "default",
                "mac1",
                &[],
                "2026-11-30T00:00:00.000000000Z"
            )
            .await
            .unwrap()
            .is_empty(),
            "[{name}] 空清单 = 空"
        );
        let ids = b
            .tombstone_transcript_sessions(
                "default",
                "mac1",
                &["docs/a-w001".to_string()],
                "2026-11-30T00:00:00.000000000Z",
            )
            .await
            .unwrap();
        assert_eq!(
            ids,
            vec![r1.id.clone()],
            "[{name}] 精确命中一行，返回被 tombstone 的行 id（调用方据此摘索引）"
        );

        let t1 = b.get_transcript(&r1.id).await.unwrap().unwrap();
        assert_eq!(t1.content, "", "[{name}] content 清空");
        assert_eq!(
            t1.purged_at.as_deref(),
            Some("2026-11-30T00:00:00.000000000Z"),
            "[{name}] purged_at 落时刻（RFC3339 串回读）"
        );
        assert_eq!(t1.id, r1.id, "[{name}] 行与 id 留驻");
        assert_eq!(
            (t1.owner.as_str(), t1.machine.as_str()),
            ("default", "mac1")
        );
        // 负例：同键他人 owner / 同 owner 他 machine 不误伤
        let t_o = b.get_transcript(&r_other_owner.id).await.unwrap().unwrap();
        assert!(
            t_o.purged_at.is_none() && !t_o.content.is_empty(),
            "[{name}] 他人 owner 不误伤"
        );
        let t_m = b
            .get_transcript(&r_other_machine.id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            t_m.purged_at.is_none() && !t_m.content.is_empty(),
            "[{name}] 他 machine 不误伤"
        );
        let t2 = b.get_transcript(&r2.id).await.unwrap().unwrap();
        assert!(
            t2.purged_at.is_none() && !t2.content.is_empty(),
            "[{name}]他会话不误伤"
        );

        // 幂等：IS NULL 门——重跑不产出 id 且 purged_at 值稳定
        let ids2 = b
            .tombstone_transcript_sessions(
                "default",
                "mac1",
                &["docs/a-w001".to_string()],
                "2026-12-01T00:00:00.000000000Z",
            )
            .await
            .unwrap();
        assert!(ids2.is_empty(), "[{name}] 已 tombstone 行不再触达");
        assert_eq!(
            b.get_transcript(&r1.id)
                .await
                .unwrap()
                .unwrap()
                .purged_at
                .as_deref(),
            Some("2026-11-30T00:00:00.000000000Z"),
            "[{name}] purged_at 值稳定（不重写）"
        );
        // 不存在的会话键 = 空，非错误
        assert!(
            b.tombstone_transcript_sessions(
                "default",
                "mac1",
                &["docs/none-w001".to_string()],
                "2026-11-30T00:00:00.000000000Z"
            )
            .await
            .unwrap()
            .is_empty(),
            "[{name}] 缺行 = 空"
        );
    }
}

// ---- scope_acl 双后端等价（迁移 v6 + DAO） ----

/// 导出投影双后端等价：personal 判主收
/// **全 status**（四态各一）+ 冒号子树 5 行恰收；他人（u2 / 前缀
/// 边界 u11——裸前缀会把 `personal:u11` 误收）与共享 scope
/// （team:/project:）零混入；transcripts owner 等值恰一行；空用户
/// 空 bundle。与 sqlite inline 同族用例逐断言等价。
#[tokio::test]
async fn export_user_data_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mem = |body: &str, status: MemoryStatus, scope: &str| {
            let mut m = nm(body);
            m.status = status;
            m.scope = scope.into();
            m
        };
        let m_active = b
            .add_memory(&mem("u1 active", MemoryStatus::Active, "personal:u1"))
            .await
            .unwrap();
        let m_pending = b
            .add_memory(&mem("u1 pending", MemoryStatus::Pending, "personal:u1"))
            .await
            .unwrap();
        let m_conflict = b
            .add_memory(&mem("u1 conflict", MemoryStatus::Conflict, "personal:u1"))
            .await
            .unwrap();
        let m_archived = b
            .add_memory(&mem("u1 archived", MemoryStatus::Archived, "personal:u1"))
            .await
            .unwrap();
        let m_subtree = b
            .add_memory(&mem("u1 子树", MemoryStatus::Active, "personal:u1:proj"))
            .await
            .unwrap();
        b.add_memory(&mem("u2 私有", MemoryStatus::Active, "personal:u2"))
            .await
            .unwrap();
        b.add_memory(&mem("前缀边界他人", MemoryStatus::Active, "personal:u11"))
            .await
            .unwrap();
        b.add_memory(&mem("团队共享", MemoryStatus::Active, "team:eng"))
            .await
            .unwrap();
        b.add_memory(&mem("项目共享", MemoryStatus::Active, "project:lingtai"))
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt_owner("u1", "s-u1", "u1 会话内容"), None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt_owner("u2", "s-u2", "u2 会话内容"), None)
            .await
            .unwrap();

        let bundle = b.export_user_data("u1").await.unwrap();
        let mut got: Vec<&str> = bundle.memories.iter().map(|m| m.id.as_str()).collect();
        got.sort_unstable();
        let mut want = vec![
            m_active.id.as_str(),
            m_pending.id.as_str(),
            m_conflict.id.as_str(),
            m_archived.id.as_str(),
            m_subtree.id.as_str(),
        ];
        want.sort_unstable();
        assert_eq!(
            got, want,
            "[{name}] 恰收四态 + 子树 5 行（他人/共享/前缀边界零混入）"
        );
        assert!(
            bundle
                .memories
                .iter()
                .all(|m| m.scope == "personal:u1" || m.scope == "personal:u1:proj"),
            "[{name}] 幸存行 scope 全在 personal:u1 根/子树"
        );
        for st in [
            MemoryStatus::Active,
            MemoryStatus::Pending,
            MemoryStatus::Conflict,
            MemoryStatus::Archived,
        ] {
            assert!(
                bundle.memories.iter().any(|m| m.status == st),
                "[{name}] 全 status 口径：{st:?} 在列"
            );
        }
        assert_eq!(
            bundle.transcripts.len(),
            1,
            "[{name}] transcripts 恰 owner=u1 一行"
        );
        assert_eq!(bundle.transcripts[0].owner, "u1", "[{name}]");
        assert_eq!(bundle.transcripts[0].content, "u1 会话内容", "[{name}]");

        let empty = b.export_user_data("nobody").await.unwrap();
        assert!(
            empty.memories.is_empty() && empty.transcripts.is_empty(),
            "[{name}] 空用户 = 空 bundle"
        );
    }
}

// ---- purge_user_data——分层抹除 + 匿名化 + tombstone ----

/// 夹具：指定 scope/status 的记忆入参。
fn purge_mem(body: &str, status: MemoryStatus, scope: &str) -> NewMemory {
    let mut m = nm(body);
    m.status = status;
    m.scope = scope.into();
    m
}

/// 夹具：给在场记忆追加一版快照（版本行 actor = 入参——update 的
/// 快照语义：actor 是操作者）。
async fn purge_version(b: &Arc<dyn StoreBackend>, id: &str, scope: &str, actor: &str) {
    let m = purge_mem("追加版本后的新行", MemoryStatus::Active, scope);
    b.update_memory(id, &m, actor, "purge-test").await.unwrap();
}

/// 夹具：最小交接单（note 四键齐形态、其余 JSON 列空数组、无父单）。
fn purge_handoff(from: &str, to: &str) -> NewHandoff {
    NewHandoff {
        from_user: from.into(),
        from_machine: None,
        from_agent: None,
        to_user: Some(to.into()),
        to_team: None,
        to_machine: None,
        to_agent: None,
        note: serde_json::json!({
            "state": "purge 测试交接",
            "decisions": [],
            "next_steps": [],
            "pitfalls": [],
        }),
        docs: serde_json::json!([]),
        memory_snapshots: serde_json::json!([]),
        session_refs: serde_json::json!([]),
        parent_handoff_id: None,
    }
}

/// memories 档双后端等价：personal:<u1>
/// 行/versions/vectors 零残留（FK 序验证）；触碰 u1 记忆的边零残留、
/// 他人间边保留；图谱 personal 清（子树同删）、`team:t` 图谱与记忆
/// 行数不变（正面锁）；transcripts 不动（两档边界）；
/// users/user_tokens 行不动；幸存共享记忆版本链匿名化；
/// tombstone counts 与实删数一致、actor=operator；purge 后常规读写
/// 不炸。与 sqlite inline 同族用例逐断言等价。
#[tokio::test]
async fn purge_user_data_memories_scope_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m1 = b
            .add_memory(&purge_mem("u1 主行", MemoryStatus::Active, "personal:u1"))
            .await
            .unwrap();
        let m2 = b
            .add_memory(&purge_mem("u1 次行", MemoryStatus::Active, "personal:u1"))
            .await
            .unwrap();
        let m3 = b
            .add_memory(&purge_mem(
                "u1 子树冲突",
                MemoryStatus::Conflict,
                "personal:u1:proj",
            ))
            .await
            .unwrap();
        let m11 = b
            .add_memory(&purge_mem("u11 边界", MemoryStatus::Active, "personal:u11"))
            .await
            .unwrap();
        let m4 = b
            .add_memory(&purge_mem("u2 甲", MemoryStatus::Active, "personal:u2"))
            .await
            .unwrap();
        let m5 = b
            .add_memory(&purge_mem("u2 乙", MemoryStatus::Active, "personal:u2"))
            .await
            .unwrap();
        let t1 = b
            .add_memory(&purge_mem("团队一", MemoryStatus::Active, "team:t"))
            .await
            .unwrap();
        let t2 = b
            .add_memory(&purge_mem("团队二", MemoryStatus::Active, "team:t"))
            .await
            .unwrap();
        purge_version(b, &m1.id, "personal:u1", "human:u1").await;
        purge_version(b, &t1.id, "team:t", "human:u1").await;
        purge_version(b, &m4.id, "personal:u2", "human:u2").await;
        b.upsert_vector(&m1.id, 2, &[0.1, 0.9]).await.unwrap();
        b.upsert_vector(&m3.id, 2, &[0.2, 0.8]).await.unwrap();
        b.upsert_vector(&t1.id, 2, &[0.3, 0.7]).await.unwrap();
        // 边：u1 内 1 条（随删）+ u2 间 1 条（保留）+ team 1 条（保留）
        seed_edge(b, h._dir.path(), &m1.id, &m2.id).await;
        seed_edge(b, h._dir.path(), &m4.id, &m5.id).await;
        seed_edge(b, h._dir.path(), &t1.id, &t2.id).await;
        let e1 = b.upsert_entity("张三", "personal:u1", None).await.unwrap();
        let e2 = b.upsert_entity("李四", "personal:u1", None).await.unwrap();
        b.insert_relation(&e1, &e2, "协作", &m1.id, "personal:u1")
            .await
            .unwrap();
        // purge 前在 u1 实体上挂一条别名——purge 后
        // counts.entity_aliases ≥1 即证明「别名→关系→实体」FK 删除序
        // 走过（FK
        // 无 CASCADE，不清别名会卡死 entities 的 DELETE 使整个抹除
        // 事务 500；sqlite 侧 e2e 先例 tests/user_export_purge.rs
        // FK 臂）
        b.link_entity_alias(&e1, "zhang-san", "personal:u1", "dream.entity")
            .await
            .unwrap();
        let e3 = b.upsert_entity("王五", "team:t", None).await.unwrap();
        let e4 = b.upsert_entity("赵六", "team:t", None).await.unwrap();
        b.insert_relation(&e3, &e4, "汇报", &t1.id, "team:t")
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt_owner("u1", "s-u1", "u1 会话"), None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt_owner("u2", "s-u2", "u2 会话"), None)
            .await
            .unwrap();
        b.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "username": "u1" }),
        })
        .await
        .unwrap();
        b.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:admin".into(),
            payload: serde_json::json!({ "username": "u1", "is_admin": false }),
        })
        .await
        .unwrap();
        b.append_event(&NewEvent {
            kind: "memory.feedback".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "memory_id": t1.id, "signal": "adopted" }),
        })
        .await
        .unwrap();
        b.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:u2".into(),
            payload: serde_json::json!({ "username": "u2" }),
        })
        .await
        .unwrap();
        // 登录失败两种 payload 形态：错口令行带 username（随抹除改写；actor =
        // anonymous 不是该用户，不动）；无效 token 行不带该键（跳过）
        b.append_event(&NewEvent {
            kind: "user.login_failed".into(),
            actor: "anonymous".into(),
            payload: serde_json::json!({
                "reason": "invalid_credentials",
                "username": "u1",
                "ip": "10.0.0.1",
                "face": "rest",
                "blocked_by": [],
            }),
        })
        .await
        .unwrap();
        // 别人的错口令行：整行原样（ip 只删被抹除者的）
        b.append_event(&NewEvent {
            kind: "user.login_failed".into(),
            actor: "anonymous".into(),
            payload: serde_json::json!({
                "reason": "invalid_credentials",
                "username": "u2",
                "ip": "10.0.0.2",
                "face": "form",
                "blocked_by": [],
            }),
        })
        .await
        .unwrap();
        // 被抹除者自己是操作者、动的是别人（管理员禁用用户那一类事件）：
        // actor 改写，payload.username 是别人的——不动
        b.append_event(&NewEvent {
            kind: "user.disabled".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "username": "u2" }),
        })
        .await
        .unwrap();
        b.append_event(&NewEvent {
            kind: "user.login_failed".into(),
            actor: "anonymous".into(),
            payload: serde_json::json!({
                "reason": "invalid_token",
                "count": 3,
                "token_fingerprint": "abcd",
            }),
        })
        .await
        .unwrap();
        // 内嵌面（#116）：应用事件形态——actor 列与 payload.$.actor 同为
        // 操作者、payload.$.reason 是调用方自由文本
        b.append_event(&NewEvent {
            kind: "memory.edit_applied".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({
                "proposal_id": "p1",
                "target_id": t1.id,
                "actor": "human:u1",
                "target_pinned": false,
                "expected_target_pinned": null,
                "reason": "review batch 的自定义原文",
            }),
        })
        .await
        .unwrap();
        // 状态事件形态：只带 reason（approved/invalidated 族）
        b.append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "memory_id": t1.id, "reason": "放行：流程允许" }),
        })
        .await
        .unwrap();
        // reason 为 JSON null：键在但无信息量——两后端同跳过、不造占位
        b.append_event(&NewEvent {
            kind: "memories.invalidated".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "memory_id": t1.id, "reason": null }),
        })
        .await
        .unwrap();
        // G4 白名单新 kind：payload.username = u1、操作者是超管（actor 列
        // 不是 u1——payload 键判主命中的形态）
        b.append_event(&NewEvent {
            kind: "user.login_code_issued".into(),
            actor: "human:admin".into(),
            payload: serde_json::json!({ "username": "u1", "path": "/app" }),
        })
        .await
        .unwrap();
        b.create_user("u1", &"a".repeat(64), false, None)
            .await
            .unwrap();
        b.create_user("u2", &"b".repeat(64), false, None)
            .await
            .unwrap();

        let counts = b
            .purge_user_data("u1", PurgeScope::Memories, "human:admin")
            .await
            .unwrap();
        assert_eq!(
            counts,
            PurgeCounts {
                memories: 3,
                versions: 1,
                vectors: 2,
                edges: 1,
                entities: 2,
                entity_relations: 1,
                // purge 前挂的别名行一并清——≥1 即 FK
                // 删除序证明（修复前此形态卡死整个事务）
                entity_aliases: 1,
                transcripts: 0,
                handoffs: 0,
                events_anonymized: 9,
                surviving_versions_anonymized: 1,
            },
            "[{name}] counts 与实删数一致（events 9 = actor 改写 3 + payload 键改写 2 + 内嵌面 4）"
        );

        let bundle = b.export_user_data("u1").await.unwrap();
        assert!(
            bundle.memories.is_empty(),
            "[{name}] personal:<u1> 记忆零残留"
        );
        assert_eq!(
            bundle.transcripts.len(),
            1,
            "[{name}] memories 档不动 transcripts"
        );
        assert_eq!(
            b.export_user_data("u2").await.unwrap().memories.len(),
            2,
            "[{name}] 他人记忆不动"
        );
        assert!(
            b.get_memory_quiet(&m11.id).await.unwrap().is_some(),
            "[{name}] 前缀边界 personal:u11 不误删"
        );
        assert!(b.get_memory_quiet(&t1.id).await.unwrap().is_some());
        assert!(b.get_memory_quiet(&t2.id).await.unwrap().is_some());
        assert!(b.list_versions(&m1.id).await.unwrap().is_empty());
        assert!(b.list_versions(&m2.id).await.unwrap().is_empty());
        assert!(b.list_versions(&m3.id).await.unwrap().is_empty());
        let tv = b.list_versions(&t1.id).await.unwrap();
        assert_eq!(tv.len(), 1);
        assert_eq!(
            tv[0].1, "human:purged:bb82030d",
            "[{name}] 幸存版本链 actor 匿名化"
        );
        assert_eq!(
            tv[0].2.as_deref(),
            Some("purged"),
            "[{name}] 幸存版本链 reason 列（操作者原文）改占位"
        );
        assert_eq!(
            b.list_versions(&m4.id).await.unwrap()[0].1,
            "human:u2",
            "[{name}] 他人版本链不动"
        );
        let vids: Vec<String> = b
            .get_all_vectors()
            .await
            .unwrap()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        assert!(
            !vids.contains(&m1.id) && !vids.contains(&m3.id),
            "[{name}] u1 向量零残留"
        );
        assert!(vids.contains(&t1.id), "[{name}] team 向量保留");
        for id in [&m1.id, &m2.id] {
            assert_eq!(
                edges_touching(b, h._dir.path(), id).await,
                0,
                "[{name}] 触达 u1 记忆的边零残留"
            );
        }
        assert_eq!(
            edges_touching(b, h._dir.path(), &m4.id).await,
            1,
            "[{name}] 他人间边保留"
        );
        assert_eq!(
            edges_touching(b, h._dir.path(), &t1.id).await,
            1,
            "[{name}] team 边保留"
        );
        assert!(
            b.entities_for("personal:u1", None)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] personal 实体零残留"
        );
        assert!(
            b.relations_from_entities("personal:u1", &[e1.clone(), e2.clone()], 1)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] personal:<u1> entity_relations 零残留"
        );
        assert!(
            b.list_entity_aliases("personal:u1", None)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] personal:<u1> 别名零残留（挂过别名的 purge 后清干净）"
        );
        assert_eq!(
            b.entities_for("team:t", None).await.unwrap().len(),
            2,
            "[{name}] team:t 实体不动"
        );
        assert_eq!(
            b.relations_from_entities("team:t", &[e3.clone(), e4.clone()], 1)
                .await
                .unwrap()
                .len(),
            1,
            "[{name}] team:t 图谱不动"
        );
        let created = b.list_events_by_kind("user.created", 10).await.unwrap();
        let u1_rows: Vec<_> = created
            .iter()
            .filter(|e| {
                e.payload.get("username").and_then(|v| v.as_str()) == Some("human:purged:bb82030d")
            })
            .collect();
        assert_eq!(
            u1_rows.len(),
            2,
            "[{name}] u1 的 user.created 两行 payload.username 均改 purged 形态"
        );
        assert!(
            u1_rows.iter().any(|e| e.actor == "human:purged:bb82030d"),
            "[{name}] actor=human:u1 行 actor 同改"
        );
        assert!(
            u1_rows.iter().any(|e| e.actor == "human:admin"),
            "[{name}] actor=human:admin 行 actor 不动（payload.username 键判主）"
        );
        let admin_row = u1_rows
            .iter()
            .find(|e| e.actor == "human:admin")
            .expect("[{name}] payload 带 is_admin 的行在场");
        assert_eq!(
            admin_row.payload.get("is_admin"),
            Some(&serde_json::json!(false)),
            "[{name}] 白名单改写只动 username 键（其余键原样）"
        );
        let failed = b
            .list_events_by_kind("user.login_failed", 10)
            .await
            .unwrap();
        let cred = failed
            .iter()
            .find(|e| e.payload["username"] == "human:purged:bb82030d")
            .expect("[{name}] 被抹除者的错口令登录失败行在场");
        assert_eq!(
            cred.payload["username"], "human:purged:bb82030d",
            "[{name}] user.login_failed 错口令行的 username 随抹除改写"
        );
        assert_eq!(cred.actor, "anonymous", "[{name}] actor 不是该用户——不动");
        assert!(
            cred.payload.get("ip").is_none(),
            "[{name}] user.login_failed 错口令行的 ip 键随抹除删除（客户端地址是个人数据）"
        );
        assert_eq!(
            cred.payload["reason"], "purged",
            "[{name}] 白名单行的 reason 键随抹除改占位（服务端枚举也是关于被抹除者的处置记录）"
        );
        assert_eq!(
            cred.payload["face"], "rest",
            "[{name}] 除 username/ip/reason 外的键原样"
        );
        assert_eq!(
            cred.payload["blocked_by"],
            serde_json::json!([]),
            "[{name}] 数组键原样"
        );
        let other = failed
            .iter()
            .find(|e| e.payload["username"] == "u2")
            .expect("[{name}] 别人的错口令登录失败行在场");
        assert_eq!(
            other.payload,
            serde_json::json!({
                "reason": "invalid_credentials",
                "username": "u2",
                "ip": "10.0.0.2",
                "face": "form",
                "blocked_by": [],
            }),
            "[{name}] 别人的错口令行整行原样：username 与 ip 都不是被抹除者的"
        );
        let token = failed
            .iter()
            .find(|e| e.payload["reason"] == "invalid_token")
            .expect("[{name}] 无效 token 登录失败行在场");
        assert_eq!(
            token.payload["count"], 3,
            "[{name}] 不带 username 键的行不被改写"
        );
        assert!(
            token.payload.get("username").is_none(),
            "[{name}] 不带 username 键的行没有被补上 username"
        );
        // 被抹除者自己是操作者、动的是别人：actor 改写，payload.username 不动
        let disabled = b.list_events_by_kind("user.disabled", 10).await.unwrap();
        assert_eq!(disabled.len(), 1);
        assert_eq!(
            disabled[0].actor, "human:purged:bb82030d",
            "[{name}] actor 是被抹除者——改写"
        );
        assert_eq!(
            disabled[0].payload,
            serde_json::json!({ "username": "u2" }),
            "[{name}] payload.username 是别人——整份 payload 不动"
        );
        let fb = b.list_events_by_kind("memory.feedback", 10).await.unwrap();
        assert_eq!(fb.len(), 1);
        assert_eq!(fb[0].actor, "human:purged:bb82030d");
        assert_eq!(
            fb[0].payload.get("memory_id").and_then(|v| v.as_str()),
            Some(t1.id.as_str()),
            "[{name}] memory.feedback payload.memory_id 不动"
        );
        // 内嵌面（#116）：应用事件 payload.$.actor 改哈希、$.reason 改占位
        let applied = b
            .list_events_by_kind("memory.edit_applied", 10)
            .await
            .unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(
            applied[0].actor, "human:purged:bb82030d",
            "[{name}] 应用事件 actor 列改写"
        );
        assert_eq!(
            applied[0].payload["actor"], "human:purged:bb82030d",
            "[{name}] payload 内嵌 $.actor（值谓词 = human:<u>）改哈希形态"
        );
        assert_eq!(
            applied[0].payload["reason"], "purged",
            "[{name}] payload 内嵌 $.reason（调用方原文）改占位"
        );
        assert_eq!(
            applied[0].payload["proposal_id"], "p1",
            "[{name}] 应用事件其余键原样"
        );
        let approved = b
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert_eq!(approved.len(), 1);
        assert_eq!(
            approved[0].payload["reason"], "purged",
            "[{name}] 状态事件 $.reason（只带 reason 的形态）改占位"
        );
        let invalidated = b
            .list_events_by_kind("memories.invalidated", 10)
            .await
            .unwrap();
        assert_eq!(
            invalidated[0].payload["reason"],
            serde_json::Value::Null,
            "[{name}] reason 为 JSON null 的行不造占位（键在但无信息量，两后端同跳过）"
        );
        let code = b
            .list_events_by_kind("user.login_code_issued", 10)
            .await
            .unwrap();
        assert_eq!(
            code[0].payload["username"], "human:purged:bb82030d",
            "[{name}] G4 新白名单 kind（login_code_issued）payload.username 改写"
        );
        assert_eq!(
            code[0].actor, "human:admin",
            "[{name}] login_code_issued actor 列是操作超管——不动"
        );
        assert_eq!(
            code[0].payload["path"], "/app",
            "[{name}] login_code_issued 其余键原样"
        );
        assert_eq!(
            created.iter().filter(|e| e.actor == "human:u2").count(),
            1,
            "[{name}] 他人事件不动"
        );
        let ts = b.list_events_by_kind("user.purged", 10).await.unwrap();
        assert_eq!(ts.len(), 1);
        assert_eq!(
            ts[0].actor, "human:admin",
            "[{name}] tombstone actor = 操作超管"
        );
        assert_eq!(
            ts[0].payload.get("scope"),
            Some(&serde_json::json!("memories"))
        );
        assert_eq!(
            ts[0].payload.get("username_purged"),
            Some(&serde_json::json!("human:purged:bb82030d"))
        );
        assert_eq!(
            ts[0].payload.get("counts"),
            Some(&serde_json::json!({
                "memories": 3, "versions": 1, "vectors": 2, "edges": 1,
                "entities": 2, "entity_relations": 1, "entity_aliases": 1,
                "transcripts": 0, "handoffs": 0,
                "events_anonymized": 9, "surviving_versions_anonymized": 1,
            })),
            "[{name}] tombstone counts 十一键与实删数一致"
        );
        // FK 序验证：purge 后常规读写不炸
        let _tid = b
            .issue_token("u2", &"e".repeat(64), "post-purge", None)
            .await
            .unwrap();
        let u = b
            .find_user_by_token_hash(&"e".repeat(64))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(u.username, "u2");
        let fresh = b
            .add_memory(&purge_mem("purge 后新写", MemoryStatus::Active, "team:t"))
            .await
            .unwrap();
        purge_version(b, &fresh.id, "team:t", "human:admin").await;
        assert_eq!(
            b.list_versions(&fresh.id).await.unwrap().len(),
            1,
            "[{name}] purge 后新写 + 版本快照照常"
        );
        assert!(
            b.get_user("u1").await.unwrap().is_some(),
            "[{name}] users 行不动"
        );
        assert_eq!(
            b.list_tokens("u1").await.unwrap().len(),
            1,
            "[{name}] user_tokens 行不动"
        );
        assert!(
            b.find_user_by_token_hash(&"a".repeat(64))
                .await
                .unwrap()
                .is_some()
        );
    }
}

/// full 档双后端等价：+transcripts 恰
/// owner=u1 清（u2 不动）+handoffs 双向清（纯他人交接保留）；幂等
/// 重跑全计数 0、tombstone 再落、已是 purged 形态不重算。与 sqlite
/// inline 同族用例逐断言等价。
#[tokio::test]
async fn purge_user_data_full_scope_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.add_memory(&purge_mem("u1 唯一", MemoryStatus::Active, "personal:u1"))
            .await
            .unwrap();
        b.add_memory(&purge_mem("u2 私有", MemoryStatus::Active, "personal:u2"))
            .await
            .unwrap();
        let t1 = b
            .add_memory(&purge_mem("团队宿主", MemoryStatus::Active, "team:t"))
            .await
            .unwrap();
        purge_version(b, &t1.id, "team:t", "human:u1").await;
        b.upsert_transcript_tristate_timed(&nt_owner("u1", "s-u1", "u1 会话"), None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt_owner("u2", "s-u2", "u2 会话"), None)
            .await
            .unwrap();
        let a1 = b.create_handoff(&purge_handoff("u1", "u2")).await.unwrap();
        b.create_handoff(&purge_handoff("u2", "u1")).await.unwrap();
        // 纯他人交接单 b 以被 u1 抹除的 a1 为父（parent 是
        // 审计元数据引用）→ purge 须置空 b 的父引用而非被 FK 卡死
        let mut b_new = purge_handoff("u2", "u3");
        b_new.parent_handoff_id = Some(a1.id.clone());
        let hb = b.create_handoff(&b_new).await.unwrap();
        b.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "username": "u1" }),
        })
        .await
        .unwrap();
        b.create_user("u1", &"c".repeat(64), false, None)
            .await
            .unwrap();

        let counts = b
            .purge_user_data("u1", PurgeScope::Full, "human:admin")
            .await
            .unwrap();
        assert_eq!(
            counts,
            PurgeCounts {
                memories: 1,
                transcripts: 1,
                handoffs: 2,
                events_anonymized: 1,
                surviving_versions_anonymized: 1,
                ..PurgeCounts::default()
            },
            "[{name}] full 档 = memories 档全部 + transcripts + handoffs（双向）"
        );
        let bundle = b.export_user_data("u1").await.unwrap();
        assert!(
            bundle.memories.is_empty() && bundle.transcripts.is_empty(),
            "[{name}] full 档 u1 记忆与转录全清"
        );
        assert_eq!(
            b.export_user_data("u2").await.unwrap().transcripts.len(),
            1,
            "[{name}] u2 transcripts 不动"
        );
        let all = b.list_handoffs_all(&[]).await.unwrap();
        assert_eq!(all.len(), 1, "[{name}] 纯他人交接保留");
        assert_eq!(
            (all[0].from_user.as_str(), all[0].to_user.as_deref()),
            ("u2", Some("u3"))
        );
        assert_eq!(
            all[0].id, hb.id,
            "[{name}] 幸存交接单 = 引用了被抹除父单的 b"
        );
        assert_eq!(
            all[0].parent_handoff_id, None,
            "[{name}] 幸存交接单的父引用置空（悬空容忍家族），purge 不被 FK 卡死"
        );
        assert!(
            b.list_handoffs("u1", &[], "all", &[])
                .await
                .unwrap()
                .is_empty(),
            "[{name}] u1 双向交接全清"
        );
        let created = b.list_events_by_kind("user.created", 10).await.unwrap();
        assert_eq!(
            (
                created[0].actor.as_str(),
                created[0].payload.get("username")
            ),
            (
                "human:purged:bb82030d",
                Some(&serde_json::json!("human:purged:bb82030d"))
            ),
            "[{name}] actor 与 payload.username 双改"
        );

        let again = b
            .purge_user_data("u1", PurgeScope::Full, "human:admin")
            .await
            .unwrap();
        assert_eq!(
            again,
            PurgeCounts::default(),
            "[{name}] 幂等重跑对空集操作 = 各计数全 0"
        );
        assert_eq!(
            b.list_events_by_kind("user.purged", 10)
                .await
                .unwrap()
                .len(),
            2,
            "[{name}] 幂等重跑 tombstone 再落一条"
        );
        let created2 = b.list_events_by_kind("user.created", 10).await.unwrap();
        assert_eq!(
            created2[0].actor, "human:purged:bb82030d",
            "[{name}] 已是 purged 形态不重算（幂等重跑后值稳定）"
        );
        assert_eq!(
            created2[0].payload.get("username"),
            Some(&serde_json::json!("human:purged:bb82030d"))
        );
        assert!(
            b.get_user("u1").await.unwrap().is_some(),
            "[{name}] users 行不动"
        );
        assert_eq!(
            b.list_tokens("u1").await.unwrap().len(),
            1,
            "[{name}] user_tokens 行不动"
        );
    }
}

/// purge 清 gen_cache L0 摘要缓存与
/// dream_state per-owner 水位键（两档均清——L0 摘要与水位都随 owner
/// 走，不分档）：u1 键族零残留（enc:o:<u> 精确 + `:t:` 会话子键 +
/// pf/lk/ent:o:<u>）；他人（u2 / 前缀边界 u11）与团队命名空间
/// （pf:o:team:eng 等）及非 per-owner 族（历史遗留的 feedback_cursor
/// 全局键）保留；幂等重跑零残留照旧。与 sqlite inline 同族用例逐断言等价。
/// gen_cache DAO 已随 L0 退役删除（批 H）：种行/断言改直 SQL 夹具
/// （[`seed_gen_cache`]/[`gen_cache_present`]——表停写不删、purge 级联
/// 仍对该表生效，断言原样保留）。
#[tokio::test]
async fn purge_user_data_clears_gen_cache_and_dream_state_owner_keys_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let dir = h._dir.path();
        async fn seed_u1(b: &Arc<dyn StoreBackend>, dir: &std::path::Path) {
            seed_gen_cache(b, dir, "l0:o=u1:s=0:l=0").await;
            seed_gen_cache(b, dir, "l0:o=u1:s=8:l=15").await;
            b.set_dream_state("enc:o:u1", "42").await.unwrap();
            b.set_dream_state("enc:o:u1:t:mac-1:s-9", "hash-u1")
                .await
                .unwrap();
            b.set_dream_state("pf:o:u1", "2026-01-01T00:00:00Z")
                .await
                .unwrap();
            b.set_dream_state("lk:o:u1", "wm-u1").await.unwrap();
            b.set_dream_state("ent:o:u1", "wm-u1").await.unwrap();
        }
        async fn assert_residue(
            b: &Arc<dyn StoreBackend>,
            dir: &std::path::Path,
            name: &str,
            stage: &str,
        ) {
            assert!(
                !gen_cache_present(b, dir, "l0:o=u1:s=0:l=0").await
                    && !gen_cache_present(b, dir, "l0:o=u1:s=8:l=15").await,
                "[{name}] {stage}：u1 的 gen_cache L0 摘要键零残留"
            );
            for k in [
                "enc:o:u1",
                "enc:o:u1:t:mac-1:s-9",
                "pf:o:u1",
                "lk:o:u1",
                "ent:o:u1",
            ] {
                assert!(
                    b.get_dream_state(k).await.unwrap().is_none(),
                    "[{name}] {stage}：u1 的 dream_state 键 {k} 零残留"
                );
            }
        }
        async fn assert_others(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, name: &str) {
            assert!(gen_cache_present(b, dir, "l0:o=u2:s=0:l=0").await);
            assert!(
                gen_cache_present(b, dir, "l0:o=u11:s=0:l=0").await,
                "[{name}] 前缀边界 l0:o=u11 不误删"
            );
            for (k, v) in [
                ("enc:o:u2", "7"),
                ("pf:o:u2", "wm-u2"),
                ("lk:o:u2", "wm-u2"),
                ("ent:o:u2", "wm-u2"),
                ("enc:o:u11", "9"),
                ("pf:o:team:eng", "wm-team"),
                ("lk:o:team:eng", "wm-team"),
                ("ent:o:team:eng", "wm-team"),
                ("feedback_cursor", "01ABC"),
            ] {
                assert_eq!(
                    b.get_dream_state(k).await.unwrap().as_deref(),
                    Some(v),
                    "[{name}] 他人/团队/非 per-owner 键 {k} 保留"
                );
            }
        }
        seed_u1(b, dir).await;
        seed_gen_cache(b, dir, "l0:o=u11:s=0:l=0").await;
        seed_gen_cache(b, dir, "l0:o=u2:s=0:l=0").await;
        b.set_dream_state("enc:o:u2", "7").await.unwrap();
        b.set_dream_state("pf:o:u2", "wm-u2").await.unwrap();
        b.set_dream_state("lk:o:u2", "wm-u2").await.unwrap();
        b.set_dream_state("ent:o:u2", "wm-u2").await.unwrap();
        b.set_dream_state("enc:o:u11", "9").await.unwrap();
        b.set_dream_state("pf:o:team:eng", "wm-team").await.unwrap();
        b.set_dream_state("lk:o:team:eng", "wm-team").await.unwrap();
        b.set_dream_state("ent:o:team:eng", "wm-team")
            .await
            .unwrap();
        b.set_dream_state("feedback_cursor", "01ABC").await.unwrap();

        // memories 档即清（不分档）
        b.purge_user_data("u1", PurgeScope::Memories, "human:admin")
            .await
            .unwrap();
        assert_residue(b, dir, name, "memories 档").await;
        assert_others(b, dir, name).await;
        // full 档同清：重播种后再 purge 验证两档一致
        seed_u1(b, dir).await;
        b.purge_user_data("u1", PurgeScope::Full, "human:admin")
            .await
            .unwrap();
        assert_residue(b, dir, name, "full 档").await;
        assert_others(b, dir, name).await;
        // 幂等重跑：零残留照旧、保留面不动
        b.purge_user_data("u1", PurgeScope::Memories, "human:admin")
            .await
            .unwrap();
        assert_residue(b, dir, name, "幂等重跑").await;
        assert_others(b, dir, name).await;
    }
}

/// 保留期「被引用豁免」只认**元素级精确**的 `lt:t:` 指针（双后端逐断言
/// 等价）：合法两形态（旧行 id 指针、内容寻址指针）照旧豁免；四种形似
/// 而非的引用不再豁免——①元素含 `:<session_id>:` 但没有 `lt:t:` 前缀
/// （不以 `lt:` 打头，写面不拦）；②`LT:t:` 大小写变体（写面判定区分
/// 大小写，不拦）；③行 id 恰被切断分布在相邻两个元素之间；④session id
/// 里的 `_` 被当成单字符通配（`s_under` 对上 `sXunder`）。改前 ①②③ 在
/// sqlite 上整列 LIKE 命中、④ 在两后端的 LIKE 模式下命中——持有者引用
/// 的那条转录免于清理。
#[tokio::test]
async fn retention_exemption_requires_exact_lt_t_pointer_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 七条过期行同属 default owner；造行序 = ULID 时序（2ms 间隔——
        // 水位比较依赖 id 序 = 生成序）
        let mut ids = Vec::new();
        for (i, sess) in [
            "s-by-id",
            "s-by-session",
            "s-bare",
            "s-no-prefix",
            "s-upper",
            "s-split",
            "s_under",
        ]
        .iter()
        .enumerate()
        {
            ids.push(
                b.upsert_transcript_tristate_timed(
                    &nt(sess, &format!("内容{i}")),
                    Some("2026-10-19T00:00:00Z"),
                )
                .await
                .unwrap()
                .record
                .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // 水位盖过全部行（已提炼——排除「未提炼」豁免的干扰）
        b.set_dream_state("enc:o:default", ids.last().unwrap())
            .await
            .unwrap();

        // 合法两形态：照旧豁免
        let mut m = nm_scope("旧行 id 指针", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec![format!("lt:t:mac1:20261019:{}", ids[0])];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("内容寻址指针", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["lt:t:mac1:s-by-session:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();

        // 形似而非的四种引用：不豁免
        let mut m = nm_scope("无 lt:t: 前缀", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["x:mac1:s-no-prefix:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("大小写变体", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["LT:t:mac1:s-upper:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("行 id 跨元素切断", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["lt:t:mac1".to_string(), format!("x{}", ids[5])];
        b.add_memory(&m).await.unwrap();
        let mut m = nm_scope("下划线不当通配", "personal:default");
        m.status = MemoryStatus::Active;
        m.sources = vec!["lt:t:mac1:sXunder:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();

        let now = "2026-11-28T12:00:00.000000000Z";
        assert_eq!(
            b.count_expired_transcripts(30, now, "default")
                .await
                .unwrap(),
            5,
            "{name}：预警口径——只有两条合法指针豁免"
        );
        assert_eq!(
            b.purge_expired_transcripts_ids(30, 100, now, "default")
                .await
                .unwrap()
                .len(),
            5,
            "{name}：清理口径同预警"
        );
        for (i, why) in [(0, "旧行 id 指针"), (1, "内容寻址指针")] {
            let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
            assert!(
                row.purged_at.is_none() && !row.content.is_empty(),
                "{name}：{why} 豁免"
            );
        }
        for (i, why) in [
            (2, "无引用"),
            (3, "无 lt:t: 前缀"),
            (4, "LT:t: 大小写变体"),
            (5, "行 id 跨元素切断"),
            (6, "下划线不当通配"),
        ] {
            let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
            assert!(
                row.purged_at.is_some() && row.content.is_empty(),
                "{name}：{why} 不豁免"
            );
        }
    }
}

/// 保留期「被引用豁免」按属主绑定（双后端逐断言等价）：引用行必须落在
/// 转录属主自己的库——`scope_of_owner(t.owner, default_user)` 或其三段
/// 子 scope。改前任何 scope 的 active 引用都能豁免任何 owner 的转录。
/// 第二阶段同一库换 `default_user = "dan"`：owner `"default"` 的转录不再被
/// `personal:default` 族豁免；第三阶段是它的正向对照——`personal:dan` 里的
/// 引用豁免 owner `"default"` 的新转录，换回 `"default"` 就不豁免。
#[tokio::test]
async fn retention_exemption_binds_to_transcript_owner_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // (转录 owner, session, 引用行 scope, default_user = "default" 时豁免)
        let table: [(&str, &str, &str, bool); 9] = [
            ("default", "s-own", "personal:default", true),
            ("default", "s-sub", "personal:default:proj", true),
            ("default", "s-other", "personal:bob", false),
            ("default", "s-proj", "project:default", false),
            ("default", "s-team", "team:default", false),
            ("alice", "s-alice", "personal:alice", true),
            ("default", "s-prefix", "personal:defaultx", false),
            ("b_ob", "s-literal", "personal:b_ob", true),
            ("b_ob", "sXwild", "personal:bXob", false),
        ];
        // 造行序 = ULID 时序（2ms 间隔——水位比较依赖 id 序 = 生成序）
        let mut ids = Vec::new();
        for (i, (owner, sess, _, _)) in table.iter().enumerate() {
            ids.push(
                b.upsert_transcript_tristate_timed(
                    &nt_owner(owner, sess, &format!("内容{i}")),
                    Some("2026-10-19T00:00:00Z"),
                )
                .await
                .unwrap()
                .record
                .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        for (i, (_, sess, scope, _)) in table.iter().enumerate() {
            let mut m = nm_scope(&format!("引用{i}"), scope);
            m.status = MemoryStatus::Active;
            m.sources = vec![format!("lt:t:mac1:{sess}:0123456789abcdef")];
            b.add_memory(&m).await.unwrap();
        }
        // 水位盖过每个 owner 的最后一条行（已提炼——排除「未提炼」豁免的干扰）
        for owner in ["default", "alice", "b_ob"] {
            let last = table.iter().rposition(|(o, _, _, _)| *o == owner).unwrap();
            b.set_dream_state(&format!("enc:o:{owner}"), &ids[last])
                .await
                .unwrap();
        }

        // 第一阶段：default_user = "default"
        let now = "2026-11-28T12:00:00.000000000Z";
        assert_eq!(
            b.count_expired_transcripts(30, now, "default")
                .await
                .unwrap(),
            5,
            "{name}：预警口径——他人库 / 非 personal / 前缀包含 / 下划线通配对照的引用不豁免"
        );
        let purged = b
            .purge_expired_transcripts_ids(30, 100, now, "default")
            .await
            .unwrap();
        assert_eq!(purged.len(), 5, "{name}：清理口径同预警");
        let purged: std::collections::HashSet<&str> = purged.iter().map(String::as_str).collect();
        for (i, (_, _, scope, exempt)) in table.iter().enumerate() {
            let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
            assert_eq!(
                purged.contains(ids[i].as_str()),
                !*exempt,
                "{name}：第 {i} 行（{scope}）"
            );
            if *exempt {
                assert!(
                    row.purged_at.is_none() && !row.content.is_empty(),
                    "{name}：第 {i} 行豁免"
                );
            } else {
                assert!(
                    row.purged_at.is_some() && row.content.is_empty(),
                    "{name}：第 {i} 行被清"
                );
            }
        }

        // 第二阶段：同一库换 default_user = "dan"——owner "default" 的转录
        // 只被 personal:dan 族豁免：第 0、1 行的引用行不再算数
        let purged = b
            .purge_expired_transcripts_ids(30, 100, now, "dan")
            .await
            .unwrap();
        assert_eq!(purged.len(), 2, "{name}：第二阶段只清 owner default 的两条");
        assert!(
            purged.contains(&ids[0]) && purged.contains(&ids[1]),
            "{name}：被清的是第 0、1 行：{purged:?}"
        );
        for i in [5usize, 7] {
            let row = b.get_transcript(&ids[i]).await.unwrap().unwrap();
            assert!(
                row.purged_at.is_none() && !row.content.is_empty(),
                "{name}：第二阶段第 {i} 行（具名 owner）仍豁免"
            );
        }
        assert_eq!(
            b.purge_expired_transcripts_ids(30, 100, now, "dan")
                .await
                .unwrap()
                .len(),
            0,
            "{name}：幂等"
        );
        assert_eq!(
            b.count_expired_transcripts(30, now, "dan").await.unwrap(),
            0
        );

        // 第三阶段：新落一条 owner "default" 的过期转录，引用行在
        // personal:dan（水位抬到它）——default_user = "dan" 时豁免
        std::thread::sleep(std::time::Duration::from_millis(2));
        let dan = b
            .upsert_transcript_tristate_timed(
                &nt_owner("default", "s-dan", "内容dan"),
                Some("2026-10-19T00:00:00Z"),
            )
            .await
            .unwrap()
            .record
            .id;
        let mut m = nm_scope("引用dan", "personal:dan");
        m.status = MemoryStatus::Active;
        m.sources = vec!["lt:t:mac1:s-dan:0123456789abcdef".to_string()];
        b.add_memory(&m).await.unwrap();
        b.set_dream_state("enc:o:default", &dan).await.unwrap();
        assert_eq!(
            b.count_expired_transcripts(30, now, "dan").await.unwrap(),
            0,
            "{name}：第三阶段——personal:dan 的引用豁免 owner default 的转录"
        );
        assert_eq!(
            b.purge_expired_transcripts_ids(30, 100, now, "dan")
                .await
                .unwrap()
                .len(),
            0,
            "{name}：第三阶段清理口径同预警"
        );
        assert_eq!(
            b.count_expired_transcripts(30, now, "default")
                .await
                .unwrap(),
            1,
            "{name}：第三阶段——default_user = \"default\" 时 personal:dan 是他人的库，不豁免"
        );
    }
}
