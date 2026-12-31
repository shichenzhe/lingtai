//! 升级级（upgrade_pass）行为测试（brief M5-T2；M30 修订）：wiremock 假
//! chat 与 tempdir 库，覆盖跨场景相似簇 → 自动批准生效（M30，spec §B1：
//! semantic 提议直接 active + 同轮归档簇原件 + memories.approved 事件，
//! 推翻 M5「升级永不自动生效」）、存量 pending 提议兼容（人工批准后延迟
//! 对账）、人工驳回 + 原件 rollback 复活、同 session 场景独立性、幂等
//! 重跑 skipped_dup、批准对账归档 + reason + 幂等、无向量 BM25 退化聚类
//! （R-M5-4）、无指针不参与、upgrade=false、坏 JSON/HTTP 5xx/宕机分类、
//! scan=0 全零，以及请求形状与 dream.upgrade 事件。

use std::sync::Arc;
use std::time::Duration;

use lingtai_dream::UpgradeReport;
use lingtai_dream::upgrade::UPGRADE_SYSTEM_PROMPT;
use lingtai_dream::upgrade_pass;
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_types::model::{
    Memory, MemoryStatus, MemoryType, NewMemory, NewTranscript, TranscriptRecord,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const UPGRADE_TRUE: &str = "{\"upgrade\":true,\"title\":\"连接池规则\",\"body\":\"数据库连接耗尽时部署 pgbouncer 连接池中间件缓解。\",\"tags\":[\"运维\"]}";

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
/// 不设 expect 次数：空窗/不合格轮次不会触达 LLM，drop 校验不得因此报错。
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

async fn upsert_transcript(lt: &Lingtai, session: &str, content: &str) -> TranscriptRecord {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: session.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record
}

/// 一条 active episodic 记忆，sources 指向给定 transcript（`lt:t:<machine>:<date>:<id>`）。
async fn active_episodic(
    lt: &Lingtai,
    title: &str,
    body: &str,
    transcript: &TranscriptRecord,
) -> Memory {
    active_episodic_in_scope(lt, "personal:hjx", title, body, transcript).await
}

/// 一条指定 scope 的 active episodic（M22 双 scope 聚类门测试用；
/// 其余同 [`active_episodic`]——两位 owner 的 episodic 同库不同 scope，
/// 即 M18 逐 owner encode 打破「同批同 scope」旧不变量后的真实形态）。
async fn active_episodic_in_scope(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    body: &str,
    transcript: &TranscriptRecord,
) -> Memory {
    let date = transcript.at.split('T').next().unwrap_or("");
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!(
            "lt:t:{}:{}:{}",
            transcript.machine, date, transcript.id
        )],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// 直查 memory_versions（version_no, actor, reason）：对账归档时的快照/
/// actor/reason 断言用（独立连接只读直查，WAL 允许并发读）。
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

async fn semantics_of(lt: &Lingtai, status: MemoryStatus) -> Vec<Memory> {
    lt.store
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::Semantic)),
            Some(&status),
            None,
            None,
            None,
            100,
            0,
        )
        .await
        .unwrap()
}

async fn upgrade_event_landed(lt: &Lingtai) -> bool {
    lt.store
        .list_recent_events(10)
        .await
        .unwrap()
        .iter()
        .any(|(_, kind, actor, _)| kind == lingtai_dream::EVENT_DREAM_UPGRADE && actor == "dream")
}

/// 直查 events 表的指定 kind payload 列表（M30；沿 encode 测试同款只读
/// 连接——list_recent_events 不回 payload，逐条 payload 断言用）。
fn event_payloads(data_dir: &std::path::Path, kind: &str) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT payload FROM events WHERE kind = ?1 ORDER BY id ASC")
        .unwrap();
    stmt.query_map([kind], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .map(|p| serde_json::from_str(&p).unwrap())
        .collect()
}

/// 跨场景相似对（近向量）播种：两个不同 session 的 transcript + 指向各自
/// 的 active episodic（2 维近向量 → 余弦 > 0.80 连通）。
async fn seed_cross_scene_pair(lt: &Lingtai) -> (Memory, Memory) {
    let t1 = upsert_transcript(lt, "s-1", "会话一内容").await;
    std::thread::sleep(Duration::from_millis(2)); // ULID 时间戳递增
    let t2 = upsert_transcript(lt, "s-2", "会话二内容").await;
    let m1 = active_episodic(
        lt,
        "连接池治理甲",
        "数据库连接池耗尽，用 pgbouncer 做中间件后缓解。",
        &t1,
    )
    .await;
    let m2 = active_episodic(
        lt,
        "连接池治理乙",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
        &t2,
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

/// （M30，spec §B1——推翻 M5「升级永不自动生效」）升格提议自动批准生效：
/// LLM upgrade=true 的簇 → semantic 提议直接 **active** + **同轮对账归档**
/// 全部簇原件（reason `upgraded to <semantic_id>`）+ `memories.approved`
/// 审计事件（pipeline="upgrade"、reason="auto: upgrade"）；报告
/// reconciled_archived 涵盖同轮即时归档。幂等重跑：原件已 archived 自然
/// 退出 active 窗口，零动作零产出。
#[tokio::test]
async fn upgrade_auto_approves_archives_originals_and_events_same_round() {
    let dir = tempfile::tempdir().unwrap();
    // dims=2：直接挂二维近向量走余弦聚类路径（R-M3-6：vec0 维度 open 固定）
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_cross_scene_pair(&lt).await;

    let (server, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(
        rep,
        UpgradeReport {
            clusters_scanned: 1,
            proposals_created: 1,
            reconciled_archived: 2, // M30：同轮即时归档计入报告
            skipped_dup: 0,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        }
    );

    // 提议：M30 自动批准——active semantic / confidence 0.6（遥测字段，
    // spec §B1 不做批准门）/ scope=成员 scope / sources=成员 lt:e: 指针
    let actives = semantics_of(&lt, MemoryStatus::Active).await;
    assert_eq!(actives.len(), 1);
    let sem = &actives[0];
    assert_eq!(sem.type_, MemoryType::Semantic);
    assert_eq!(sem.confidence, 0.6);
    assert_eq!(sem.scope, "personal:hjx");
    assert_eq!(sem.title.as_deref(), Some("连接池规则"));
    assert_eq!(sem.tags, vec!["运维".to_string()]);
    let mut sources = sem.sources.clone();
    sources.sort();
    let mut expect = vec![format!("lt:e:{}", m1.id), format!("lt:e:{}", m2.id)];
    expect.sort();
    assert_eq!(sources, expect, "sources = 全部成员的 lt:e: 指针");

    // 同轮归档：原件 archived + 版本快照 actor="dream"、reason 指向提议
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Archived,
            "M30: 政策——提议 active 即生效，原件同轮归档"
        );
        let versions = versions_of(dir.path(), &m.id);
        assert_eq!(versions.len(), 1, "归档落 1 条快照（可回滚）");
        assert_eq!(versions[0].1, "dream");
        assert_eq!(
            versions[0].2,
            format!("upgraded to {}", sem.id),
            "reason = upgraded to <semantic_id>"
        );
    }

    // memories.approved 审计事件（观测面沿 dream.encode 断言同款：kind +
    // actor；payload 三面断言直查 events 表——list_recent_events 不回 payload）
    let events = lt.store.list_recent_events(10).await.unwrap();
    assert!(
        events.iter().any(|(_, kind, actor, _)| {
            kind == lingtai_memory::events::EVENT_MEMORIES_APPROVED && actor == "dream"
        }),
        "events 表应含 kind=memories.approved、actor=dream：{events:?}"
    );
    let payloads = event_payloads(dir.path(), lingtai_memory::events::EVENT_MEMORIES_APPROVED);
    assert_eq!(payloads.len(), 1, "每条升格提议恰一条 approved 事件");
    assert_eq!(
        payloads[0]["memory_id"], sem.id,
        "payload.memory_id 指向提议"
    );
    assert_eq!(payloads[0]["pipeline"], "upgrade");
    assert_eq!(payloads[0]["reason"], "auto: upgrade");

    // 请求形状：system=UPGRADE_SYSTEM_PROMPT（逐字）；user=JSON {memories:[{title,body}×2]}
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(UPGRADE_SYSTEM_PROMPT)
    );
    let user: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let members = user["memories"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    let bodies: Vec<&str> = members
        .iter()
        .map(|m| m["body"].as_str().unwrap())
        .collect();
    assert!(bodies.contains(&"数据库连接池耗尽，用 pgbouncer 做中间件后缓解。"));
    assert!(bodies.contains(&"数据库连接经常耗尽，部署 pgbouncer 中间件缓解。"));

    // dream.upgrade 事件随轮落，payload 的 reconciled_archived 涵盖同轮归档
    assert!(upgrade_event_landed(&lt).await);
    let ups = event_payloads(dir.path(), lingtai_dream::EVENT_DREAM_UPGRADE);
    assert_eq!(ups.len(), 1);
    assert_eq!(
        ups[0]["reconciled_archived"], 2,
        "报告 reconciled_archived 计数涵盖同轮即时归档"
    );

    // 幂等重跑：原件已 archived → 退出 active 窗口（也不被引用计数），
    // 零动作零产出
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep2 = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2, UpgradeReport::default(), "重跑不得重复提议");
    assert_eq!(
        semantics_of(&lt, MemoryStatus::Active).await.len(),
        1,
        "既有提议原样在场"
    );
}

/// （M30 存量兼容）政策前落库的 pending 提议不走自动生效：同一轮内新
/// 提议自动批准 + 同轮归档**其**簇原件，存量 pending 提议的原件不动
/// （对账的 active 守卫仍生效）；人工批准（置 active）后下一轮轮首对账
/// 归档——延迟对账路径保留（人工批准面仍可处置既有提议）。
#[tokio::test]
async fn legacy_pending_proposal_keeps_delayed_reconciliation_path() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    // 新政策簇：跨场景近向量对（本轮自动批准）
    let (m1, m2) = seed_cross_scene_pair(&lt).await;
    // 存量：pending semantic 提议（M30 政策前落库形态）+ 其原件 m3
    let t3 = upsert_transcript(&lt, "s-3", "会话三").await;
    let m3 = active_episodic(&lt, "存量原件", "被政策前 pending 提议引用的原件。", &t3).await;
    let legacy = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("政策前提议".into()),
            body: "M30 之前落库的存量 pending 升格提议正文。".into(),
            confidence: 0.6,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![format!("lt:e:{}", m3.id)],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    // 同轮自动批准 + 同轮归档只指向新提议的簇原件；m3 被（存量提议的）
    // sources 引用 → dup 滤除
    assert_eq!(rep.proposals_created, 1);
    assert_eq!(rep.reconciled_archived, 2, "同轮归档仅新提议的 m1/m2");
    assert_eq!(rep.skipped_dup, 1, "m3 仍被存量提议引用，幂等滤除");
    assert_eq!(
        lt.store.get_memory(&m3.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "存量 pending 提议不触发同轮/轮首归档（active 守卫）"
    );
    assert!(
        versions_of(dir.path(), &m3.id).is_empty(),
        "存量提议的原件不得落快照"
    );
    let got = lt.store.get_memory(&legacy.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Pending, "存量提议原样不动");
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Archived,
            "新提议的原件同轮归档"
        );
    }

    // 人工批准存量提议（REST 纯状态翻转的同款门面调用）→ 下一轮轮首
    // 对账归档其原件（延迟对账路径保留）
    lt.set_status(
        &legacy.id,
        MemoryStatus::Active,
        "human:accept",
        "approve legacy proposal",
        None,
    )
    .await
    .unwrap();
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep2 = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2.reconciled_archived, 1, "人工批准后延迟对账归档 m3");
    assert_eq!(
        lt.store.get_memory(&m3.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived
    );
    assert_eq!(
        versions_of(dir.path(), &m3.id)[0].2,
        format!("upgraded to {}", legacy.id),
        "延迟对账落款指向存量提议"
    );
}

/// （M30 回滚路径）自动批准可人工翻案：人工归档提议（active→archived
/// 合法流转）后，原件经 rollback 复活——archived 复活不走 set_status
/// （状态机拒绝；离开归档态走 rollback 或恢复转移这两个正门，版本链追加
/// 不截断）；翻案后指针仍在（已归档）提议的 sources → dup 滤除防重提，
/// 机器不覆盖人裁。
#[tokio::test]
async fn auto_upgrade_can_be_manually_rejected_and_originals_revived() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_cross_scene_pair(&lt).await;

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!((rep.proposals_created, rep.reconciled_archived), (1, 2));
    let actives = semantics_of(&lt, MemoryStatus::Active).await;
    let sem = &actives[0];

    // 人工驳回提议：active→archived 合法流转
    lt.set_status(
        &sem.id,
        MemoryStatus::Archived,
        "human:ui",
        "reject: auto-upgrade overturned",
        None,
    )
    .await
    .unwrap();

    // 原件复活：set_status 被 archived 守卫拒绝（合法流转断言——离开归档态
    // 走 rollback 或恢复转移，不是直接 set_status）
    let err = lt
        .set_status(&m1.id, MemoryStatus::Active, "human:ui", "revive", None)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("use rollback"),
        "archived 复活须走 rollback：{err:#}"
    );
    // rollback 到 v1（归档前 active 快照）：状态翻回 active，链追加不截断
    for m in [&m1, &m2] {
        let revived = lt.rollback(&m.id, 1, "human:ui").await.unwrap();
        assert_eq!(revived.status, MemoryStatus::Active);
        let versions = versions_of(dir.path(), &m.id);
        assert_eq!(versions.len(), 2, "归档快照 + 回滚快照，链不截断");
        assert_eq!(versions[0].2, format!("upgraded to {}", sem.id));
        assert_eq!(versions[1].2, "rollback to version 1");
    }

    // 翻案后重跑：原件虽回 active 窗口，但（已归档）提议的 sources 仍
    // 引用 → dup 滤除，不重复提议
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep2 = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2.skipped_dup, 2, "翻案后的原件被指针引用 → dup 滤除");
    assert_eq!(
        rep2.proposals_created, 0,
        "不得重复提议（人工翻案不被覆盖）"
    );
    assert!(
        semantics_of(&lt, MemoryStatus::Active).await.is_empty(),
        "驳回后无任何 active semantic"
    );
}

#[tokio::test]
async fn same_session_pair_is_not_upgraded() {
    // 场景独立性：同一 transcript（同 session；store 按 (machine, session)
    // 去重，同 session 单行）产出的两条相似 episodic → 簇不跨场景，不送
    // LLM、不产出
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let t1 = upsert_transcript(&lt, "s-1", "同会话流水").await;
    let m1 = active_episodic(&lt, "同会话甲", "数据库连接耗尽的排查记录甲。", &t1).await;
    let m2 = active_episodic(&lt, "同会话乙", "数据库连接耗尽的排查记录乙。", &t1).await;
    lt.store
        .upsert_vector(&m1.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&m2.id, 2, &[0.98, 0.12])
        .await
        .unwrap();

    let (server, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep, UpgradeReport::default(), "同场景簇不计入任何桶");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "不跨场景不得触达 LLM"
    );
    assert!(
        semantics_of(&lt, MemoryStatus::Active).await.is_empty(),
        "同 session 不得升级"
    );
}

/// R-M5-1 对账（M30 修订——本测同时钉住存量兼容守卫）：semantic 手动置
/// active（批准）→ 下一轮开头对账归档原件（reason
/// "upgraded to <semantic_id>"，版本链快照可回滚）；**存量** pending
/// semantic（M30 政策前落库形态）不触发归档——人工批准是它的唯一生效
/// 入口（完整批准-延迟对账路径见
/// [`legacy_pending_proposal_keeps_delayed_reconciliation_path`]）；重跑幂等。
#[tokio::test]
async fn reconciliation_archives_originals_after_approval_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let t1 = upsert_transcript(&lt, "s-1", "会话一").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-2", "会话二").await;
    let m1 = active_episodic(&lt, "已升格甲", "被批准 semantic 引用的原件甲。", &t1).await;
    let m2 = active_episodic(&lt, "已升格乙", "被批准 semantic 引用的原件乙。", &t2).await;
    let m3 = active_episodic(&lt, "待批准引用", "被 pending semantic 引用的原件。", &t1).await;

    // 已批准（active）与未批准（pending）两个 semantic 提议
    let sem_active = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("已批准规则".into()),
            body: "已被人工批准生效的语义规则正文。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:e:{}", m1.id), format!("lt:e:{}", m2.id)],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("待批准规则".into()),
        body: "尚未批准的语义规则提议正文。".into(),
        confidence: 0.6,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources: vec![format!("lt:e:{}", m3.id)],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();

    let (server, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.reconciled_archived, 2, "active semantic 的两件原件归档");
    assert_eq!(
        rep.clusters_scanned, 0,
        "归档后窗口内无合格簇（m3 被 dup 滤除）"
    );
    assert_eq!(rep.skipped_dup, 1, "pending semantic 引用的 m3 幂等滤除");
    assert_eq!(rep.proposals_created, 0);

    // 原件：archived + 版本快照 actor="dream"、reason 指向 semantic
    for m in [&m1, &m2] {
        let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
        assert_eq!(got.status, MemoryStatus::Archived, "批准后原件归档");
        let versions = versions_of(dir.path(), &m.id);
        assert_eq!(versions.len(), 1, "归档落 1 条快照（可回滚）");
        assert_eq!(versions[0].1, "dream");
        assert_eq!(
            versions[0].2,
            format!("upgraded to {}", sem_active.id),
            "reason = upgraded to <semantic_id>"
        );
    }
    // 存量 pending semantic 的原件不动（M30：新提议已同轮自动生效；
    // 存量提议仍待人工批准——延迟对账路径）
    assert_eq!(
        lt.store.get_memory(&m3.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "对账轮无簇可扫，不得触达 LLM"
    );
    assert!(upgrade_event_landed(&lt).await);

    // 幂等重跑：原件已 archived（也不在 active 窗口）→ 对账零动作
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep2 = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2.reconciled_archived, 0, "对账幂等");
    assert_eq!(rep2.skipped_dup, 1, "m3 仍被 pending semantic 引用");
}

#[tokio::test]
async fn bm25_fallback_clusters_without_vectors() {
    // R-M5-4：批内无任何向量行（未配置 embedding 的常态）→ 退化 BM25 交叉
    // 检索近似——互为 top-5 且分超阈值的相似对连边成簇；不相似第三条独簇
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let t1 = upsert_transcript(&lt, "s-1", "会话一").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-2", "会话二").await;
    let a = active_episodic(
        &lt,
        "连接池治理",
        "数据库连接池耗尽时用 pgbouncer 做连接池中间件缓解",
        &t1,
    )
    .await;
    std::thread::sleep(Duration::from_millis(2)); // 窗口序确定（modified DESC）
    let b = active_episodic(
        &lt,
        "连接池治理",
        "数据库连接经常耗尽部署 pgbouncer 连接池中间件缓解",
        &t2,
    )
    .await;
    let c = active_episodic(&lt, "前端构建", "前端构建换到 vite 之后冷启动明显变快", &t1).await;

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(
        rep.clusters_scanned, 1,
        "BM25 退化路径：相似对成簇（C 独簇不计）"
    );
    assert_eq!(rep.proposals_created, 1);
    assert_eq!(rep.reconciled_archived, 2, "M30：同轮归档簇成员 a/b");

    let actives = semantics_of(&lt, MemoryStatus::Active).await;
    assert_eq!(actives.len(), 1);
    let mut sources = actives[0].sources.clone();
    sources.sort();
    let mut expect = vec![format!("lt:e:{}", a.id), format!("lt:e:{}", b.id)];
    expect.sort();
    assert_eq!(sources, expect, "提议只收相似对成员（不相似者不进簇）");
    assert_eq!(
        lt.store.get_memory(&c.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "非簇成员不在同轮归档范围"
    );
}

#[tokio::test]
async fn no_pointer_episodic_not_eligible() {
    // 无 lt:t: 指针的 episodic 不参与升级（场景归属无从判定）
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let t1 = upsert_transcript(&lt, "s-1", "会话一").await;
    let with_pointer = active_episodic(
        &lt,
        "有指针",
        "数据库连接耗尽用 pgbouncer 缓解的记录。",
        &t1,
    )
    .await;
    let no_pointer = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("无指针".into()),
            body: "手工录入、无 transcript 来源的相似记忆。".into(),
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
        .unwrap();
    let _ = with_pointer;
    lt.store
        .upsert_vector(&no_pointer.id, 2, &[0.99, 0.1])
        .await
        .unwrap();

    let (server, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(
        rep,
        UpgradeReport::default(),
        "无指针者不参与：窗口内仅 1 名候选，不成簇不计数"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(semantics_of(&lt, MemoryStatus::Active).await.is_empty());
}

#[tokio::test]
async fn upgrade_false_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_cross_scene_pair(&lt).await;

    let (_s, chat) = chat_returning(r#"{"upgrade":false}"#).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.clusters_scanned, 1);
    assert_eq!(rep.proposals_created, 0);
    assert!(semantics_of(&lt, MemoryStatus::Active).await.is_empty());
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active
        );
    }
}

#[tokio::test]
async fn bad_json_5xx_classified_dead_chat_errs_round() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_cross_scene_pair(&lt).await;

    // 坏 JSON：该簇 skipped_parse_fail，记忆不动
    let (_s, chat) = chat_returning("这不是 JSON 对象（坏输出演示）").await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.clusters_scanned, 1);
    assert_eq!(rep.skipped_parse_fail, 1);
    assert_eq!(rep.proposals_created, 0);

    // HTTP 5xx：该簇 skipped_llm_error
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .expect(1)
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.skipped_llm_error, 1);
    assert_eq!(rep.proposals_created, 0);
    assert!(semantics_of(&lt, MemoryStatus::Active).await.is_empty());

    // ChatClient 整轮不可达（连接被拒）→ Err（错误携带簇成员 id）
    let dead = dead_chat();
    let err = upgrade_pass(Arc::clone(&lt), &dead, 50, false)
        .await
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains(&m1.id) && msg.contains(&m2.id),
        "整轮失败错误应携带簇成员 id：{msg}"
    );
    assert!(semantics_of(&lt, MemoryStatus::Active).await.is_empty());
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "失败分类下原件不动"
        );
    }
}

#[tokio::test]
async fn scan_zero_returns_all_zero_report_without_side_effects() {
    // scan=0 = 升级级整体关闭（含对账）：全零报告、不归档、不落事件、不触 LLM
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_cross_scene_pair(&lt).await;
    // 已批准 semantic（正常轮会对账归档 m1/m2）——scan=0 下不得动作
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("已批准规则".into()),
        body: "已被人工批准生效的语义规则正文。".into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:e:{}", m1.id), format!("lt:e:{}", m2.id)],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();

    let (server, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 0, false)
        .await
        .unwrap();
    assert_eq!(rep, UpgradeReport::default(), "scan=0 → 全零报告");
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(
        !upgrade_event_landed(&lt).await,
        "空转轮不落 dream.upgrade 事件"
    );
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "scan=0 关闭升级级含对账，原件不得归档"
        );
        assert!(versions_of(dir.path(), &m.id).is_empty());
    }
}

/// 捕获 tracing 输出的共享缓冲（MakeWriter，同 serve.rs 测试模式）。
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

/// Important-1（fix round 1；M45 语义更新）：BM25 退化路径把 title+\n\n+body
/// 直接喂查询引擎——正文含 `error:` 前缀（未知字段）或不成对引号时，
/// M45 前 [`Lingtai::bm25_search`] 严格解析报 Err、成员单点孤立；M45 起
/// 该入口 DSL 安全化（lenient 挽救），坏文本成员查询不再 Err（词项无
/// 重叠 → 零近邻、不进交叉对/独簇被丢弃），其余成员照常聚类进 LLM，
/// 整轮 Ok 且**不再产生孤立 warn**（孤立路保留给真 IO/引擎错误）。
#[tokio::test]
async fn bm25_fallback_salvages_member_with_unparseable_query_text() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let t1 = upsert_transcript(&lt, "s-1", "会话一").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-2", "会话二").await;
    std::thread::sleep(Duration::from_millis(2));
    let t3 = upsert_transcript(&lt, "s-3", "会话三").await;

    // 坏文本成员：`error:connection` 被解析为未知字段 error（另带一只
    // 不成对引号双保险）；正常相似对 a/b（跨 session）走退化路径聚类
    let bad = active_episodic(
        &lt,
        "报错记录",
        "error:connection refused 排查过的常见报错，他说\"尽快修复",
        &t3,
    )
    .await;
    let a = active_episodic(
        &lt,
        "连接池治理",
        "数据库连接池耗尽时用 pgbouncer 做连接池中间件缓解",
        &t1,
    )
    .await;
    std::thread::sleep(Duration::from_millis(2)); // 窗口序确定（modified DESC）
    let b = active_episodic(
        &lt,
        "连接池治理",
        "数据库连接经常耗尽部署 pgbouncer 连接池中间件缓解",
        &t2,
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

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .expect("坏查询文本成员必须单点跳过，整轮 Ok（Important-1）");
    drop(_guard);

    // 正常相似对照常聚类进 LLM；坏文本成员不参与
    assert_eq!(rep.clusters_scanned, 1);
    assert_eq!(rep.proposals_created, 1);
    let actives = semantics_of(&lt, MemoryStatus::Active).await;
    assert_eq!(actives.len(), 1);
    let mut sources = actives[0].sources.clone();
    sources.sort();
    let mut expect = vec![format!("lt:e:{}", a.id), format!("lt:e:{}", b.id)];
    expect.sort();
    assert_eq!(sources, expect, "坏文本成员不得进提议 sources");
    assert!(!sources.contains(&format!("lt:e:{}", bad.id)));

    // M45 锁（review 收窄）：DSL 炸类坏文本不再孤立——坏成员 id 与
    // "isolated" 措辞不得同现（只断言本成员，不否定整段日志的无关
    // isolated 用词；该 warn 只剩真 IO/引擎错误的失败语义）
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        !(log.contains(&bad.id) && log.contains("isolated")),
        "DSL 炸类坏成员不得再触发孤立 warn（M45 根治锁）：{log}"
    );

    // 重跑幂等：坏文本常驻窗口，第二轮仍 Ok 且不再产出——M30 下 a/b 已被
    // 同轮归档（退出 active 窗口），坏文本成员孤立不成簇，零动作零产出
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep2 = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2, UpgradeReport::default());
    assert_eq!(
        semantics_of(&lt, MemoryStatus::Active).await.len(),
        1,
        "重跑不得重复提议"
    );
}

/// M6-A3（upgrade=false 簇衰减重送）：LLM 判 false 的簇落 dream_state
/// `ug:<簇成员 id 排序哈希>` 键（值=剩余抑制轮数，N=10）；成员集不变的
/// 后续轮次整簇剔除不重送（每轮计数递减），衰减到期重判一次并重新记账；
/// 簇成员集变化（新增）自然形成新键照常送裁。
#[tokio::test]
async fn upgrade_false_cluster_suppressed_until_decay_or_membership_change() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_cross_scene_pair(&lt).await;

    // 第一轮：判 false → ug: 键落库（剩余抑制轮数 10）
    let (_s, chat) = chat_returning(r#"{"upgrade":false}"#).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.clusters_scanned, 1);
    assert_eq!(rep.proposals_created, 0);
    let ug_key = lingtai_dream::upgrade::upgrade_false_key(&[&m1.id, &m2.id]);
    assert_eq!(
        lt.store.get_dream_state(&ug_key).await.unwrap().as_deref(),
        Some("10"),
        "false 簇落 ug: 键，值 = 剩余抑制轮数"
    );

    // 第二轮：成员集不变 → 整簇剔除（不重送、不进计数、不落事件），计数递减
    let rep2 = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2, UpgradeReport::default(), "记忆化的 false 簇不得重送");
    assert_eq!(
        lt.store.get_dream_state(&ug_key).await.unwrap().as_deref(),
        Some("9"),
        "抑制一轮计数递减"
    );

    // 快进衰减：手工置 1 → 再抑制一轮归 0；归零后下一轮重判（衰减到期）
    lt.store.set_dream_state(&ug_key, "1").await.unwrap();
    let rep3 = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep3, UpgradeReport::default());
    assert_eq!(
        lt.store.get_dream_state(&ug_key).await.unwrap().as_deref(),
        Some("0")
    );
    let rep4 = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep4.clusters_scanned, 1, "衰减到期 → 重判一次");
    assert_eq!(
        lt.store.get_dream_state(&ug_key).await.unwrap().as_deref(),
        Some("10"),
        "重判仍 false → 重新记账 10 轮"
    );

    // 簇成员集变化（新增跨场景近邻）→ 新键 → 照常送裁
    let t3 = upsert_transcript(&lt, "s-3", "会话三内容").await;
    let m3 = active_episodic(
        &lt,
        "连接池治理丙",
        "数据库连接也常耗尽，上 pgbouncer 中间件后好转。",
        &t3,
    )
    .await;
    lt.store
        .upsert_vector(&m3.id, 2, &[0.97, 0.14])
        .await
        .unwrap();
    let rep5 = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep5.clusters_scanned, 1, "成员集变化 → 新键照常送裁");
    let new_key = lingtai_dream::upgrade::upgrade_false_key(&[&m1.id, &m2.id, &m3.id]);
    assert_ne!(new_key, ug_key, "三成员簇是不同的键");
    assert_eq!(
        lt.store.get_dream_state(&new_key).await.unwrap().as_deref(),
        Some("10")
    );
}

/// M6-A4（对账 type 守卫）：批准对账归档原件前校验指针目标 `type==episodic`；
/// `lt:e:` 误指 semantic（或类型被改）→ warn 跳过不归档，episodic 原件
/// 照常归档。
#[tokio::test]
async fn reconciliation_skips_non_episodic_pointer_targets() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());

    // 指针目标一真一假：active episodic（合法原件）与 active semantic
    // （lt:e: 误指/类型被改的非法目标）
    let episodic = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("合法原件".into()),
            body: "被批准 semantic 正确引用的 episodic 原件正文。".into(),
            confidence: 0.8,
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
    let mispointed = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("误指目标".into()),
            body: "本是一条 semantic，却被 lt:e: 指针误指为原件。".into(),
            confidence: 0.8,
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
    let sem = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("已批准规则".into()),
            body: "已被人工批准生效的语义规则正文。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![
                format!("lt:e:{}", episodic.id),
                format!("lt:e:{}", mispointed.id),
            ],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();

    // warn 捕获：线程局部默认 subscriber（#[tokio::test] 单线程 runtime）
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    drop(_guard);

    // 只有 episodic 原件归档；semantic 目标 warn 跳过不动
    assert_eq!(
        rep,
        UpgradeReport {
            clusters_scanned: 0,
            proposals_created: 0,
            reconciled_archived: 1,
            skipped_dup: 0,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        },
        "非 episodic 指针目标不进 reconciled_archived"
    );
    assert_eq!(
        lt.store
            .get_memory(&episodic.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived,
        "episodic 原件照常归档"
    );
    assert_eq!(
        versions_of(dir.path(), &episodic.id)[0].2,
        format!("upgraded to {}", sem.id)
    );
    assert_eq!(
        lt.store
            .get_memory(&mispointed.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "非 episodic 目标不得被归档"
    );
    assert!(
        versions_of(dir.path(), &mispointed.id).is_empty(),
        "非 episodic 目标不得落快照"
    );

    // warn 可见：含被跳过目标 id 与"非 episodic"处置说明
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains(&mispointed.id) && log.contains("not episodic"),
        "应有非 episodic 目标跳过 warn（含 id）：{log}"
    );
}

// ---- M14（spec §12.10-3）：新格式 source（内容寻址）的跨场景判定 ----

/// 新格式 source 的近邻对：session 直取指针段（`session_hint_of`），跨
/// session 照常升格——回退 m5 验收暴露的缺口（末段 hash16 回表查无 →
/// 场景证据丢失 → 升格链断）。同 session 的新格式对不升格。
#[tokio::test]
async fn upgrade_cross_scene_resolves_new_format_sources_by_session_segment() {
    use lingtai_dream::encode::content_hash16;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());

    // 两会话各一条新格式 source 的 active episodic（近向量成簇）；
    // transcript 行照常在场（真实 encode 流程形态），但 session 归属
    // 不再依赖回表
    let mut ids = Vec::new();
    for (i, session) in ["s-1", "s-2"].iter().enumerate() {
        let t = upsert_transcript(&lt, session, &format!("会话内容{i}")).await;
        ids.push(t.id.clone());
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: Some(format!("连接池治理{i}")),
                body: format!("数据库连接耗尽，部署 pgbouncer 缓解的记录{i}。"),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![format!(
                    "lt:t:mac-1:{}:{}",
                    session,
                    content_hash16(&format!("会话内容{i}"))
                )],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        let vec = if i == 0 { [0.99, 0.1] } else { [0.98, 0.12] };
        lt.store.upsert_vector(&m.id, 2, &vec).await.unwrap();
    }

    let (_server, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.clusters_scanned, 1, "新格式近邻簇照常参与");
    assert_eq!(rep.proposals_created, 1, "session 直取指针段 → 跨场景成立");
    let actives = semantics_of(&lt, MemoryStatus::Active).await;
    assert_eq!(actives.len(), 1);

    // 同 session 的新格式对（第三/四条）：单场景不升格
    let mut same = Vec::new();
    for i in 0..2 {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: Some(format!("同场景{i}")),
                body: format!("同场景相似语料，不得升格编号{i}。"),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![format!(
                    "lt:t:mac-1:s-3:{}",
                    content_hash16(&format!("同场景语料{i}"))
                )],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        let vec = if i == 0 { [0.97, 0.14] } else { [0.96, 0.15] };
        lt.store.upsert_vector(&m.id, 2, &vec).await.unwrap();
        same.push(m);
    }
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep2 = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep2.proposals_created, 0, "同 session 新格式对不升格");
    for m in &same {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active
        );
    }
}

/// （Fix R1，审查 F1）二段残形指针 `lt:t:<非空段>:<hash16>`（漏 session 段）
/// 的近邻簇经 cross_scene：解析 None 后回落旧格式回表（末段 hash16 查无
/// 行）→ 无场景证据 → 不升格——不 panic（下溢点在 session_hint_of 的
/// content_pointer_of）、不触 LLM、成员不动。
#[tokio::test]
async fn two_segment_residual_pointers_skip_gracefully_in_cross_scene() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());

    // 两条近向量的 active episodic，sources 均为二段残形（不同的残形段，
    // 若解析误当 session 会凑出"跨场景"假证据）
    let mut members = Vec::new();
    for (i, seg) in ["seg-a", "seg-b"].iter().enumerate() {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: Some(format!("残形指针{i}")),
                body: format!("漏 session 段的残形指针语料，不得炸管线编号{i}。"),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![format!("lt:t:{seg}:{}", "ab".repeat(8))],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        let vec = if i == 0 { [0.99, 0.1] } else { [0.98, 0.12] };
        lt.store.upsert_vector(&m.id, 2, &vec).await.unwrap();
        members.push(m);
    }

    let (server, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(
        (rep.clusters_scanned, rep.proposals_created),
        (0, 0),
        "残形指针无场景证据：整簇不参与裁决（且不 panic）"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "无场景证据的簇不得触 LLM"
    );
    for m in &members {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active
        );
    }
}

// ---- M22（spec §12.18，R-M22-1）：same-scope 聚类门（R-M18-11 根治） ----

/// 双 scope 库（personal:alice + personal:bob 各两条跨 session 近向量
/// episodic）：四条两两余弦全过 0.80 阈值——无门时聚成一枚跨 scope 4 成员
/// 簇，`majority_scope` 多数裁定把提议落进单方库；门后候选生成层按 scope
/// 分桶，alice/bob 各成 2 成员簇，产出提议组内恒同 scope（提议 scope =
/// 成员 scope），跨 scope 组不再出现于新提议。
#[tokio::test]
async fn cluster_groups_never_cross_scope() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());

    // 四个 session（各成员场景独立）× 四条近向量（全批有向量 → 向量路径）
    let mut sessions = Vec::new();
    for (i, session) in ["s-1", "s-2", "s-3", "s-4"].iter().enumerate() {
        sessions.push(upsert_transcript(&lt, session, &format!("会话内容{i}")).await);
        std::thread::sleep(Duration::from_millis(2)); // ULID 时间戳递增
    }
    let specs: [(&str, &str, [f32; 2]); 4] = [
        ("personal:alice", "连接池治理甲", [0.99, 0.10]),
        ("personal:alice", "连接池治理乙", [0.98, 0.12]),
        ("personal:bob", "连接池治理丙", [0.995, 0.09]),
        ("personal:bob", "连接池治理丁", [0.985, 0.11]),
    ];
    for (i, (scope, title, vec)) in specs.iter().enumerate() {
        let m = active_episodic_in_scope(
            &lt,
            scope,
            title,
            &format!("数据库连接耗尽，部署 pgbouncer 中间件缓解的记录{i}。"),
            &sessions[i],
        )
        .await;
        lt.store.upsert_vector(&m.id, 2, vec).await.unwrap();
    }

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(
        (rep.clusters_scanned, rep.proposals_created),
        (2, 2),
        "scope 分桶后 alice/bob 各成一枚 2 成员簇（非 1 枚跨 scope 4 成员簇）"
    );

    // 不变式：产出组组内全同 scope——每枚提议的 sources 指向的记忆 scope
    // 恒等于提议自身 scope（M30：簇原件已被同轮归档，get 仍可读）
    let actives = semantics_of(&lt, MemoryStatus::Active).await;
    assert_eq!(actives.len(), 2);
    for sem in &actives {
        assert!(
            sem.scope == "personal:alice" || sem.scope == "personal:bob",
            "提议 scope 应为成员 scope，得 {}",
            sem.scope
        );
        assert_eq!(sem.sources.len(), 2, "桶内 2 成员簇");
        for src in &sem.sources {
            let id = src.strip_prefix("lt:e:").expect("sources 为 lt:e: 指针");
            let m = lt.store.get_memory(id).await.unwrap().expect("原件在场");
            assert_eq!(
                m.scope, sem.scope,
                "聚类组内全同 scope（跨租户成员不得进同一提议）"
            );
        }
    }
    // 双方各得一枚提议（而非多数裁定产出的单枚跨 scope 提议）
    let mut scopes: Vec<&str> = actives.iter().map(|m| m.scope.as_str()).collect();
    scopes.sort_unstable();
    assert_eq!(scopes, vec!["personal:alice", "personal:bob"]);
}

/// 门断新增不溯往：存量 pending 跨 scope 提议（sources 指向 alice/bob
/// 两侧原件——M22 之前产出的历史行）跑 pass 后原样在场（Pending 状态、
/// scope、sources 不动，不落版本行）——人工批准面仍可处置既有提议；
/// 其成员被 dup 滤除，本轮不产生任何新提议。
#[tokio::test]
async fn legacy_pending_cross_scope_proposal_is_not_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());

    // 跨 scope 近向量对（门前本会聚成一枚跨 scope 簇并再产新提议）
    let t1 = upsert_transcript(&lt, "s-1", "会话一内容").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-2", "会话二内容").await;
    let a = active_episodic_in_scope(
        &lt,
        "personal:alice",
        "连接池治理甲",
        "数据库连接耗尽，用 pgbouncer 做中间件后缓解。",
        &t1,
    )
    .await;
    let b = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "连接池治理乙",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
        &t2,
    )
    .await;
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.98, 0.12])
        .await
        .unwrap();

    // 存量 pending 跨 scope 提议（历史行：多数裁定落 alice 库、跨库指针）
    let legacy = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:alice".into(),
            title: Some("历史跨库规则".into()),
            body: "M22 之前产出的跨 scope 历史提议正文。".into(),
            confidence: 0.6,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![format!("lt:e:{}", a.id), format!("lt:e:{}", b.id)],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    assert_eq!(
        (rep.clusters_scanned, rep.proposals_created),
        (0, 0),
        "成员被存量提议引用 → dup 滤除，不产生新提议"
    );
    // 只认同库引用：alice 侧成员被滤除；bob 侧原件不再被 alice 库的提议
    // 压制（重新获得升格资格——单候选不成簇，本轮仍不产提议）
    assert_eq!(rep.skipped_dup, 1);
    assert_eq!(
        rep.reconciled_archived, 0,
        "M30 存量兼容：pending 提议不触发对账归档（人工批准前）"
    );

    // 不溯往：存量提议原样在场，人工批准面仍可处置
    let got = lt
        .store
        .get_memory(&legacy.id)
        .await
        .unwrap()
        .expect("存量跨 scope 提议不得被清理");
    assert_eq!(got.status, MemoryStatus::Pending);
    assert_eq!(got.scope, "personal:alice");
    let mut sources = got.sources.clone();
    sources.sort();
    let mut expect = vec![format!("lt:e:{}", a.id), format!("lt:e:{}", b.id)];
    expect.sort();
    assert_eq!(sources, expect, "sources 原样不动");
    assert!(
        versions_of(dir.path(), &legacy.id).is_empty(),
        "不得动存量提议（无版本行）"
    );
    for m in [&a, &b] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "提议未批准，原件不得被对账归档"
        );
    }

    // 人工批准这枚存量跨库提议之后：提议行所在库（alice）的原件照旧被
    // 对账归档；bob 侧原件不被跨库指针归档（单候选不成簇，不触 LLM）
    lt.set_status(
        &legacy.id,
        MemoryStatus::Active,
        "alice",
        "approve legacy",
        None,
    )
    .await
    .unwrap();
    let (_s2, chat2) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat2, 50, false)
        .await
        .unwrap();
    assert_eq!(rep.reconciled_archived, 1, "只归档同库原件");
    assert_eq!(
        lt.store
            .get_memory_quiet(&a.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived,
        "alice 库的原件照旧被对账归档"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&b.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "bob 库的原件不被跨库指针归档"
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

/// 置顶的 episodic 原件不自动归档：同一条 semantic 指向一条普通原件与一条
/// 置顶原件，只有普通原件归档；置顶原件 active、没有归档快照，debug 日志含其 id。
#[tokio::test]
async fn reconciliation_skips_pinned_originals() {
    async fn plain_original(lt: &Lingtai, title: &str, body: &str) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(title.into()),
            body: body.into(),
            confidence: 0.8,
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
        .unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let original =
        plain_original(&lt, "普通原件", "被批准 semantic 正确引用的普通原件正文。").await;
    let pinned_orig = plain_original(&lt, "置顶原件", "被人置顶的常驻原件正文。").await;
    pin(&lt, &pinned_orig).await;
    let _sem = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("已批准规则".into()),
            body: "已被人工批准生效的语义规则正文。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![
                format!("lt:e:{}", original.id),
                format!("lt:e:{}", pinned_orig.id),
            ],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();

    // debug 捕获：线程局部默认 subscriber（#[tokio::test] 单线程 runtime；
    // fmt() 缺省只到 INFO，须显式放到 DEBUG）
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    drop(_guard);

    assert_eq!(
        rep.reconciled_archived, 1,
        "置顶原件不进 reconciled_archived：{rep:?}"
    );
    assert_eq!(
        lt.store
            .get_memory(&original.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived,
        "普通原件照常归档"
    );
    assert_eq!(
        lt.store
            .get_memory(&pinned_orig.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "置顶原件不得被归档"
    );
    assert!(
        versions_of(dir.path(), &pinned_orig.id)
            .iter()
            .all(|v| !v.2.starts_with("upgraded to ")),
        "置顶原件不得落归档快照"
    );
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains(&pinned_orig.id) && log.contains("pinned"),
        "应有置顶原件跳过 debug 日志（含 id）：{log}"
    );
}

/// 一条 active semantic，sources 是指向 `targets` 各行 id 的 `lt:e:` 指针
///（直接经存储层落库——存量行的形态不经门面）。
async fn semantic_pointing(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    body: &str,
    targets: &[&Memory],
) -> Memory {
    lt.store
        .add_memory(&NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: Some(title.into()),
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: targets.iter().map(|m| format!("lt:e:{}", m.id)).collect(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap()
}

/// 批准对账只认同库指针：存量伪造行（mallory 库里的 active semantic，
/// `lt:e:` 指向 bob 的原件）跑升格轮后，bob 的原件保持 active、伪造行
/// 原样；同库对照——bob 库里指向另一条原件的 semantic 让那条原件照旧
/// 被对账归档。改前：按 id 归档，不看 scope——伪造行指向谁、谁的原件
/// 就被归档。
#[tokio::test]
async fn reconciliation_ignores_cross_scope_pointer_rows() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t1 = upsert_transcript(&lt, "s-victim", "会话一内容").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-own", "会话二内容").await;
    let victim = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "连接池治理乙",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
        &t1,
    )
    .await;
    let own = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "索引治理",
        "慢查询先看执行计划，再补覆盖索引并复查。",
        &t2,
    )
    .await;
    let forged = semantic_pointing(
        &lt,
        "personal:mallory",
        "伪造的跨库规则",
        "2026-12-19 之前经写面造出的跨库指针行。",
        &[&victim],
    )
    .await;
    let _bob_rule = semantic_pointing(
        &lt,
        "personal:bob",
        "索引治理规则",
        "慢查询先看执行计划，再补覆盖索引并复查生效。",
        &[&own],
    )
    .await;

    // 单候选不成簇（clusters 只留 ≥2 名成员）：本轮不触 LLM
    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();

    assert_eq!(rep.reconciled_archived, 1, "只有同库原件被对账归档");
    assert_eq!(
        (rep.skipped_dup, rep.proposals_created),
        (0, 0),
        "跨库引用不算判重；单候选不成簇"
    );
    let got = lt
        .store
        .get_memory_quiet(&victim.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        got.status,
        MemoryStatus::Active,
        "跨库指针不认：原件保持 active"
    );
    let got = lt.store.get_memory_quiet(&own.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived, "同库指针照旧归档");
    let got = lt
        .store
        .get_memory_quiet(&forged.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.status.clone(), got.scope.as_str()),
        (MemoryStatus::Active, "personal:mallory"),
        "伪造行原样"
    );
    assert!(
        versions_of(dir.path(), &forged.id).is_empty(),
        "伪造行不落版本"
    );
}

/// 参与资格判重只认同库引用：bob 的两条近向量原件里有一条被 mallory
/// 库的存量伪造行以 `lt:e:` 指着。对账守卫归上一条用例；这里钉判重——
/// 对账已修、只把判重改坏时红在 `skipped_dup`。改前（两道都没修）这一
/// 轮先把它跨库归档，它进不了候选窗，剩下的单成员不成簇；改后两条都
/// 入候选、照常成簇，产物落 bob 的库。
#[tokio::test]
async fn cross_scope_reference_does_not_mask_upgrade_eligibility() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let t1 = upsert_transcript(&lt, "s-b1", "会话一内容").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert_transcript(&lt, "s-b2", "会话二内容").await;
    let b1 = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "连接池治理甲",
        "数据库连接耗尽，用 pgbouncer 做中间件后缓解。",
        &t1,
    )
    .await;
    let b2 = active_episodic_in_scope(
        &lt,
        "personal:bob",
        "连接池治理乙",
        "数据库连接经常耗尽，部署 pgbouncer 中间件缓解。",
        &t2,
    )
    .await;
    lt.store
        .upsert_vector(&b1.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b2.id, 2, &[0.98, 0.12])
        .await
        .unwrap();
    let forged = semantic_pointing(
        &lt,
        "personal:mallory",
        "伪造的跨库规则",
        "2026-12-19 之前经写面造出的跨库指针行。",
        &[&b1],
    )
    .await;

    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();

    assert_eq!(rep.skipped_dup, 0, "跨库引用不算判重");
    assert_eq!(
        (rep.clusters_scanned, rep.proposals_created),
        (1, 1),
        "bob 的两条原件照常成簇升格"
    );
    let rule = semantics_of(&lt, MemoryStatus::Active)
        .await
        .into_iter()
        .find(|m| m.scope == "personal:bob")
        .expect("规则落在 bob 的库");
    let mut want = vec![format!("lt:e:{}", b1.id), format!("lt:e:{}", b2.id)];
    want.sort();
    let mut got = rule.sources.clone();
    got.sort();
    assert_eq!(got, want, "产物指向簇内两条原件");
    for m in [&b1, &b2] {
        assert_eq!(
            lt.store
                .get_memory_quiet(&m.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            MemoryStatus::Archived,
            "同库规则的原件同轮被对账归档"
        );
    }
    let got = lt
        .store
        .get_memory_quiet(&forged.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.status, MemoryStatus::Active, "伪造行原样");
}
