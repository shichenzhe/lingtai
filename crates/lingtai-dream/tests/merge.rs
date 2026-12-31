//! 归并级（merge_pass）行为测试（brief M5-T3；M30 政策改版 spec §B1）：
//! wiremock 假 chat 与 tempdir 库，覆盖等价对 → 早入者自动归档（reason
//! `merge: superseded by <晚者id>` + 版本链快照可回滚，后入者保持
//! active）、翻案防重判（早入者翻回 active 后不重复归档）、存量
//! `merge candidate:` 落款对兼容不触发自动归档、非等价近邻 → near_miss
//! 记事件不动状态、archived/conflict 不参与、异 scope/异 type 不成对、
//! 幂等重跑、失败分类（坏 JSON / HTTP 5xx / 宕机）、scan=0、无向量 BM25
//! 退化（含坏查询文本成员单点孤立，T2 fix Important-1 回归）、请求形状与
//! dream.merge 事件 payload（M30：报告字段 `conflicts_flagged` 更名
//! `merged`——自动归并计数）。

use std::sync::Arc;
use std::time::Duration;

use lingtai_dream::MergeReport;
use lingtai_dream::merge::MERGE_SYSTEM_PROMPT;
use lingtai_dream::merge_pass;
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const EQUIVALENT_TRUE: &str = r#"{"equivalent":true,"reason":"两条陈述的是同一条连接池治理经验"}"#;

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
/// 不设 expect 次数：空窗/不成对轮次不会触达 LLM，drop 校验不得因此报错。
async fn chat_returning(assistant_content: &str) -> (MockServer, ChatClient) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": assistant_content}}]
        })))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    (server, chat)
}

fn chat_cfg(base: &str) -> ChatCfg {
    ChatCfg {
        base_url: base.to_string(),
        model: "test-chat-model".to_string(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    }
}

/// 整轮不可达路径：端口 1 属特权端口且在临时端口范围之外，直连必拒绝。
/// `with_no_proxy` 直连避免系统代理把"连接被拒"改写成 HTTP 502。
fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

/// 一条 active 记忆（手工来源指针——归并不要求 transcript 指针）。
async fn add_active(
    lt: &Lingtai,
    type_: MemoryType,
    scope: &str,
    title: &str,
    body: &str,
) -> Memory {
    lt.add(NewMemory {
        type_,
        scope: scope.into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec!["lt:file:notes/x.md".into()],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// 播种同 scope 同 type 的近向量对（2 维近向量 → knn 路径互为近邻）；
/// 2ms 间隔保证 created_at/ULID 严格递增（先入者 = 返回元组前者）。
async fn seed_near_pair(lt: &Lingtai) -> (Memory, Memory) {
    let m1 = add_active(
        lt,
        MemoryType::Episodic,
        "personal:hjx",
        "连接池治理甲",
        "数据库连接池耗尽，用 pgbouncer 做中间件后缓解。",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2));
    let m2 = add_active(
        lt,
        MemoryType::Episodic,
        "personal:hjx",
        "连接池治理乙",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
    )
    .await;
    lt.store
        .upsert_vector(&m1.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&m2.id, 2, &[0.98, 0.12])
        .await
        .unwrap();
    (m1, m2)
}

/// 直查 memory_versions（version_no, actor, reason）：归档/翻案落快照
/// 时的 actor/reason 断言用（同 upgrade 测试：独立连接只读直查，
/// WAL 允许并发读，路径按 open 约定 `<data_dir>/lingtai.db`）。
fn versions_of(data_dir: &std::path::Path, memory_id: &str) -> Vec<(i64, String, String)> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT version_no, actor, reason FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )
        .unwrap();
    stmt.query_map([memory_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// 直查 events 表最近一条 dream.merge 的 payload（list_recent_events 不
/// 回 payload，测试以独立连接只读直查）。
fn dream_merge_payload(data_dir: &std::path::Path) -> Option<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let payload: String = conn
        .query_row(
            "SELECT payload FROM events WHERE kind = 'dream.merge'
             ORDER BY at DESC, id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok()?;
    serde_json::from_str(&payload).ok()
}

/// dream.merge 事件是否已落库（kind/actor 口径，同 upgrade 测试）。
async fn merge_event_landed(lt: &Lingtai) -> bool {
    lt.store
        .list_recent_events(10)
        .await
        .unwrap()
        .iter()
        .any(|(_, kind, actor, _)| kind == lingtai_dream::EVENT_DREAM_MERGE && actor == "dream")
}

#[tokio::test]
async fn equivalent_pair_auto_archives_earlier_member() {
    let dir = tempfile::tempdir().unwrap();
    // dims=2：直接挂二维近向量走 knn(3) 路径（R-M3-6：vec0 维度 open 固定）
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await; // m1 先入、m2 后入

    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep,
        MergeReport {
            pairs_scanned: 1,
            merged: 1, // M30: 政策——merge 等价即并（spec §B1）
            near_misses: 0,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        }
    );

    // M30: 政策——merge 等价即并（spec §B1）：早入者 m1 版本链快照后
    // 自动归档，reason = "merge: superseded by <晚者id>"（门面调用，
    // archived 即时对检索不可见，R-M2-4）；归档原件属软删（版本链可回滚）
    let earlier = lt.store.get_memory(&m1.id).await.unwrap().unwrap();
    assert_eq!(earlier.status, MemoryStatus::Archived, "早入者自动归档");
    let versions = versions_of(dir.path(), &m1.id);
    assert_eq!(versions.len(), 1, "归档落 1 条快照（可回滚）");
    assert_eq!(versions[0].1, "dream");
    assert_eq!(
        versions[0].2,
        format!("merge: superseded by {}", m2.id),
        "reason = merge: superseded by <晚者id>"
    );
    // 后入者不动（等价对的保留侧，B1 后 encode 产 active 的保留语义）
    assert_eq!(
        lt.store.get_memory(&m2.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "后入者保持 active"
    );
    assert!(
        versions_of(dir.path(), &m2.id).is_empty(),
        "后入者不得被动状态"
    );

    // 请求形状：system=MERGE_SYSTEM_PROMPT（逐字）；user=JSON
    // {a:{title,body}(先入者), b:{title,body}(后入者)}
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(MERGE_SYSTEM_PROMPT)
    );
    let user: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        user["a"]["body"].as_str().unwrap(),
        "数据库连接池耗尽，用 pgbouncer 做中间件后缓解。"
    );
    assert_eq!(
        user["b"]["body"].as_str().unwrap(),
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。"
    );

    // dream.merge 事件落库（actor=dream，payload 带报告字段——M30 起
    // conflicts_flagged 更名 merged；自动动作由 merged 计数 + 版本链快照
    // 可观测，不产 memories.approved 事件——既定裁定）
    assert!(merge_event_landed(&lt).await);
    let payload = dream_merge_payload(dir.path()).expect("dream.merge payload");
    assert_eq!(payload["pairs_scanned"], 1);
    assert_eq!(payload["merged"], 1);
    assert_eq!(payload["near_misses"], 0);

    // 幂等重跑：早入者已 archived → 不在 active 窗口，后入者独居一组无对
    // 可配；全零报告、不落事件、不重复归档
    let (_s2, chat2) = chat_returning(EQUIVALENT_TRUE).await;
    let rep2 = merge_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2, MergeReport::default(), "同对重跑不得重复归档");
    assert_eq!(versions_of(dir.path(), &m1.id).len(), 1, "重跑不得再落快照");
}

/// M30 翻案防重判（brief Step 1 测②，判重锚迁移）：等价对自动归档后人工
/// 翻案（早入者翻回 active）→ 重扫到此对时 filter_rejected 命中早入者
/// 版本链 `merge: superseded by <晚者id>` 落款 → 整对剔除——不重送 LLM、
/// 报告 merged==0、不落新事件、不重复归档。
#[tokio::test]
async fn human_flipped_earlier_member_is_not_re_archived() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // ① 等价 → 早入者自动归档（merged=1、LLM ×1、事件 ×1）
    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.merged, 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(dream_merge_event_count(dir.path()), 1);

    // ② 人工翻案：早入者翻回 active（archived→active 有回滚与恢复转移两条
    // 正门——REST 状态机拒绝 archived 直接翻转；这里走回滚，回滚到归档前 v1
    // 快照（active 行），modified_at 刷为翻案时刻、版本链落 human 落款。
    // 走恢复转移的同款用例见 human_restored_earlier_member_is_not_re_archived）
    lt.rollback(&m1.id, 1, "human:ui").await.unwrap();
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );

    // 重跑：判重锚（早入者链 superseded 落款）命中 → 整对剔除——不重送
    // LLM（调用数不增）、全零报告、不落新事件、不重新归档、不追加快照
    let rep2 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep2, MergeReport::default(), "翻案对不得进任何计数");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "不得再触 LLM（翻案防重判必须斩断在送裁之前）"
    );
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "人工翻案后必须保持 active（不重复归档）"
    );
    assert_eq!(dream_merge_event_count(dir.path()), 1, "不得落新事件");
    // m1 版本链仍 = 归档快照 + 人工回滚快照（各 1 条，无 dream 追加）
    let versions = versions_of(dir.path(), &m1.id);
    assert_eq!(versions.len(), 2, "不得追加版本快照");
    assert_eq!(versions[0].2, format!("merge: superseded by {}", m2.id));
    assert_eq!(versions[1].1, "human:ui");
    // 晚入者全程不动
    assert_eq!(
        lt.store.get_memory(&m2.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(versions_of(dir.path(), &m2.id).is_empty());
}

/// 翻案走恢复转移同效（brief Step 1 测② 的姊妹用例）：等价对自动归档后人工经
/// `restore_archived`（只翻状态位）把早入者翻回 active → 判重锚同样命中、整对剔除——
/// 不重送 LLM、全零报告、不落新事件、不重复归档；版本链两条的 reason 分别是归档落款与
/// `restore from archive`。
#[tokio::test]
async fn human_restored_earlier_member_is_not_re_archived() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // ① 等价 → 早入者自动归档（merged=1、LLM ×1、事件 ×1）
    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.merged, 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(dream_merge_event_count(dir.path()), 1);

    // ② 人工翻案：恢复转移只翻状态位——早入者翻回 active，modified_at 刷为翻案时刻、
    // 版本链落 human 落款（reason `restore from archive`）
    lt.restore_archived(&m1.id, "human:ui").await.unwrap();
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );

    // 重跑：判重锚（早入者链 superseded 落款）命中 → 整对剔除——不重送
    // LLM（调用数不增）、全零报告、不落新事件、不重新归档、不追加快照
    let rep2 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep2, MergeReport::default(), "翻案对不得进任何计数");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "不得再触 LLM（翻案防重判必须斩断在送裁之前）"
    );
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "人工翻案后必须保持 active（不重复归档）"
    );
    assert_eq!(dream_merge_event_count(dir.path()), 1, "不得落新事件");
    // m1 版本链仍 = 归档快照 + 人工恢复快照（各 1 条，无 dream 追加）
    let versions = versions_of(dir.path(), &m1.id);
    assert_eq!(versions.len(), 2, "不得追加版本快照");
    assert_eq!(
        versions[0].2,
        format!("merge: superseded by {}", m2.id),
        "第一条是归档落款"
    );
    assert_eq!(
        (versions[1].1.as_str(), versions[1].2.as_str()),
        (
            "human:ui",
            lingtai_store::backend::RESTORE_FROM_ARCHIVE_REASON
        ),
        "第二条是恢复转移写的那条"
    );
    // 晚入者全程不动
    assert_eq!(
        lt.store.get_memory(&m2.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(versions_of(dir.path(), &m2.id).is_empty());
}

/// M30 存量兼容（brief Step 1 测③）：版本链带旧前缀 `merge candidate:
/// ~<早者id>` 落款的存量 active 对（M30 前 dream 提议 conflict、人工翻回
/// active 的否决对）不触发自动归档——人工已裁的存量对不动（判重锚迁移的
/// 向后兼容）。
#[tokio::test]
async fn legacy_merge_candidate_pair_is_not_auto_archived() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 造存量否决对：模拟 M30 前流程——晚入者被置 conflict（旧 reason
    // 落款）后人工翻回 active（版本链留两条快照、状态回 active 窗口）
    lt.set_status(
        &m2.id,
        MemoryStatus::Conflict,
        "dream",
        &format!("merge candidate: ~{}", m1.id),
        None,
    )
    .await
    .unwrap();
    lt.set_status(
        &m2.id,
        MemoryStatus::Active,
        "human",
        "误判：两条各有价值",
        None,
    )
    .await
    .unwrap();

    // 重扫：存量落款兼容识别 → 整对剔除——不送 LLM、不自动归档早入者、
    // 不进计数、不落事件
    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep, MergeReport::default(), "存量否决对不得进任何计数");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "存量否决对不得触达 LLM"
    );
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "早入者不得被自动归档（人工已裁的存量对不动）"
    );
    assert!(
        versions_of(dir.path(), &m1.id).is_empty(),
        "早入者不得落任何快照"
    );
    assert!(!merge_event_landed(&lt).await, "不得落 dream.merge 事件");
    // 晚入者照旧保持 active（否决后的稳态）
    assert_eq!(
        lt.store.get_memory(&m2.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert_eq!(versions_of(dir.path(), &m2.id).len(), 2);
}

#[tokio::test]
async fn near_miss_records_pair_in_event_without_touching() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 近邻但 LLM 判不等价 → near_miss：不动状态、不落快照（M30 回归：
    // near_miss 路径与报告形状不变，merged==0）
    let (server, chat) =
        chat_returning(r#"{"equivalent":false,"reason":"细节互补，各有价值"}"#).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep,
        MergeReport {
            pairs_scanned: 1,
            merged: 0,
            near_misses: 1,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        }
    );
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "near_miss 不得动状态"
        );
        assert!(versions_of(dir.path(), &m.id).is_empty());
    }

    // 事件 payload 记对（a=早者、b=晚者、附 LLM 依据，供人工翻）
    let payload = dream_merge_payload(dir.path()).expect("dream.merge payload");
    assert_eq!(payload["near_misses"], 1);
    let pairs = payload["near_miss_pairs"].as_array().expect("pairs array");
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0]["a"].as_str().unwrap(), m1.id);
    assert_eq!(pairs[0]["b"].as_str().unwrap(), m2.id);
    assert_eq!(pairs[0]["reason"].as_str().unwrap(), "细节互补，各有价值");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn conflict_and_archived_members_do_not_participate() {
    // conflict 已置位（非 active）的记忆不参与窗口：即使向量最近也
    // 不进对——knn 的 KnnFilter（statuses=[active]，R-M4-1）与窗口状态
    // 过滤双保险
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 冲突成员与归档成员，向量都比 m1/m2 更近
    let conflict = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "被审计置冲突",
        "与流水矛盾而被人审计置为冲突状态的相似记忆。",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2));
    let archived = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "已被归档",
        "已被人归档退出使用的另一条相似记忆正文。",
    )
    .await;
    lt.store
        .upsert_vector(&conflict.id, 2, &[0.995, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&archived.id, 2, &[0.994, 0.1])
        .await
        .unwrap();
    lt.set_status(
        &conflict.id,
        MemoryStatus::Conflict,
        "tester",
        "测试置冲突",
        None,
    )
    .await
    .unwrap();
    lt.set_status(
        &archived.id,
        MemoryStatus::Archived,
        "tester",
        "manual: 测试归档",
        None,
    )
    .await
    .unwrap();

    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.pairs_scanned, 1, "只有 active 的 m1/m2 成对");
    assert_eq!(rep.merged, 1); // M30: 政策——merge 等价即并（spec §B1）
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // 归档的恰是 active 对的早入者（reason 指向晚入者保留侧），后入者保持
    // active；非 conflict/archived 者
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived,
        "M30：等价对早入者自动归档"
    );
    assert_eq!(
        versions_of(dir.path(), &m1.id)[0].2,
        format!("merge: superseded by {}", m2.id)
    );
    assert_eq!(
        lt.store.get_memory(&m2.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "M30：后入者保留侧不动"
    );

    // conflict/archived 成员原状不动（各自的置位快照恰 1 条，无 dream 追加）
    assert_eq!(
        lt.store
            .get_memory(&conflict.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Conflict
    );
    assert_eq!(
        versions_of(dir.path(), &conflict.id).len(),
        1,
        "既有 conflict 不得被追加快照"
    );
    assert_eq!(
        lt.store
            .get_memory(&archived.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived
    );
    assert_eq!(versions_of(dir.path(), &archived.id).len(), 1);
}

#[tokio::test]
async fn different_scope_or_type_never_pairs() {
    // 同 scope 同 type 才可能等价：异 scope / 异 type 的相似记忆不成对、
    // 不触达 LLM
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let a = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "连接池治理",
        "数据库连接池耗尽，用 pgbouncer 做中间件后缓解。",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2));
    let other_scope = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:other",
        "连接池治理",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2));
    let other_type = add_active(
        &lt,
        MemoryType::Semantic,
        "personal:hjx",
        "连接池规则",
        "数据库连接耗尽时应当部署 pgbouncer 连接池中间件缓解。",
    )
    .await;
    for (m, v) in [
        (&a, [0.99, 0.1]),
        (&other_scope, [0.98, 0.12]),
        (&other_type, [0.985, 0.11]),
    ] {
        lt.store.upsert_vector(&m.id, 2, &v).await.unwrap();
    }

    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep, MergeReport::default(), "异 scope/异 type 不成对");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "不成对不得触达 LLM"
    );
}

#[tokio::test]
async fn bad_json_5xx_classified_dead_chat_errs_round() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 坏 JSON：该对 skipped_parse_fail，记忆不动
    let (_s, chat) = chat_returning("这不是 JSON 对象（坏输出演示）").await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.pairs_scanned, 1);
    assert_eq!(rep.skipped_parse_fail, 1);
    assert_eq!(rep.merged, 0);

    // HTTP 5xx：该对 skipped_llm_error
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .expect(1)
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.skipped_llm_error, 1);
    assert_eq!(rep.merged, 0);

    // ChatClient 整轮不可达（连接被拒）→ Err（错误携带对成员 id）
    let dead = dead_chat();
    let err = merge_pass(Arc::clone(&lt), &dead, 50, false)
        .await
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains(&m1.id) && msg.contains(&m2.id),
        "整轮失败错误应携带对成员 id：{msg}"
    );
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "失败分类下记忆不动"
        );
    }
}

#[tokio::test]
async fn scan_zero_returns_all_zero_report_without_side_effects() {
    // scan=0 = 归并级整体关闭：全零报告、不触 LLM、不落事件
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 0, false).await.unwrap();
    assert_eq!(rep, MergeReport::default(), "scan=0 → 全零报告");
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(
        !merge_event_landed(&lt).await,
        "空转轮不落 dream.merge 事件"
    );
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "scan=0 不得动状态"
        );
    }
}

#[tokio::test]
async fn bm25_fallback_pairs_without_vectors() {
    // 无向量行（未配置 embedding 的常态）→ BM25 交叉检索近似：相似对
    // 成对进 LLM，等价 → 早入者自动归档（M30: 政策——merge 等价即并，
    // spec §B1）
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let m1 = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "连接池治理",
        "数据库连接池耗尽时用 pgbouncer 做连接池中间件缓解",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2)); // 窗口序与 created_at 序确定
    let m2 = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "连接池治理",
        "数据库连接经常耗尽部署 pgbouncer 连接池中间件缓解",
    )
    .await;

    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep,
        MergeReport {
            pairs_scanned: 1,
            merged: 1,
            near_misses: 0,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        },
        "BM25 退化路径：相似对成对并自动归并"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "恰一对送裁"
    );
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived,
        "M30：早入者自动归档"
    );
    assert_eq!(
        lt.store.get_memory(&m2.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "M30：后入者保留侧不动"
    );
}

/// M6-A1（near_miss 记忆化）：近邻但判不等价的对落 dream_state `nm:<早者>:<晚者>`
/// 键（值=成员 modified_at 水位）；对未变的后续轮次整对剔除——不重送 LLM
/// （pairs_scanned=0）、不落新事件（零堆积）；任一成员被编辑（modified_at
/// 推进）→ 过期重判并刷新水位。
#[tokio::test]
async fn near_miss_pair_is_memoized_until_member_edited() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 第一轮：判不等价 → near_miss 计数 + 事件落库 + nm: 键落库
    let (_s, chat) = chat_returning(r#"{"equivalent":false,"reason":"细节互补"}"#).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.near_misses, 1);
    assert_eq!(dream_merge_event_count(dir.path()), 1);
    let nm_key = lingtai_dream::merge::near_miss_key(&m1.id, &m2.id);
    let m2_now = lt.store.get_memory(&m2.id).await.unwrap().unwrap();
    assert_eq!(
        lt.store.get_dream_state(&nm_key).await.unwrap().as_deref(),
        Some(m2_now.modified_at.as_str()),
        "nm: 值 = 裁决时成员 modified_at 水位（两成员未动 → 取较晚者）"
    );

    // 第二轮（稳态）：成员未变 → 整对剔除，不重送、零事件堆积
    let rep2 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep2, MergeReport::default(), "记忆化的近邻对不得重送重判");
    assert_eq!(dream_merge_event_count(dir.path()), 1, "稳态零事件堆积");
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "稳态轮不得动状态"
        );
    }

    // 编辑早者（update 刷 modified_at）→ 水位推进 → 过期重判
    std::thread::sleep(Duration::from_millis(2));
    let edited = lt
        .update(
            &m1.id,
            &NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: Some("连接池治理甲（改）".into()),
                body: m1.body.clone(),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec!["lt:file:notes/x.md".into()],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            },
            "human",
            "补充细节后重新评估",
        )
        .await
        .unwrap();
    let rep3 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep3,
        MergeReport {
            pairs_scanned: 1,
            merged: 0,
            near_misses: 1,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        },
        "成员被编辑 → 过期重判（新对/过期对才落事件）"
    );
    assert_eq!(dream_merge_event_count(dir.path()), 2);
    // 水位刷新为编辑后的新 modified_at（早者较晚 → 水位 = 早者新值）
    assert_eq!(
        lt.store.get_dream_state(&nm_key).await.unwrap().as_deref(),
        Some(edited.modified_at.as_str()),
        "重判后 nm: 水位刷新"
    );
}

/// M6-A2（翻案对解锁语义，M30 判重锚迁移后仍保留）：人工翻案的对落
/// dream_state `mj:<早者>:<晚者>` 键（值=`<代数>:<翻案时刻水位>`）抑制
/// 重归档；任一成员**后来被编辑**（modified_at 推过翻案时刻）→ 解锁重判
/// ——修复"later 编辑不解锁"的字面语义；而翻案自身（archived→active
/// 翻转，同样刷 modified_at）不得解锁，重归档环不得复活。
#[tokio::test]
async fn flipped_pair_unlocks_on_member_edit_but_not_on_flip() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 第一轮：等价 → 早入者自动归档（M30: 政策——merge 等价即并，spec §B1）
    let (_s, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.merged, 1);

    // 人工翻案：早入者回滚翻回 active（翻案的正门之一；modified_at 刷为
    // 翻案时刻——恢复转移同效）
    lt.rollback(&m1.id, 1, "human").await.unwrap();
    let m1_flipped = lt.store.get_memory(&m1.id).await.unwrap().unwrap();

    // 第二轮：翻案记忆化（mj: 键）→ 整对剔除（不重送、不进计数、不落事件）
    let rep2 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep2, MergeReport::default(), "翻案对不得重归档");
    let mj_key = lingtai_dream::merge::rejected_key(&m1.id, &m2.id);
    assert_eq!(
        lt.store.get_dream_state(&mj_key).await.unwrap().as_deref(),
        Some(format!("1:{}", m1_flipped.modified_at).as_str()),
        "mj: 值 = <代数>:<成员 modified_at 水位>（首次翻案 → 1:翻案时刻）"
    );
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "翻案后保持 active"
    );
    assert_eq!(versions_of(dir.path(), &m1.id).len(), 2, "不得追加版本快照");

    // 编辑晚入者（update 刷 modified_at 推过翻案时刻）→ 解锁重判 → 再次归档
    std::thread::sleep(Duration::from_millis(2));
    lt.update(
        &m2.id,
        &NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("连接池治理乙（改）".into()),
            body: m2.body.clone(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:file:notes/x.md".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        },
        "human",
        "编辑后内容可能变化，重判",
    )
    .await
    .unwrap();
    let rep3 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep3,
        MergeReport {
            pairs_scanned: 1,
            merged: 1, // M30: 政策——merge 等价即并（spec §B1）
            near_misses: 0,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        },
        "成员被编辑 → 解锁重判（永久抑制语义修复）"
    );
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived,
        "解锁重判后等价 → 再次自动归档"
    );

    // 再次人工翻案（回滚到第二次归档前的 v3 快照）→ 再跑：翻案自身不
    // 构成"编辑"，不得解锁（重归档环不复活）
    lt.rollback(&m1.id, 3, "human").await.unwrap();
    let rep4 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep4, MergeReport::default(), "新一次翻案照旧抑制");
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    // 版本链 = 归档 + 翻案 + 归档 + 翻案（4 条），两轮抑制轮不追加
    assert_eq!(versions_of(dir.path(), &m1.id).len(), 4);
}

/// 对照：被翻案对解锁重判后若 LLM 判不等价 → 落入 near_miss 记忆化
/// （nm:/mj: 两套并存互不覆盖），后续轮次照旧安静。
#[tokio::test]
async fn unlocked_flipped_pair_memoizes_as_near_miss_when_false() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 归档 → 翻案（经回滚翻回 active）→ 编辑解锁 → 判不等价
    let (_s1, chat_true) = chat_returning(EQUIVALENT_TRUE).await;
    merge_pass(Arc::clone(&lt), &chat_true, 50, false)
        .await
        .unwrap();
    lt.rollback(&m1.id, 1, "human").await.unwrap();
    let (_s2, chat_false) = chat_returning(r#"{"equivalent":false,"reason":"互补"}"#).await;
    let rep2 = merge_pass(Arc::clone(&lt), &chat_false, 50, false)
        .await
        .unwrap();
    assert_eq!(
        rep2,
        MergeReport::default(),
        "翻案记忆未过期（无编辑）→ 仍抑制"
    );

    std::thread::sleep(Duration::from_millis(2));
    lt.update(
        &m2.id,
        &NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("连接池治理乙（改）".into()),
            body: m2.body.clone(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:file:notes/x.md".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        },
        "human",
        "编辑解锁",
    )
    .await
    .unwrap();
    let rep3 = merge_pass(Arc::clone(&lt), &chat_false, 50, false)
        .await
        .unwrap();
    assert_eq!(rep3.near_misses, 1, "解锁后判不等价 → near_miss");
    assert!(
        lt.store
            .get_dream_state(&lingtai_dream::merge::near_miss_key(&m1.id, &m2.id))
            .await
            .unwrap()
            .is_some()
    );

    // 后续轮次：nm: 新鲜 → 安静（两套记忆并存，同一对不再触达 LLM）
    let rep4 = merge_pass(Arc::clone(&lt), &chat_false, 50, false)
        .await
        .unwrap();
    assert_eq!(rep4, MergeReport::default());
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "翻案后保持 active（判不等价不动状态）"
    );
}

/// M6-B（A2 递延 Minor）：解锁轮的 `mj:` 记忆刷新延迟到 LLM 裁决落点——
/// 预写会被该轮瞬时失败（HTTP 5xx → skipped_llm_error）吞掉一次编辑解锁
/// （记忆已"新鲜"，下轮直接抑制，重判要等下一次成员写入）。修复后：
/// 失败轮 `mj:` 原样，下轮照常重判；`Ok(false)` 落点连同 `nm:` 一起刷新。
#[tokio::test]
async fn flipped_pair_unlock_survives_transient_llm_failure() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;
    let mj_key = lingtai_dream::merge::rejected_key(&m1.id, &m2.id);

    // 归档 → 人工翻案（经回滚翻回 active）→ 首次检测落 `mj:`（1:翻案时刻水位）
    let (_s1, chat_true) = chat_returning(EQUIVALENT_TRUE).await;
    merge_pass(Arc::clone(&lt), &chat_true, 50, false)
        .await
        .unwrap();
    lt.rollback(&m1.id, 1, "human").await.unwrap();
    let rep2 = merge_pass(Arc::clone(&lt), &chat_true, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2, MergeReport::default(), "翻案对首轮即抑制");
    let memo_at_flip = lt.store.get_dream_state(&mj_key).await.unwrap().unwrap();
    assert!(memo_at_flip.starts_with("1:"), "首次检测应落 1:<水位>");

    // 成员编辑 → 解锁待重判；该轮 LLM 恒 5xx（瞬时失败，非不可达）
    std::thread::sleep(Duration::from_millis(2));
    lt.update(
        &m1.id,
        &NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("连接池治理甲（改）".into()),
            body: m1.body.clone(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:file:notes/x.md".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        },
        "human",
        "编辑后内容可能变化，重判",
    )
    .await
    .unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .expect(1)
        .mount(&server)
        .await;
    let chat_500 = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep3 = merge_pass(Arc::clone(&lt), &chat_500, 50, false)
        .await
        .unwrap();
    assert_eq!(rep3.skipped_llm_error, 1, "解锁对已送裁（未被吞）");
    assert_eq!(
        lt.store.get_dream_state(&mj_key).await.unwrap().as_deref(),
        Some(memo_at_flip.as_str()),
        "失败轮 mj: 不得预写刷新——否则下轮被'新鲜'抑制，编辑解锁被吞"
    );

    // 下轮 LLM 恢复 → 编辑解锁未被吞，照常重判；判不等价 → 落点刷新
    let (_s2, chat_false) = chat_returning(r#"{"equivalent":false,"reason":"互补"}"#).await;
    let rep4 = merge_pass(Arc::clone(&lt), &chat_false, 50, false)
        .await
        .unwrap();
    assert_eq!(
        rep4,
        MergeReport {
            pairs_scanned: 1,
            merged: 0,
            near_misses: 1,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        },
        "瞬时失败不吞编辑解锁：下轮照常重判"
    );
    let wm = pair_watermark_of(&lt, &m1, &m2).await;
    assert_eq!(
        lt.store.get_dream_state(&mj_key).await.unwrap().as_deref(),
        Some(format!("1:{wm}").as_str()),
        "Ok(false) 裁决落点应刷新 mj:（代数未变、水位推进至编辑后）"
    );
    assert!(
        lt.store
            .get_dream_state(&lingtai_dream::merge::near_miss_key(&m1.id, &m2.id))
            .await
            .unwrap()
            .is_some(),
        "落点同时落 nm:"
    );

    // 稳态：两套记忆新鲜 → 安静
    let rep5 = merge_pass(Arc::clone(&lt), &chat_false, 50, false)
        .await
        .unwrap();
    assert_eq!(rep5, MergeReport::default());
}

/// 成员当前 modified_at 较晚者（`pair_watermark` 同口径，测试侧观察用）。
async fn pair_watermark_of(lt: &Lingtai, m1: &Memory, m2: &Memory) -> String {
    let a = lt.store.get_memory(&m1.id).await.unwrap().unwrap();
    let b = lt.store.get_memory(&m2.id).await.unwrap().unwrap();
    std::cmp::max(&a.modified_at, &b.modified_at).clone()
}

/// 捕获 tracing 输出的共享缓冲（MakeWriter，同 upgrade/serve 测试模式）。
#[derive(Clone)]
struct SharedBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for SharedBuf {
    type Writer = SharedBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// T2 fix Important-1 同模式回归（M45 语义更新）：BM25 退化路径把
/// title+\n\n+body 直接喂查询引擎——正文含 `error:` 前缀（未知字段）或
/// 不成对引号时，M45 前 [`Lingtai::bm25_search`] 严格解析报 Err、成员
/// 单点孤立；M45 起该入口 DSL 安全化（lenient 挽救），坏文本成员查询
/// 不再 Err（词项无重叠 → 零近邻，不进任何对），其余成员照常成对进
/// LLM，整轮 Ok 且**不再产生孤立 warn**（孤立路保留给真 IO/引擎错误）。
#[tokio::test]
async fn bm25_fallback_salvages_member_with_unparseable_query_text() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());

    // 坏文本成员：`error:connection` 被解析为未知字段 error（另带一只
    // 不成对引号双保险）；文本与正常对无词项重叠 → 后者检索不会命中它，
    // 断言可确定。正常相似对 a/b 同 scope 同 type 走退化路径成对。
    let bad = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "报错记录",
        "error:connection refused 他说\"尽快修复",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2));
    let a = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "连接池治理",
        "数据库连接池耗尽时用 pgbouncer 做连接池中间件缓解",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2));
    let b = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:hjx",
        "连接池治理",
        "数据库连接经常耗尽部署 pgbouncer 连接池中间件缓解",
    )
    .await;

    // warn 捕获：线程局部默认 subscriber（#[tokio::test] 单线程 runtime，
    // poll 与断言同线程，await 期间的事件照进缓冲）
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let (_s, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .expect("坏查询文本成员必须单点跳过，整轮 Ok（T2 fix Important-1）");
    drop(_guard);

    // 正常相似对照常成对进 LLM；坏文本成员不参与任何对
    assert_eq!(rep.pairs_scanned, 1);
    assert_eq!(rep.merged, 1); // M30: 政策——merge 等价即并（spec §B1）
    assert_eq!(
        lt.store.get_memory(&bad.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "坏文本成员不得被归档"
    );
    let merged_versions = versions_of(dir.path(), &a.id);
    assert_eq!(merged_versions.len(), 1);
    assert_eq!(
        merged_versions[0].2,
        format!("merge: superseded by {}", b.id)
    );

    // M45 锁（review 收窄）：DSL 炸类坏文本不再孤立——坏成员 id 与
    // "isolated" 措辞不得同现（只断言本成员，不否定整段日志的无关
    // isolated 用词；该 warn 只剩真 IO/引擎错误的失败语义）
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        !(log.contains(&bad.id) && log.contains("isolated")),
        "DSL 炸类坏成员不得再触发孤立 warn（M45 根治锁）：{log}"
    );

    // 重跑幂等：坏文本常驻窗口，第二轮仍 Ok（a 已 archived 退出窗口，
    // b/bad 无词项重叠不成对 → 全零）
    let (_s2, chat2) = chat_returning(EQUIVALENT_TRUE).await;
    let rep2 = merge_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2, MergeReport::default());
}

/// dream.merge 事件累计条数（直查 events 表）。
fn dream_merge_event_count(data_dir: &std::path::Path) -> i64 {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM events WHERE kind = 'dream.merge'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

/// fix Important-1（人工翻案后的重归档环，M30 判重锚迁移）：等价对自动
/// 归档 → 人工把早入者回滚翻回 active（"误判"翻案——翻案有回滚与恢复转移
/// 两条正门，这里走回滚；两者都刷 modified_at、同效）
/// → 翻案刷 modified_at 使其浮回窗口顶、文本/向量未变——若无滤除，
/// 同对每轮重送 LLM 重判等价再归档，人工无限复读。修复语义：早入者
/// 版本链中已存在 `merge: superseded by <该晚者id>` 快照 = 同对已自动
/// 归并且被人工翻案 → 整对剔除（不送 LLM、不进任何计数、不落事件）；
/// 无此历史的新对照常自动归并。
#[tokio::test]
async fn human_flipped_pair_is_not_re_merged() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await;

    // 第一轮：等价 → 早入者自动归档，dream.merge 事件 ×1、LLM ×1
    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep.merged, 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(dream_merge_event_count(dir.path()), 1);

    // 人工翻案：把早入者回滚翻回 active（翻案的正门之一；版本链落
    // human 快照；modified_at 被刷新 → 浮到 modified_at DESC 窗口顶）
    lt.rollback(&m1.id, 1, "human").await.unwrap();
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );

    // 再跑同轮内容：被翻案对整对剔除——不送 LLM（调用数不增）、全零
    // 报告（不进任何计数）、不落新事件、不重新归档、不追加版本快照
    let rep2 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(rep2, MergeReport::default(), "翻案对不得进任何计数");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "不得再触 LLM（重归档环必须斩断在送裁之前）"
    );
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "人工翻案后必须保持 active"
    );
    assert_eq!(dream_merge_event_count(dir.path()), 1, "不得落新事件");
    // m1 版本链仍 = 归档快照 + 人工翻案快照（各 1 条，无 dream 追加）
    let versions = versions_of(dir.path(), &m1.id);
    assert_eq!(versions.len(), 2, "不得追加版本快照");
    assert_eq!(versions[0].2, format!("merge: superseded by {}", m2.id));
    assert_eq!(versions[1].1, "human");
    assert_eq!(
        lt.store.get_memory(&m2.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "晚者全程不动"
    );

    // 对照组：无历史 superseded 快照的新对（不同 scope = 独立分组）照常
    // 送裁、照常自动归并——翻案滤除按 (早者, 晚者) 精确匹配，不误伤
    let m3 = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:ctl",
        "构建提速甲",
        "前端构建太慢，换 esbuild 后明显提速。",
    )
    .await;
    std::thread::sleep(Duration::from_millis(2));
    let m4 = add_active(
        &lt,
        MemoryType::Episodic,
        "personal:ctl",
        "构建提速乙",
        "前端构建很慢，迁移到 esbuild 后提速明显。",
    )
    .await;
    lt.store
        .upsert_vector(&m3.id, 2, &[0.9, 0.4])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&m4.id, 2, &[0.89, 0.42])
        .await
        .unwrap();
    let rep3 = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep3,
        MergeReport {
            pairs_scanned: 1,
            merged: 1, // M30: 政策——merge 等价即并（spec §B1）
            near_misses: 0,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        },
        "新对（无翻案历史）照常自动归并"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "对照组恰一次新 LLM 调用"
    );
    assert_eq!(
        lt.store.get_memory(&m3.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived
    );
    assert_eq!(
        versions_of(dir.path(), &m3.id)[0].2,
        format!("merge: superseded by {}", m4.id)
    );
    // 被翻案的 m1 仍保持 active（对照组归并不波及）
    assert_eq!(
        lt.store.get_memory(&m1.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
}

/// 把一条已有记忆置顶：照旧行重建待写入形态，只把置顶位置真。
async fn pin(lt: &Lingtai, m: &Memory) {
    lt.update(
        &m.id,
        &NewMemory {
            type_: m.type_.clone(),
            scope: m.scope.clone(),
            title: m.title.clone(),
            body: m.body.clone(),
            confidence: m.confidence,
            status: m.status.clone(),
            tags: m.tags.clone(),
            sources: m.sources.clone(),
            expires_at: m.expires_at.clone(),
            trigger_at: m.trigger_at.clone(),
            fired_at: m.fired_at.clone(),
            occurred_at: Some(m.occurred_at.clone()),
            pinned: Some(true),
        },
        "human:hjx",
        "pin",
    )
    .await
    .unwrap();
}

/// 早入者是置顶行 → 整对不动：不送 LLM、不计数（报告全零，稳态每轮安静）、
/// 不归档、两行都 active；空转轮不落 dream.merge 事件。
#[tokio::test]
async fn pinned_earlier_member_skips_the_pair() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await; // m1 先入、m2 后入
    pin(&lt, &m1).await;

    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep,
        MergeReport::default(),
        "置顶的早入者不自动归档：整对不计数"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "置顶对不送 LLM"
    );
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "两行都保持 active"
        );
    }
    assert_eq!(
        versions_of(dir.path(), &m1.id).len(),
        1,
        "只有置顶那一格快照，没有归档快照"
    );
    assert!(
        !merge_event_landed(&lt).await,
        "空转轮不落 dream.merge 事件"
    );
}
