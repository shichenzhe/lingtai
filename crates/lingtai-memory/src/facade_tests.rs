//! 记忆域门面的单元用例（从 `facade.rs` 拆出，生产面留在原处）。

use std::sync::Arc;

use lingtai_search::index::MemFilter;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript, TranscriptRecord};

use super::Lingtai;

fn nm(body: &str) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("构建约定".into()),
        body: body.into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec!["fe".into()],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

#[tokio::test]
async fn facade_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
    assert_eq!(
        lt.get(&m.id).await.unwrap().map(|g| g.id),
        Some(m.id.clone())
    );

    let hits = lt.search("pnpm 依赖", &MemFilter::default(), 10).unwrap();
    assert!(hits.iter().any(|h| h.id == m.id));

    // 无空格中文多词查询（jieba 切出多个 token → 短语查询，依赖位置索引）
    let phrase = lt.search("安装依赖", &MemFilter::default(), 10).unwrap();
    assert!(phrase.iter().any(|h| h.id == m.id));

    // limit=0 在入口被钳为 1：断言不 panic（命中 0 或 1 均可）
    let clamped = lt.search("pnpm", &MemFilter::default(), 0).unwrap();
    assert!(clamped.len() <= 1);
}

/// 写入门面的 occurred_at 归一单点：带偏移入参落库为 UTC Z 纳秒定长
/// 串；缺省取创建时刻；非法形态 Invalid 上抛（不静默落缺省）。
#[tokio::test]
async fn add_normalizes_occurred_at_and_defaults_to_now() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let dated = lt
        .add(NewMemory {
            occurred_at: Some("2024-03-12T09:00:00+08:00".into()),
            ..nm("去年三月上线了网关限流")
        })
        .await
        .unwrap();
    assert_eq!(
        dated.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "归一落库"
    );
    let plain = lt.add(nm("不带发生时间的普通记忆正文")).await.unwrap();
    assert_eq!(plain.occurred_at, plain.created_at, "缺省 = 创建时刻");
    let err = lt
        .add(NewMemory {
            occurred_at: Some("not-a-date".into()),
            ..nm("发生时间格式错误的记忆正文")
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            err.downcast_ref::<lingtai_types::model::CoreError>(),
            Some(lingtai_types::model::CoreError::Invalid(_))
        ),
        "非法形态应 Invalid：{err:#}"
    );
    let rows = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "非法写入不留行");
}

/// 更新路径不经门面归一（编辑面 handler 归一的既有口径）：`None` =
/// 保留旧值，`Some` = 按给定串**原样**设值（入参是已归一的定宽串）。
#[tokio::test]
async fn update_keeps_occurred_at_unless_given() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = lt
        .add(NewMemory {
            occurred_at: Some("2024-03-12T01:00:00Z".into()),
            ..nm("带发生时间的原始正文内容")
        })
        .await
        .unwrap();
    let kept = lt
        .update(&m.id, &nm("只改正文的更新内容足够长"), "human:hjx", "edit")
        .await
        .unwrap();
    assert_eq!(
        kept.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "None 保留"
    );
    let set = lt
        .update(
            &m.id,
            &NewMemory {
                occurred_at: Some("2025-01-02T03:04:05.000000000Z".into()),
                ..nm("同时改发生时间的更新正文")
            },
            "human:hjx",
            "edit",
        )
        .await
        .unwrap();
    assert_eq!(
        set.occurred_at, "2025-01-02T03:04:05.000000000Z",
        "Some 设值"
    );
}

/// bm25_search（dream merge/upgrade 的相似检索口）
/// 对 DSL 炸查询不再 Err——历史实证 209 次 `neighbor retrieval failed`
/// 的同类根因（body 原文当查询串触发查询引擎 DSL 炸）在本入口单点关死；
/// 同步契约口 [`Lingtai::search`] 保持严格（REST 400 语义源不动）。
#[tokio::test]
async fn bm25_search_salvages_dsl_broken_queries() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();

    // 实证样本 + search_text 形态（title+\n\n+body）的 body 原文查询
    for q in [
        "error: 连接失败重试手册",
        "personal:hjx 的偏好 [v2]",
        "他说 \"你好",
        "构建约定\n\n统一使用 pnpm 安装依赖",
        "\"",
        "AND",
    ] {
        let hits = lt
            .bm25_search(q, &MemFilter::default(), 10)
            .await
            .unwrap_or_else(|e| panic!("bm25_search 不得 Err（DSL 挽救单点关死）：{q:?} -> {e:#}"));
        assert!(hits.len() <= 1, "命中数不得超过库规模：{q:?}");
    }
    // 部分召回锚：search_text 形态（合法词 + 无 DSL 炸字符）命中本体
    let hits = lt
        .bm25_search(
            "构建约定\n\n统一使用 pnpm 安装依赖",
            &MemFilter::default(),
            10,
        )
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == m1.id),
        "合法词面查询仍须命中：{:?}",
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
    );
    // 同步契约口保持严格（孤立引号仍 Err → API 层 400 语义源不动）
    assert!(
        lt.search("\"", &MemFilter::default(), 10).is_err(),
        "同步 search 契约口不得被本改动波及"
    );
}

#[tokio::test]
async fn reopen_rebuilds_index_from_store() {
    let dir = tempfile::tempdir().unwrap();
    {
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("重建索引后仍能检索到这条记忆")).await.unwrap();
    }
    // 索引目录只是缓存：清空后重开，启动时以库为准重建
    std::fs::remove_dir_all(dir.path().join("index")).unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let hits = lt.search("重建索引", &MemFilter::default(), 10).unwrap();
    assert_eq!(hits.len(), 1);
}

#[tokio::test]
async fn index_view_capped() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    for i in 0..250 {
        lt.add(nm(&format!("索引视图压测条目 {:04}：内容各异", i)))
            .await
            .unwrap();
    }
    let v = lt.index_view("personal:hjx", 200).await.unwrap();
    let lines: Vec<&str> = v.lines().collect();
    assert!(!lines.is_empty());
    assert_eq!(lines.len(), 200); // 截断至 max_lines
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with("- [") && l.contains("memories/"))
    );
    assert!(lines[0].contains("· semantic ·"));

    // 不低于条目数时不截断
    assert_eq!(
        lt.index_view("personal:hjx", 1000)
            .await
            .unwrap()
            .lines()
            .count(),
        250
    );
    // 无命中 scope → 空视图
    assert!(lt.index_view("team:none", 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn snapshot_file_created() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.add(nm("快照文件应包含这条记忆")).await.unwrap();
    let p = lt.snapshot().await.unwrap();
    assert!(p.starts_with(dir.path().join("backups")));
    let name = p.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("lingtai-") && name.ends_with(".db"));
    let meta = std::fs::metadata(&p).unwrap();
    assert!(meta.is_file() && meta.len() > 0);
    // 快照自包含：可直接作为新库打开并读出记忆
    let s2 = lingtai_store::sqlite::SqliteStore::open(&p).unwrap();
    assert_eq!(
        s2.list_memories(None, None, None, None, None, 10, 0)
            .unwrap()
            .len(),
        1
    );
}

/// M6-B2：启动清扫 backups 目录的快照 `.tmp` 残留（上一进程强退的
/// 半成品）——正式名快照与无关文件不动。
#[test]
fn startup_sweeps_stale_snapshot_tmp() {
    let dir = tempfile::tempdir().unwrap();
    let backups = dir.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    std::fs::write(backups.join("lingtai-20260101T000000.db.tmp"), b"half").unwrap();
    std::fs::write(backups.join("lingtai-20260102T000000.db"), b"full").unwrap();
    std::fs::write(backups.join("notes.txt.tmp"), b"unrelated").unwrap();
    let _lt = Lingtai::open(dir.path()).unwrap();
    assert!(
        !backups.join("lingtai-20260101T000000.db.tmp").exists(),
        "启动应清扫 lingtai-*.tmp 残留"
    );
    assert!(
        backups.join("lingtai-20260102T000000.db").exists(),
        "正式名快照不动"
    );
    assert!(
        backups.join("notes.txt.tmp").exists(),
        "非 lingtai- 前缀的 .tmp 不属快照残留，不动"
    );
}

/// M3-4 后端注入构造：sqlite 经 `Arc<dyn StoreBackend>` 注入与
/// `open_with_dims` 等价；快照后缀取后端默认（`.db`，T2 Minor-2）。
#[tokio::test]
async fn open_with_backend_accepts_dynamic_store() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        lingtai_store::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
            .unwrap();
    let lt = Lingtai::open_with_backend(dir.path(), Arc::new(store))
        .await
        .unwrap();
    let m = lt.add(nm("注入后端同样可写可读")).await.unwrap();
    assert!(lt.get(&m.id).await.unwrap().is_some());
    let p = lt.snapshot().await.unwrap();
    let name = p.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("lingtai-") && name.ends_with(".db"),
        "sqlite 后端快照应保持 .db：{name}"
    );
}

#[tokio::test]
async fn open_errs_without_wiping_when_index_lock_held() {
    let dir = tempfile::tempdir().unwrap();
    let m = {
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("锁被其他实例持有时 open 必须报错且不得清索引"))
            .await
            .unwrap()
    };
    // 持住 tantivy writer 锁，模拟另一实例（如 serve）正运行于同一 data-dir
    let holder = lingtai_search::index::Indexer::create(&dir.path().join("index")).unwrap();
    let meta_before = std::fs::read(dir.path().join("index/meta.json")).unwrap();

    let err = match Lingtai::open(dir.path()) {
        Ok(_) => panic!("索引锁被占时应报错，而不是清缓存重试后静默成功"),
        Err(e) => e,
    };
    assert!(
        err.to_string().to_lowercase().contains("another"),
        "错误应说明另一实例占用数据目录: {err:#}"
    );

    // 未发生清缓存：index 目录与 meta.json 原样保留（不得拆运行中实例的索引）
    let meta_after =
        std::fs::read(dir.path().join("index/meta.json")).expect("failed open 不得删除 index 目录");
    assert_eq!(meta_before, meta_after);

    // 锁释放后可正常打开，既有数据完好
    drop(holder);
    let lt = Lingtai::open(dir.path()).unwrap();
    assert!(lt.get(&m.id).await.unwrap().is_some());
}

#[tokio::test]
async fn open_recovers_after_wiping_broken_index() {
    let dir = tempfile::tempdir().unwrap();
    let m = {
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("坏索引时导出逃生舱必须仍然可用")).await.unwrap()
    };
    // 往 index/ 写垃圾：lingtai.db 完好，open 应清缓存重试恢复而非硬失败
    let index_dir = dir.path().join("index");
    std::fs::write(index_dir.join("meta.json"), b"{ broken json").unwrap();
    std::fs::write(index_dir.join("junk.bin"), b"\x00\x01garbage").unwrap();

    let lt = Lingtai::open(dir.path()).unwrap();
    assert!(lt.get(&m.id).await.unwrap().is_some());
    let out = tempfile::tempdir().unwrap();
    let root = lt.export_md(out.path()).await.unwrap(); // 逃生舱不受影响
    assert!(root.join("INDEX.md").exists());
    let hits = lt.search("逃生舱", &MemFilter::default(), 10).unwrap();
    assert_eq!(hits.len(), 1); // 清空重建后检索恢复
}

#[tokio::test]
async fn open_degrades_to_in_ram_index_when_unrecoverable() {
    let dir = tempfile::tempdir().unwrap();
    let m = {
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("索引不可恢复时也要能导出这条记忆"))
            .await
            .unwrap()
    };
    // 把 index 路径做成普通文件：清空重试也无法建目录 → 降级为内存空索引
    let index_dir = dir.path().join("index");
    std::fs::remove_dir_all(&index_dir).unwrap();
    std::fs::write(&index_dir, b"not a directory").unwrap();

    let lt = Lingtai::open(dir.path()).unwrap(); // 库完好时不硬失败
    assert!(lt.get(&m.id).await.unwrap().is_some());
    let out = tempfile::tempdir().unwrap();
    let root = lt.export_md(out.path()).await.unwrap(); // 逃生舱不受影响
    assert!(root.join("INDEX.md").exists());
    // 检索降级：Ok 且空结果（不 panic、不 Err）
    let hits = lt.search("导出", &MemFilter::default(), 10).unwrap();
    assert!(hits.is_empty());
}

// ---- M2-6：门面状态变更同步索引（Ruling R-M2-4）+ 版本链 ----

#[tokio::test]
async fn set_status_updates_search_immediately() {
    // R-M2-4 必须测试：add → set_status(Conflict) → 不重启直接 search →
    // 0 命中（旧语义下陈旧索引文档会继续命中）；再翻回 Active → 命中恢复。
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();

    let hits = |lt: &Lingtai| lt.search("pnpm", &MemFilter::default(), 10).unwrap();
    assert_eq!(hits(&lt).len(), 1);

    lt.set_status(
        &m.id,
        MemoryStatus::Conflict,
        "dream",
        "audit: 测试矛盾",
        None,
    )
    .await
    .unwrap();
    assert!(
        hits(&lt).is_empty(),
        "置 conflict 后不重启，旧索引文档不得继续命中（R-M2-4）"
    );

    let back = lt
        .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复核恢复", None)
        .await
        .unwrap();
    assert_eq!(back.status, MemoryStatus::Active);
    assert_eq!(hits(&lt).len(), 1, "翻回 active 后命中恢复");
}

#[tokio::test]
async fn update_replaces_index_doc_without_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = lt.add(nm("旧关键词 pnpm 的正文内容")).await.unwrap();

    let mut next = nm("新关键词 bun 的正文内容");
    next.tags = vec!["fe".into(), "pkg".into()];
    lt.update(&m.id, &next, "human:hjx", "改写措辞")
        .await
        .unwrap();

    assert!(
        lt.search("pnpm", &MemFilter::default(), 10)
            .unwrap()
            .is_empty(),
        "update 后旧文档应被 replace 删除"
    );
    let hits = lt.search("bun", &MemFilter::default(), 10).unwrap();
    assert_eq!(hits.len(), 1, "新文档恰好一条（不得重复）");
    assert_eq!(hits[0].id, m.id);

    // 底账侧同样落定
    let got = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(got.body, "新关键词 bun 的正文内容");
    assert_eq!(got.tags, vec!["fe".to_string(), "pkg".to_string()]);
}

#[tokio::test]
async fn versions_of_ascending_and_rollback_restores() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = lt.add(nm("第一版正文：使用 pnpm")).await.unwrap();

    let v2 = nm("第二版正文：改用 bun");
    lt.update(&m.id, &v2, "human:hjx", "改写").await.unwrap();
    lt.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾", None)
        .await
        .unwrap();

    // versions_of：version_no 升序，actor/reason 原样；未知 id → 空
    let vs = lt.versions_of(&m.id).await.unwrap();
    let nos: Vec<i64> = vs.iter().map(|(n, ..)| *n).collect();
    assert_eq!(nos, vec![1, 2]);
    assert_eq!(vs[0].1, "human:hjx");
    assert_eq!(vs[0].2.as_deref(), Some("改写"));
    assert_eq!(vs[1].1, "dream");
    assert!(vs.iter().all(|(_, _, _, at, _)| !at.is_empty()));
    assert!(lt.versions_of("nope").await.unwrap().is_empty());

    // rollback 到 v1：内容与状态整体还原（active）、版本链 +1、搜索命中还原内容
    let restored = lt.rollback(&m.id, 1, "human:hjx").await.unwrap();
    assert_eq!(restored.body, "第一版正文：使用 pnpm");
    assert_eq!(restored.status, MemoryStatus::Active);
    assert_eq!(
        lt.versions_of(&m.id).await.unwrap().len(),
        3,
        "rollback 前的当前行再快照一条（版本链 +1）"
    );

    assert!(
        lt.search("bun", &MemFilter::default(), 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        lt.search("pnpm", &MemFilter::default(), 10).unwrap().len(),
        1
    );

    // 回滚到不存在的版本 → NotFound
    let err = lt.rollback(&m.id, 99, "human:hjx").await.unwrap_err();
    assert!(err.to_string().contains("99"), "{err:#}");
}

// ---- M14（spec §12.10-2）：软失效联动的事件载荷截断 ----

/// 大失效面：memory_ids 截断 100 + overflow 计数（R-M14-2）——105 条
/// pending 命中时 payload 只列前 100，溢出 5 条以计数补全；返回值仍是
/// 全量失效条数。双后端的状态翻转矩阵与幂等在 pg.rs 双后端参数化测试。
#[tokio::test]
async fn invalidate_transcript_memories_event_payload_truncates() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let old = TranscriptRecord {
        id: "01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
        at: "2026-11-19T08:00:00.000000000Z".into(),
        owner: "default".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: "s-1".into(),
        agent: "claude-code".into(),
        content: "旧分支内容（已不存在于 transcripts 表——联动只按 old 记录构造查询键）".into(),
        purged_at: None,
        untrusted: false,
    };
    for i in 0..105 {
        let mut m = nm(&format!("失效面条目 {i:03}：内容各异"));
        m.status = MemoryStatus::Pending;
        m.sources = vec![format!("lt:t:mac1:s-1:{i:016x}")];
        lt.add(m).await.unwrap();
    }

    let n = lt.invalidate_transcript_memories(&old).await.unwrap();
    assert_eq!(n, 105, "返回全量失效条数");

    let payloads = lt
        .store
        .latest_event_payloads(&["memories.invalidated".to_string()])
        .await
        .unwrap();
    let payload = payloads[0].1.as_ref().expect("payload 在场");
    assert_eq!(
        payload["memory_ids"].as_array().unwrap().len(),
        100,
        "截断 100"
    );
    assert_eq!(payload["overflow"], 5, "溢出计数");
    assert_eq!(payload["machine"], "mac1");
    assert_eq!(payload["session"], "s-1");
    // 库内终态不受截断影响：105 条全数 conflict
    let conflicts = lt
        .store
        .list_memories(
            None,
            Some(&MemoryStatus::Conflict),
            None,
            None,
            None,
            u32::MAX,
            0,
        )
        .await
        .unwrap()
        .len();
    assert_eq!(conflicts, 105, "截断只影响事件载荷，不影响失效本身");
}

// ---- M18（spec §12.14，Task 2）：capture 门面 owner 校验 + 软失效 owner 隔离 ----

/// owner 是 upsert 键与租户归属的唯一事实源——门面单点拒绝空 owner
/// （空串/纯空白 = 调用面漏填身份；明确报错而非静默落库产生不可归属
/// 的共享行），且拒绝时底账零写入。
#[tokio::test]
async fn capture_transcript_rejects_empty_owner() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    for owner in ["", "   "] {
        let err = lt
            .capture_transcript(&NewTranscript {
                owner: owner.into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-e".into(),
                agent: "claude".into(),
                content: "内容".into(),
                untrusted: false,
            })
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("owner"),
            "错误消息应点名 owner：{err:#}"
        );
    }
    assert!(
        lt.store
            .unprocessed_transcripts(None, 10, false)
            .await
            .unwrap()
            .is_empty(),
        "空 owner 拒绝时底账零写入"
    );
}

/// 双 owner 同 (machine, session)：Rewrite 软失效只联动本人库的记忆
/// （记忆归属按 scope `personal:<owner>` 反解，R-M18-5 口径）；
/// "default"（未鉴权/单 token 的共享租户）保持 M14 全量前缀命中不变
/// （零漂移锚点：存量部署 owner 恒 default）。
#[tokio::test]
async fn capture_transcript_invalidation_scoped_by_owner() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let mut ma = nm("alice 会话派生的记忆");
    ma.scope = "personal:alice".into();
    ma.sources = vec!["lt:t:mac-iso:s-iso:aaaaaaaaaaaaaaaa".into()];
    let ma = lt.add(ma).await.unwrap();
    let mut mb = nm("bob 会话派生的记忆");
    mb.scope = "personal:bob".into();
    mb.sources = vec!["lt:t:mac-iso:s-iso:bbbbbbbbbbbbbbbb".into()];
    let mb = lt.add(mb).await.unwrap();

    let cap = |owner: &str, content: &str| NewTranscript {
        owner: owner.into(),
        machine: "mac-iso".into(),
        project: "p".into(),
        session_id: "s-iso".into(),
        agent: "claude".into(),
        content: content.into(),
        untrusted: false,
    };
    // alice 首归档（无旧行不联动）+ 回退分叉（Rewrite）：只软失效本人库
    lt.capture_transcript(&cap("alice", "分支甲的会话流水"))
        .await
        .unwrap();
    lt.capture_transcript(&cap("alice", "回退后的另一分支流水"))
        .await
        .unwrap();
    assert_eq!(
        lt.store.get_memory(&ma.id).await.unwrap().unwrap().status,
        MemoryStatus::Conflict,
        "alice 的 Rewrite 软失效本人库记忆"
    );
    assert_eq!(
        lt.store.get_memory(&mb.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "alice 的 Rewrite 不得软失效 bob 库的记忆（M18 租户隔离）"
    );

    // default 共享租户：同会话 Rewrite 保持全量前缀命中（含他人
    // personal 库）——存量行为零漂移
    lt.capture_transcript(&cap("default", "共享租户的首归档"))
        .await
        .unwrap();
    lt.capture_transcript(&cap("default", "共享租户的回退分叉"))
        .await
        .unwrap();
    assert_eq!(
        lt.store.get_memory(&mb.id).await.unwrap().unwrap().status,
        MemoryStatus::Conflict,
        "default 租户 Rewrite 保持 M14 全量前缀命中（零漂移锚点）"
    );
}

// ---- M35（devpipeline Task 2）：capture 时间保真（显式 at 透传） ----

/// 自举回填路径核心契约：显式 at（RFC3339，含非 UTC 偏移形态）以
/// 事件时间落库（normalize 成既有墙钟行同款 UTC Z 形——`lt:t:` 指针
/// 日期面与 T1 检索时间上下文消费零分叉），不取墙钟；同
/// (owner, machine, session) 重捕获换 at → upsert 替换行 at 跟新值；
/// 非法 at → Invalid 拒绝（fail-closed——时间保真不得静默回落墙钟）。
#[tokio::test]
async fn capture_transcript_timed_passes_event_time_through() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let t = || NewTranscript {
        owner: "default".into(),
        machine: "mac-m35".into(),
        project: "lingtai".into(),
        session_id: "s-m35".into(),
        agent: "claude-code".into(),
        content: "窗内消息拼接".into(),
        untrusted: false,
    };
    // 非 UTC 偏移输入 → 既有行同款 UTC Z 形（Nanos）
    let up = lt
        .capture_transcript_timed(&t(), Some("2026-11-15T10:10:05.016+08:00"))
        .await
        .unwrap();
    assert_eq!(up.record.at, "2026-11-15T02:10:05.016000000Z");
    assert!(up.replaced.is_none(), "首次写入无旧行");
    // 重捕获同会话换 at：替换行 at 为新值（墙钟路径的 upsert 语义对
    // at 同样成立——最新存活行即最新事件时间）
    let up2 = lt
        .capture_transcript_timed(&t(), Some("2026-11-16T00:00:00Z"))
        .await
        .unwrap();
    assert_eq!(up2.record.at, "2026-11-16T00:00:00.000000000Z");
    let rows = lt
        .store
        .unprocessed_transcripts(None, 10, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "同 (owner,machine,session) upsert 只留一行");
    assert_eq!(rows[0].at, up2.record.at);

    // 非法 at：拒绝且底账零扰动（行数/行 at 保持拒绝前状态）
    let err = lt
        .capture_transcript_timed(&t(), Some("not-a-timestamp"))
        .await
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("at"),
        "错误消息应点名 at：{err:#}"
    );
    let rows = lt
        .store
        .unprocessed_transcripts(None, 10, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].at, up2.record.at, "拒绝路径不写库");
}

/// `None` = 服务端墙钟（既有口行为零漂移——缺省调用面不受 M35 扩展
/// 影响）；既有 [`Lingtai::capture_transcript`] 委托同一路径。
#[tokio::test]
async fn capture_transcript_timed_none_keeps_wall_clock_path() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let t = NewTranscript {
        owner: "default".into(),
        machine: "mac-m35b".into(),
        project: "lingtai".into(),
        session_id: "s-m35b".into(),
        agent: "claude-code".into(),
        content: "内容".into(),
        untrusted: false,
    };
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let up = lt.capture_transcript_timed(&t, None).await.unwrap();
    let parsed = chrono::DateTime::parse_from_rfc3339(&up.record.at).unwrap();
    assert!(
        (parsed.timestamp() - before).abs() < 60,
        "缺省 None 落服务端墙钟（得 {}，基准 {}）",
        up.record.at,
        before
    );
    // 既有口（无 at 形态）委托同一路径——行为等价由同一 normalize 形状锁定
    let up2 = lt.capture_transcript(&t).await.unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(&up2.record.at).is_ok());
}

// ---- M17：BM25 路查询改写 ----

/// 起 chat 改写 mock：POST */chat/completions 恒回 choices[0].message.content = reply。
async fn rewrite_mock(server: &wiremock::MockServer, reply: &'static str) {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": reply}}]
        })))
        .mount(server)
        .await;
}

/// M60：动态回包改写 mock——reply 含运行期构造的 `TIME:` 时间行
/// （非 `'static`），形状与 [`rewrite_mock`] 同。
async fn rewrite_mock_dynamic(server: &wiremock::MockServer, reply: String) {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": reply}}]
        })))
        .mount(server)
        .await;
}

fn rewriter_for(base: &str) -> lingtai_llm::ChatClient {
    lingtai_llm::ChatClient::new(&lingtai_llm::ChatCfg {
        base_url: base.to_string(),
        model: "test-model".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    })
    .unwrap()
}

/// BM25 路吃到改写产物：文档只含改写后的关键词、与原查询零词重叠
/// ——命中即证明改写产物驱动了 BM25（embedder 缺席的纯 BM25 路径）。
#[tokio::test]
async fn query_rewrite_feeds_bm25_leg_only() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("部署笔记".into()),
        body: "部署需要 keyword甲 与 keyword乙 两项前置工作".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    // 前置：原查询与文档零 BM25 词重叠（未改写时不可见）
    assert!(
        lt.search("生产环境怎么配参数", &MemFilter::default(), 10)
            .unwrap()
            .is_empty(),
        "前置失败：查询与文档存在 BM25 词重叠，语料需换词"
    );
    let server = wiremock::MockServer::start().await;
    rewrite_mock(&server, "keyword甲 keyword乙").await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let hits = lt
        .hybrid_search("生产环境怎么配参数", &MemFilter::default(), 5)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "改写产物应驱动 BM25 命中");
}

/// 改写失败回落原查询：chat 500 → warn 降级，检索不得因改写失败而失败。
#[tokio::test]
async fn query_rewrite_failure_falls_back_to_original() {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("部署手册".into()),
        body: "部署参数检查清单与环境核对项".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let hits = lt
        .hybrid_search("部署参数", &MemFilter::default(), 5)
        .await
        .unwrap();
    assert!(!hits.is_empty(), "改写失败须回落原查询，检索不得失败");
}

/// hybrid 面改写产物 DSL 400 暴露——LLM 改写产物是机器
/// 输出（无 UX 契约），`error:` 字段前缀/孤立引号等 DSL 炸字符不得让
/// hybrid 检索 Err（lenient DSL 挽救：坏子句摘除、合法
/// 子句保留）。embedder 缺席早退路（[`Lingtai::pure_bm25_weighted`]
/// 传导）先行——主路见下测。
#[tokio::test]
async fn query_rewrite_dsl_product_salvaged_pure_path() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
    // 实证同款 DSL 炸形态，经 clean_rewrite 后仍炸（首尾无
    // 引号壳、孤立引号在正文中间——清洗不波及）
    for product in ["error: pnpm 安装", "部署 \"未闭合引号"] {
        let server = wiremock::MockServer::start().await;
        rewrite_mock(&server, product).await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        lt.hybrid_search("生产环境怎么配依赖", &MemFilter::default(), 5)
                .await
                .unwrap_or_else(|e| {
                    panic!(
                        "改写产物 DSL 炸不得让 hybrid 检索 Err（DSL 挽救单点关死）：{product:?} -> {e:#}"
                    )
                });
    }
    // 部分召回锚：`error:` 坏子句 lenient 摘除后合法词面仍命中本体
    let server = wiremock::MockServer::start().await;
    rewrite_mock(&server, "error: pnpm 安装").await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let hits = lt
        .hybrid_search("生产环境怎么配依赖", &MemFilter::default(), 5)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == m1.id),
        "lenient 挽救后合法词面应仍命中：{:?}",
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
    );
}

/// 主路（embedder 在场，两路融合）：改写产物 DSL 炸时
/// BM25 通道走 lenient（不 Err），向量路照常融合。
#[tokio::test]
async fn query_rewrite_dsl_product_salvaged_hybrid_path() {
    use lingtai_llm::EmbedCfg;
    use lingtai_search::vector::Embedder;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
    // 任意查询嵌入 mock（POST /embeddings 恒回 2 维向量；rewrite_both
    // 缺省 false——嵌入输入是原查询，与改写产物无关）
    let embed_server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.5, 0.5]}]
        })))
        .mount(&embed_server)
        .await;
    lt.set_embedder(Some(
        Embedder::new(&EmbedCfg {
            base_url: embed_server.uri(),
            model: "test-embed-model".into(),
            api_key: None,
            dims: None,
            query_prefix: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));
    let server = wiremock::MockServer::start().await;
    rewrite_mock(&server, "error: pnpm 安装").await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let hits = lt
        .hybrid_search("生产环境怎么配依赖", &MemFilter::default(), 5)
        .await
        .unwrap_or_else(|e| {
            panic!("主路改写产物 DSL 炸不得让 hybrid 检索 Err（DSL 挽救单点关死）：{e:#}")
        });
    assert!(
        hits.iter().any(|h| h.id == m1.id),
        "lenient 挽救后合法词面应仍命中（向量路零向量库，命中来自 BM25 路）：{:?}",
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
    );
}

/// 语义边界：改写失败回落原查询时消费的是**用户键入**
/// 查询字面——严格 400 契约不动（不得因改写器在场而放宽）。
#[tokio::test]
async fn query_rewrite_fallback_keeps_strict_400_contract() {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    assert!(
        lt.hybrid_search("\"", &MemFilter::default(), 5)
            .await
            .is_err(),
        "回落串 = 用户原始查询，严格面不得放宽（REST 400 语义源）"
    );
}

/// 语义边界：改写器缺席（rewritten = None）时 BM25 路
/// 消费用户原始查询——严格 400 契约不动。
#[tokio::test]
async fn user_query_dsl_keeps_strict_400_contract() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
    assert!(
        lt.hybrid_search("\"", &MemFilter::default(), 5)
            .await
            .is_err(),
        "用户原始查询 DSL 炸 → Err（API 层 400 语义源），本改动不得波及"
    );
}

/// explain 带外返回：`rewritten_query` 仅在改写器在场时 Some，未注入
/// 恒 None（REST `/api/search?explain=1` 顶层字段后端）。
#[tokio::test]
async fn explain_returns_rewritten_query_only_when_fired() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let out = lt
        .hybrid_search_explain("q", &MemFilter::default(), None, 5)
        .await
        .unwrap();
    assert!(out.rewritten_query.is_none(), "未注入改写器 → None");
    let server = wiremock::MockServer::start().await;
    rewrite_mock(&server, "改写词").await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let out = lt
        .hybrid_search_explain("q", &MemFilter::default(), None, 5)
        .await
        .unwrap();
    assert_eq!(out.rewritten_query.as_deref(), Some("改写词"));
}

/// R-M17-7：status 冲突/归档的空结果早退先于改写器——空结果不得烧
/// LLM 调用（wiremock 计数 0）。
#[tokio::test]
async fn status_conflict_early_return_skips_query_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.add(nm("冲突状态过滤语料：正常正文若干")).await.unwrap();
    let server = wiremock::MockServer::start().await;
    rewrite_mock(&server, "不该被调用的改写").await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let f = MemFilter {
        status: Some(MemoryStatus::Conflict),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search("任意查询", &f, 5).await.unwrap();
    assert!(hits.is_empty(), "conflict 对任何查询不可见");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "空结果早退不得烧 LLM 调用"
    );
}

// ---- M60：改写时间档 e2e（mock 改写器双产物）----

/// 改写次行 `TIME:` 窗过滤旧记忆：两条同关键词记忆一旧一新，改写器
/// 返回的关键词两都能命中，时间窗只含新 → 命中只含新 + 带外
/// rewritten_time Some 且归一形态正确（embedder 缺席纯 BM25 路）。
#[tokio::test]
async fn rewrite_time_filters_old_memories() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let old = lt.add(nm("部署 记录 甲档旧稿")).await.unwrap();
    let new = lt.add(nm("部署 记录 乙档新稿")).await.unwrap();
    assert!(
        old.created_at < new.created_at,
        "前置失败：插入序未给出严格递增 created_at"
    );
    // 时间窗：since = 新记忆 created_at（闭下界恰好含新）、until = +1h
    // ——只含新记忆（旧记忆 strictly 界外）
    let until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
        + chrono::TimeDelta::hours(1))
    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let server = wiremock::MockServer::start().await;
    rewrite_mock_dynamic(
        &server,
        format!("部署 记录\nTIME:{}|{}", new.created_at, until),
    )
    .await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let out = lt
        .hybrid_search_explain("部署 记录", &MemFilter::default(), None, 10)
        .await
        .unwrap();
    let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, vec![new.id.as_str()], "时间窗外的旧记忆不得浮现");
    assert_eq!(out.rewritten_query.as_deref(), Some("部署 记录"));
    let t = out
        .rewritten_time
        .as_ref()
        .expect("改写器产时间行 → 带外 rewritten_time Some");
    assert_eq!(t.since.as_deref(), Some(new.created_at.as_str()));
    assert_eq!(t.until.as_deref(), Some(until.as_str()));
}

/// 显式过滤优先（R-M60-4）：调用方 MemFilter.time 预填宽窗（含旧
/// 记忆）→ 命中含旧记忆（改写时间未覆盖）+ 带外仍呈现解析产物
/// （呈现态 ≠ 过滤生效态）。
#[tokio::test]
async fn rewrite_time_explicit_filter_wins() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let old = lt.add(nm("部署 记录 甲档旧稿")).await.unwrap();
    let new = lt.add(nm("部署 记录 乙档新稿")).await.unwrap();
    assert!(old.created_at < new.created_at);
    // 改写器时间窗同前（只含新）——不得覆盖下方显式宽窗
    let narrow_until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
        + chrono::TimeDelta::hours(1))
    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let server = wiremock::MockServer::start().await;
    rewrite_mock_dynamic(
        &server,
        format!("部署 记录\nTIME:{}|{}", new.created_at, narrow_until),
    )
    .await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    // 显式宽窗：since = 旧记忆 created_at、until = 新 +2h——新旧皆含
    let wide_until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
        + chrono::TimeDelta::hours(2))
    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let f = MemFilter {
        time: lingtai_store::backend::TimeRange::parse_opt(
            Some(old.created_at.as_str()),
            Some(wide_until.as_str()),
        )
        .unwrap(),
        ..MemFilter::default()
    };
    let out = lt
        .hybrid_search_explain("部署 记录", &f, None, 10)
        .await
        .unwrap();
    let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
    assert!(
        ids.contains(&old.id.as_str()) && ids.contains(&new.id.as_str()),
        "显式宽窗优先，改写窄窗不得覆盖：{ids:?}"
    );
    // 带外仍呈现改写解析产物（= 窄窗），与过滤生效态（宽窗）可区分
    let t = out
        .rewritten_time
        .as_ref()
        .expect("显式在场时带外仍如实呈现解析产物");
    assert_eq!(t.since.as_deref(), Some(new.created_at.as_str()));
    assert_eq!(t.until.as_deref(), Some(narrow_until.as_str()));
}

/// 无次行 → 行为同 M17 旧单产物：全时段命中 + 带外 rewritten_time
/// None（无时间意图/形态不符同形）。
#[tokio::test]
async fn rewrite_time_none_when_no_time_line() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let a = lt.add(nm("关键词 甲档长文正文")).await.unwrap();
    let b = lt.add(nm("关键词 乙档长文正文")).await.unwrap();
    let server = wiremock::MockServer::start().await;
    rewrite_mock(&server, "关键词").await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let out = lt
        .hybrid_search_explain("关键词", &MemFilter::default(), None, 10)
        .await
        .unwrap();
    let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
    assert!(
        ids.contains(&a.id.as_str()) && ids.contains(&b.id.as_str()),
        "无时间行 = 全时段命中：{ids:?}"
    );
    assert_eq!(out.rewritten_query.as_deref(), Some("关键词"));
    assert!(out.rewritten_time.is_none(), "无次行 → 带外 None");
}

/// R1 修复（I-2，spec §2「首行缺失（LLM 只回了时间行）→ 关键词
/// 回落原查询」）：产物只有单行 `TIME:`（无关键词行）→ 关键词回落
/// 原查询（`TIME:` 原串不得污染 BM25 查询）+ 时间档照常生效过滤。
#[tokio::test]
async fn rewrite_time_single_time_line_falls_back_to_original_query() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let old = lt.add(nm("部署 记录 甲档旧稿")).await.unwrap();
    let new = lt.add(nm("部署 记录 乙档新稿")).await.unwrap();
    assert!(old.created_at < new.created_at);
    let until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
        + chrono::TimeDelta::hours(1))
    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let server = wiremock::MockServer::start().await;
    // 单行产物：只有时间行，无关键词行
    rewrite_mock_dynamic(&server, format!("TIME:{}|{}", new.created_at, until)).await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let out = lt
        .hybrid_search_explain("部署 记录", &MemFilter::default(), None, 10)
        .await
        .unwrap();
    let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![new.id.as_str()],
        "关键词回落原查询（两篇均可命中）+ 时间窗滤旧：{ids:?}"
    );
    // 回落串 = 原查询逐字（修复前会是 "TIME:…" 原串污染）
    assert_eq!(
        out.rewritten_query.as_deref(),
        Some("部署 记录"),
        "首行缺失 → 关键词回落原查询，不得是 TIME: 原串"
    );
    let t = out
        .rewritten_time
        .as_ref()
        .expect("单行 TIME: 产物 → 时间档仍解析生效");
    assert_eq!(t.since.as_deref(), Some(new.created_at.as_str()));
    assert_eq!(t.until.as_deref(), Some(until.as_str()));
}
