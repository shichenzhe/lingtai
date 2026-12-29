//! encode 写入时校验的接线行为：每条候选记忆入库前对照编码器刚看过的
//! 那一段原文裁决一次。覆盖请求形状、四种判决的处置（不可证不拦）、
//! 失败放行、连续失败熔断（一轮一个、各 owner 共用）、开关短路与计数
//! 进报告和事件。wiremock 假判别端点 + tempdir 库。

use std::sync::Arc;

use lingtai_dream::CROSS_CHECK_SYSTEM_PROMPT;
use lingtai_dream::encode_pass;
use lingtai_dream::write_check::{CHECK_FAIL_STREAK, CHECK_MAX_TOKENS, CHECK_SYSTEM_PROMPT};
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory, NewTranscript};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CONTENT: &str = r#"[{"role":"user","content":"定下来用 pnpm"}]"#;
const ONE_ITEM: &str = r#"[
    {"title":"选型 pnpm","body":"本仓库统一用 pnpm 管理依赖，不再引入 npm/yarn。","tags":["工程"],"type":"episodic"}
]"#;
const CHECK_USER: &str = r#"{"memory":{"title":"选型 pnpm","body":"本仓库统一用 pnpm 管理依赖，不再引入 npm/yarn。"},"transcript_content":"[{\"role\":\"user\",\"content\":\"定下来用 pnpm\"}]"}"#;
const CONSISTENT: &str = r#"{"verdict":"consistent","reason":"流水支持"}"#;

fn chat_cfg(base: &str) -> ChatCfg {
    ChatCfg {
        base_url: base.to_string(),
        model: "test-chat-model".to_string(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    }
}

fn ok(content: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"role": "assistant", "content": content}}]
    }))
}

/// 假端点：对 `/chat/completions` 按挂载序逐条回 `responses`（同优先级
/// 稳定排序，每条 `up_to_n_times(1)` 命中一次后不再命中）；序列用尽后
/// 的请求无人应答（404）。
async fn seq_server(responses: Vec<ResponseTemplate>) -> MockServer {
    let server = MockServer::start().await;
    for r in responses {
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(r)
            .up_to_n_times(1)
            .mount(&server)
            .await;
    }
    server
}

fn client(server: &MockServer) -> ChatClient {
    ChatClient::new(&chat_cfg(&server.uri())).unwrap()
}

async fn upsert(lt: &Lingtai, session: &str, content: &str) -> String {
    upsert_owner(lt, "default", session, content).await
}

async fn upsert_owner(lt: &Lingtai, owner: &str, session: &str, content: &str) -> String {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: owner.into(),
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
        .id
}

async fn memories(lt: &Lingtai, status: MemoryStatus) -> Vec<Memory> {
    lt.store
        .list_memories(None, Some(&status), None, None, None, 10, 0)
        .await
        .unwrap()
}

const Q: [f32; 2] = [0.95, 0.15];
const NEAR: [f32; 2] = [0.99, 0.1];

/// 一条预置 active 旧记忆（横向对账的近邻——同 scope）并种入近邻向量。
async fn seed_neighbor(lt: &Lingtai, body: &str) -> Memory {
    let old = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:default:lingtai".into(),
            title: Some("旧条".into()),
            body: body.into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:t:mac-1:s-old:0123456789abcdef".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    lt.store.upsert_vector(&old.id, 2, &NEAR).await.unwrap();
    old
}

/// 直查 events 表：按 kind 取 (actor, payload)，id 升序
fn events_of(dir: &std::path::Path, kind: &str) -> Vec<(String, Value)> {
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT actor, payload FROM events WHERE kind = ?1 ORDER BY id ASC")
        .unwrap();
    stmt.query_map([kind], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })
    .unwrap()
    .map(|r| {
        let (actor, payload) = r.unwrap();
        (actor, serde_json::from_str(&payload).unwrap())
    })
    .collect()
}

fn last_encode_payload(dir: &std::path::Path) -> Value {
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    let payload: String = conn
        .query_row(
            "SELECT payload FROM events WHERE kind = 'dream.encode' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&payload).unwrap()
}

/// 跑一轮 encode：`main` 是编码模型的那一次应答，`verdicts` 是判别端点
/// 按序的应答；返回（报告，编码端点，判别端点）。
async fn run(
    lt: &Arc<Lingtai>,
    main: &str,
    verdicts: Vec<ResponseTemplate>,
    audit_on_write: bool,
) -> (lingtai_dream::EncodeReport, MockServer, MockServer) {
    run_redacting(lt, main, verdicts, audit_on_write, false).await
}

/// 同 [`run`]，另指定 `redact`。
async fn run_redacting(
    lt: &Arc<Lingtai>,
    main: &str,
    verdicts: Vec<ResponseTemplate>,
    audit_on_write: bool,
    redact: bool,
) -> (lingtai_dream::EncodeReport, MockServer, MockServer) {
    run_many(lt, vec![ok(main)], verdicts, audit_on_write, redact).await
}

/// 同 [`run_redacting`]，编码端点的应答可以有多份（多段原文各一次）。
#[allow(clippy::too_many_arguments)]
async fn run_many(
    lt: &Arc<Lingtai>,
    main: Vec<ResponseTemplate>,
    verdicts: Vec<ResponseTemplate>,
    audit_on_write: bool,
    redact: bool,
) -> (lingtai_dream::EncodeReport, MockServer, MockServer) {
    let main_server = seq_server(main).await;
    let audit_server = seq_server(verdicts).await;
    let chat = client(&main_server);
    let chat_audit = client(&audit_server);
    let rep = encode_pass(
        Arc::clone(lt),
        &chat,
        &chat_audit,
        "default",
        20,
        redact,
        audit_on_write,
        None,
    )
    .await
    .unwrap();
    (rep, main_server, audit_server)
}

/// `dream.encode` 事件 payload 里的四个计数。
fn payload_counts(dir: &std::path::Path) -> (Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
    let p = last_encode_payload(dir);
    (
        p["check_checked"].as_u64(),
        p["check_corrected"].as_u64(),
        p["check_pending"].as_u64(),
        p["check_errors"].as_u64(),
    )
}

fn counts(rep: &lingtai_dream::EncodeReport) -> (usize, usize, usize, usize) {
    (
        rep.check_checked,
        rep.check_corrected,
        rep.check_pending,
        rep.check_errors,
    )
}

/// 有据：照写 active、落 approved；判别请求的形状（prompt、输入体、输出
/// 上限）与抽查 pass 的请求同形；计数进报告与 dream.encode 事件 payload。
#[tokio::test]
async fn consistent_memory_is_written_active_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;

    let (rep, main, audit) = run(&lt, ONE_ITEM, vec![ok(CONSISTENT)], true).await;
    assert_eq!(rep.memories_created, 1);
    assert_eq!(counts(&rep), (1, 0, 0, 0));
    assert_eq!(
        (rep.on_write_checked, rep.on_write_errors),
        (0, 0),
        "没有嵌入配置，横向对账不判不计数"
    );
    assert_eq!(main.received_requests().await.unwrap().len(), 1);

    let reqs = audit.received_requests().await.expect("captured");
    assert_eq!(reqs.len(), 1, "encode 一次 + 校验一次");
    let body: Value = reqs[0].body_json().unwrap();
    assert_eq!(body["messages"][0]["role"], json!("system"));
    assert_eq!(
        body["messages"][0]["content"],
        json!(CHECK_SYSTEM_PROMPT),
        "判决 prompt 逐字"
    );
    let got: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        got,
        serde_json::from_str::<Value>(CHECK_USER).unwrap(),
        "记忆取产出侧形态、原文取编码器看到的那一段"
    );
    assert_eq!(body["max_tokens"], json!(CHECK_MAX_TOKENS));

    let active = memories(&lt, MemoryStatus::Active).await;
    assert_eq!(active.len(), 1);
    assert_eq!(
        active[0].body,
        "本仓库统一用 pnpm 管理依赖，不再引入 npm/yarn。"
    );
    assert!(memories(&lt, MemoryStatus::Pending).await.is_empty());
    let approved = events_of(dir.path(), "memories.approved");
    assert_eq!(approved.len(), 1);
    assert_eq!(
        approved[0].1,
        json!({"memory_id": active[0].id, "pipeline": "encode", "reason": "auto: encode"}),
        "照写的条目：payload 不带留痕键"
    );
    assert!(events_of(dir.path(), "memories.added").is_empty());

    assert_eq!(
        payload_counts(dir.path()),
        (Some(1), Some(0), Some(0), Some(0)),
        "四个计数进事件 payload"
    );
}

/// 相反且给得出更正：正文换成更正的首尾空白修整版（标题不带——原题
/// 可能同错），照写 active 并落 approved；approved 事件带判词与被换掉
/// 的草稿——更正行留痕。
#[tokio::test]
async fn contradiction_with_correction_replaces_body() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;

    let (rep, _, _) = run(
        &lt,
        ONE_ITEM,
        vec![ok(r#"{"verdict":"contradictory","reason":"流水定的是 npm","correction":"  本仓库统一用 npm 管理依赖。\n"}"#)],
        true,
    )
    .await;
    assert_eq!(
        (rep.memories_created, rep.check_checked, rep.check_corrected),
        (1, 1, 1)
    );
    assert_eq!(counts(&rep), (1, 1, 0, 0));
    assert_eq!(
        payload_counts(dir.path()),
        (Some(1), Some(1), Some(0), Some(0))
    );

    let active = memories(&lt, MemoryStatus::Active).await;
    assert_eq!(active.len(), 1);
    assert_eq!(
        active[0].body, "本仓库统一用 npm 管理依赖。",
        "更正首尾空白不入库"
    );
    assert_eq!(active[0].title, None, "标题不带");
    let approved = events_of(dir.path(), "memories.approved");
    assert_eq!(approved.len(), 1);
    assert_eq!(
        approved[0].1,
        json!({
            "memory_id": active[0].id,
            "pipeline": "encode",
            "reason": "auto: encode",
            "check": "corrected",
            "check_reason": "流水定的是 npm",
            "draft_body": "本仓库统一用 pnpm 管理依赖，不再引入 npm/yarn。",
        }),
        "更正行留痕：判词与被换掉的草稿随 approved 事件落库"
    );
    assert!(events_of(dir.path(), "memories.added").is_empty());
}

/// 相反无更正：留 pending——落 memories.added（等人审信号），不落
/// approved、不做横向对账；产出的记忆条数照计。不可证：不拦，照写
/// active 并落 approved，入库后照常进横向对账。库里预置一条同 scope 的
/// active 近邻，照写的条目会走到对账的 LLM 裁决——「留 pending 的条目
/// 不进对账」靠判别端点的请求次数与第 3 次请求的对象作证。
#[tokio::test]
async fn contradiction_without_correction_stays_pending_and_unverifiable_passes() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let embed_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": Q}]
        })))
        .mount(&embed_server)
        .await;
    lt.set_embedder(Some(
        lingtai_search::vector::Embedder::new(&lingtai_llm::EmbedCfg {
            base_url: embed_server.uri(),
            model: "test-embed-model".to_string(),
            api_key: None,
            dims: None,
            query_prefix: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));
    seed_neighbor(&lt, "旧条正文。").await;
    upsert(&lt, "s-1", CONTENT).await;

    let two_items = r#"[
        {"title":"无更正","body":"第一条记忆正文。","type":"episodic"},
        {"title":"不可证","body":"第二条记忆正文。","type":"episodic"}
    ]"#;
    let (rep, _, audit) = run(
        &lt,
        two_items,
        vec![
            ok(r#"{"verdict":"contradictory","reason":"流水相反，给不出更正"}"#),
            ok(r#"{"verdict":"unverifiable","reason":"流水里找不到"}"#),
            ok(r#"{"verdict":"coexist","reason":"与旧条不矛盾"}"#),
        ],
        true,
    )
    .await;
    assert_eq!(rep.memories_created, 2, "pending 也是落库的记忆");
    assert_eq!(counts(&rep), (2, 0, 1, 0));
    assert_eq!(
        payload_counts(dir.path()),
        (Some(2), Some(0), Some(1), Some(0))
    );

    let pending = memories(&lt, MemoryStatus::Pending).await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].title.as_deref(), Some("无更正"));
    let active = memories(&lt, MemoryStatus::Active).await;
    assert_eq!(active.len(), 2, "预置的近邻 + 不可证那条");
    let passed: Vec<&Memory> = active
        .iter()
        .filter(|m| m.title.as_deref() == Some("不可证"))
        .collect();
    assert_eq!(passed.len(), 1, "不可证不拦");
    let approved = events_of(dir.path(), "memories.approved");
    assert_eq!(approved.len(), 1, "只有照写 active 的那条落 approved");
    assert_eq!(approved[0].1["memory_id"], json!(passed[0].id));
    let added = events_of(dir.path(), "memories.added");
    assert_eq!(added.len(), 1, "每条 pending 落一条 memories.added");
    assert_eq!(added[0].0, "dream");
    assert_eq!(
        added[0].1,
        json!({
            "memory_id": pending[0].id,
            "scope": "personal:default:lingtai",
            "check": "contradictory",
            "check_reason": "流水相反，给不出更正",
        }),
        "留审行留痕：判词随 memories.added 落库"
    );

    // 判别端点：两条候选各校验一次，照写 active 的那条再对账一次——共 3 次
    let reqs = audit.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 3, "留 pending 的条目不进入横向对账");
    let cross: Value = reqs[2].body_json().unwrap();
    assert_eq!(
        cross["messages"][0]["content"],
        json!(CROSS_CHECK_SYSTEM_PROMPT)
    );
    let user = cross["messages"][1]["content"].as_str().unwrap();
    let user: Value = serde_json::from_str(user).unwrap();
    assert_eq!(
        user["new_memory"]["title"],
        json!("不可证"),
        "对账对象是照写的那条"
    );
    assert!(!user.to_string().contains("第一条记忆正文。"));
    assert_eq!(rep.on_write_checked, 1);
}

/// 判别模型用显式 null 表示「给不出更正」：按相反无更正处置（留
/// pending），不当解析失败——否则该留 pending 的那类条目会照写 active。
#[tokio::test]
async fn explicit_null_correction_is_treated_as_no_correction() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;

    let (rep, _, _) = run(
        &lt,
        ONE_ITEM,
        vec![ok(
            r#"{"verdict":"contradictory","reason":null,"correction":null}"#,
        )],
        true,
    )
    .await;
    assert_eq!(counts(&rep), (1, 0, 1, 0), "拿到的是有效判决，不计 errors");
    assert_eq!(
        payload_counts(dir.path()),
        (Some(1), Some(0), Some(1), Some(0))
    );
    assert_eq!(memories(&lt, MemoryStatus::Pending).await.len(), 1);
    assert!(events_of(dir.path(), "memories.approved").is_empty());
}

/// 换了更正的提醒型记忆：草稿的触发时刻一并摘掉——更正是另一句陈述，
/// 原提醒时刻对它未必成立（宁可漏提醒不可错日期）。
#[tokio::test]
async fn corrected_memory_loses_its_draft_trigger() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let item = r#"[{"title":"周五复盘","body":"周五和小王复盘。","type":"episodic",
        "trigger_at":"2099-01-15T09:00:00Z"}]"#;

    let (rep, _, _) = run(
        &lt,
        item,
        vec![ok(r#"{"verdict":"contradictory","reason":"流水写的是周四","correction":"周四和小王复盘。"}"#)],
        true,
    )
    .await;
    assert_eq!(counts(&rep), (1, 1, 0, 0));
    assert_eq!(rep.trigger_dropped, 1, "更正条目的触发时刻计入丢弃");
    let active = memories(&lt, MemoryStatus::Active).await;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].body, "周四和小王复盘。");
    assert_eq!(active[0].trigger_at, None, "草稿的触发时刻不随更正保留");
}

/// 更正恰与同 source 已入库的某条正文相同（有损重扫轮）：不重复入库、
/// 计 skipped_dup_item；校验计数只记落库的记忆。
#[tokio::test]
async fn corrected_body_duplicating_an_existing_memory_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let row = upsert(&lt, "s-1", CONTENT).await;
    let correction = "本仓库统一用 npm 管理依赖。";
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:default:lingtai".into(),
        title: Some("上轮落成的好条".into()),
        body: correction.into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!(
            "lt:t:mac-1:s-1:{}",
            lingtai_types::pointer::content_hash16(CONTENT)
        )],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    // 行级 fail 计数在场 = 上轮有损：整段走主链重试（否则整段判重跳过）
    lt.store
        .set_dream_state(&format!("enc:fail:default:{row}"), "1")
        .await
        .unwrap();

    let approved_before = events_of(dir.path(), "memories.approved").len();
    let (rep, _, audit) = run(
        &lt,
        ONE_ITEM,
        vec![ok(r#"{"verdict":"contradictory","reason":"流水定的是 npm","correction":"本仓库统一用 npm 管理依赖。"}"#)],
        true,
    )
    .await;
    assert_eq!(
        audit.received_requests().await.unwrap().len(),
        1,
        "换正文之前照常校验一次"
    );
    assert_eq!((rep.memories_created, rep.skipped_dup_item), (0, 1));
    assert_eq!(counts(&rep), (0, 0, 0, 0), "校验计数只记落库的记忆");
    assert_eq!(memories(&lt, MemoryStatus::Active).await.len(), 1);
    // 被判重跳过的更正行没有入库：不留 approved，也不留 added
    assert_eq!(
        events_of(dir.path(), "memories.approved").len(),
        approved_before,
        "更正后被判重跳过的行不留 approved"
    );
    assert!(events_of(dir.path(), "memories.added").is_empty());
}

/// 熔断器一轮一个、各 owner 共用：判别端点连续失败到阈值后，同一轮里
/// 后续 owner 的条目也不再校验（端点不可达是轮级属性，不该每个 owner
/// 各付一遍超时）。
#[tokio::test]
async fn breaker_is_shared_across_owners_within_a_round() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let six_items = (0..6)
        .map(|i| {
            format!(r#"{{"title":"条目 {i}","body":"第 {i} 条记忆正文。","type":"episodic"}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let six_items = format!("[{six_items}]");
    upsert(&lt, "s-1", CONTENT).await;
    upsert_owner(&lt, "bob", "s-b", CONTENT).await;

    let (rep, _, audit) = run_many(
        &lt,
        vec![ok(&six_items), ok(&six_items)],
        vec![ResponseTemplate::new(500); CHECK_FAIL_STREAK * 2],
        true,
        false,
    )
    .await;
    assert_eq!(rep.memories_created, 12, "两个 owner 各 6 条都照写");
    assert_eq!(counts(&rep), (0, 0, 0, 12));
    assert_eq!(
        audit.received_requests().await.unwrap().len(),
        CHECK_FAIL_STREAK,
        "整轮的判别调用止于阈值"
    );
}

/// `n` 条候选记忆的校验全部失败：逐条放行写 active，失败计 errors。
async fn assert_fail_open(
    lt: &Arc<Lingtai>,
    dir: &std::path::Path,
    items: &str,
    n: usize,
    verdicts: Vec<ResponseTemplate>,
) {
    let (rep, _, _) = run(lt, items, verdicts, true).await;
    assert_eq!(rep.memories_created, n);
    assert_eq!(counts(&rep), (0, 0, 0, n), "失败计 errors");
    let active = memories(lt, MemoryStatus::Active).await;
    assert_eq!(active.len(), n, "判定失败放行");
    assert_eq!(events_of(dir, "memories.approved").len(), n);
    assert!(events_of(dir, "memories.added").is_empty());
    assert_eq!(last_encode_payload(dir)["check_errors"], json!(n));
}

/// 判别调用失败（HTTP 5xx）：放行——encode 主路与水位不受扰。
#[tokio::test]
async fn failed_check_call_lets_memory_through() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let id = upsert(&lt, "s-1", CONTENT).await;
    assert_fail_open(
        &lt,
        dir.path(),
        ONE_ITEM,
        1,
        vec![ResponseTemplate::new(500)],
    )
    .await;
    assert_eq!(
        lt.store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .as_deref(),
        Some(id.as_str()),
        "该段编码完，水位照推"
    );
}

/// 判别输出不可解析（非 JSON、未知 verdict）：放行。
#[tokio::test]
async fn unparseable_verdict_lets_memory_through() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let two_items = r#"[
        {"title":"其一","body":"第一条记忆正文。","type":"episodic"},
        {"title":"其二","body":"第二条记忆正文。","type":"episodic"}
    ]"#;
    assert_fail_open(
        &lt,
        dir.path(),
        two_items,
        2,
        vec![ok("思考中……"), ok(r#"{"verdict":"bogus"}"#)],
    )
    .await;
}

/// 判别端点不可达（主端点正常）：逐条放行，不中断 encode。
#[tokio::test]
async fn unreachable_judge_lets_memory_through() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let main = seq_server(vec![ok(ONE_ITEM)]).await;
    // 端口 1 属特权端口，直连必拒绝；绕开系统代理（代理会把连接被拒改写成 502）
    let dead = ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap();
    let rep = encode_pass(
        Arc::clone(&lt),
        &client(&main),
        &dead,
        "default",
        20,
        false,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!((rep.memories_created, rep.check_errors), (1, 1));
    assert_eq!(memories(&lt, MemoryStatus::Active).await.len(), 1);
}

/// 连续失败熔断：判别端点连着失败到阈值后，本轮余下条目不再校验——
/// 每条都放行并计 errors，判别端点的调用次数止于阈值。
#[tokio::test]
async fn consecutive_failures_stop_checking_for_the_rest_of_the_round() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let six_items = (0..6)
        .map(|i| {
            format!(r#"{{"title":"条目 {i}","body":"第 {i} 条记忆正文。","type":"episodic"}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let streak = lingtai_dream::write_check::CHECK_FAIL_STREAK;
    let (rep, _, audit) = run(
        &lt,
        &format!("[{six_items}]"),
        vec![ResponseTemplate::new(500); streak + 1],
        true,
    )
    .await;
    assert_eq!(rep.memories_created, 6, "熔断期间的记忆照写");
    assert_eq!(
        counts(&rep),
        (0, 0, 0, 6),
        "没拿到有效判决的条目都计 errors"
    );
    assert_eq!(
        audit.received_requests().await.unwrap().len(),
        streak,
        "调用止于阈值"
    );
    assert_eq!(memories(&lt, MemoryStatus::Active).await.len(), 6);
}

/// 含各模式凭据的样本原文。
const SECRET_CONTENT: &str = "部署时用了 postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test \
     和 api key sk-abcdefghijklmnop1234，还有 password=hunter2";
const GITHUB_TOKEN: &str = "ghp_16C7e42F292c6912E7710c838347Ae178B4a";

async fn judge_user_content(server: &MockServer) -> String {
    let reqs = server.received_requests().await.expect("captured");
    let body: Value = reqs.last().unwrap().body_json().expect("json body");
    body["messages"][1]["content"].as_str().unwrap().to_string()
}

/// 输入侧脱敏：送判别模型的记忆 title/body（产出侧已过滤）与原文
/// （输入侧已过滤）都不带凭据原文。
#[tokio::test]
async fn check_input_is_redacted_before_it_reaches_the_judge() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(
        &lt,
        "s-1",
        &format!("日志：token {GITHUB_TOKEN} 泄露。{SECRET_CONTENT}"),
    )
    .await;
    let echo = r#"[{"title":"选型 pnpm","body":"部署用了 api key sk-abcdefghijklmnop1234，改用 pnpm。","type":"episodic"}]"#;

    let (rep, _, audit) = run_redacting(&lt, echo, vec![ok(CONSISTENT)], true, true).await;
    assert_eq!((rep.memories_created, rep.check_checked), (1, 1));
    assert!(rep.redacted > 0, "开态必须计到：{rep:?}");
    let user = judge_user_content(&audit).await;
    assert!(!user.contains(GITHUB_TOKEN), "原文凭据不得进判别请求");
    assert!(
        !user.contains("sk-abcdefghijklmnop1234"),
        "记忆 body 凭据不得进判别请求"
    );
    assert!(user.contains("[REDACTED:github_token"), "{user}");
    assert!(user.contains("[REDACTED:"), "记忆侧同过标记");
    let active = memories(&lt, MemoryStatus::Active).await;
    assert!(!active[0].body.contains("sk-abcdefghijklmnop1234"));
}

/// 产出侧脱敏：判别模型给的更正回显凭据时，入库正文替换为标记、
/// 命中计入报告；关态直通对照。
#[tokio::test]
async fn correction_from_judge_is_redacted_before_it_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let verdict = ok(&format!(
        r#"{{"verdict":"contradictory","reason":"流水定的是 npm，token {GITHUB_TOKEN} 写错了","correction":"本仓库用 npm，token {GITHUB_TOKEN} 已泄露"}}"#
    ));
    // 草稿正文本身带凭据（编码模型回显）：产出侧脱敏先替换，再进校验
    let draft = ONE_ITEM.replace("npm/yarn。", &format!("npm/yarn，token {GITHUB_TOKEN}。"));

    let (rep, _, _) = run_redacting(&lt, &draft, vec![verdict.clone()], true, true).await;
    assert_eq!(rep.check_corrected, 1, "{rep:?}");
    assert!(rep.redacted >= 1, "更正命中计入报告：{rep:?}");
    let active = memories(&lt, MemoryStatus::Active).await;
    assert_eq!(active.len(), 1);
    assert!(
        active[0].body.contains("[REDACTED:github_token"),
        "{}",
        active[0].body
    );
    assert!(!active[0].body.contains(GITHUB_TOKEN));
    // 留痕随事件落库，同样不带明文凭据
    let approved = events_of(dir.path(), "memories.approved");
    assert_eq!(approved.len(), 1);
    let trace = approved[0].1.to_string();
    assert!(trace.contains("[REDACTED:github_token"), "{trace}");
    assert!(
        !trace.contains(GITHUB_TOKEN),
        "判词与原稿不得带明文凭据：{trace}"
    );

    // 关态直通
    let dir2 = tempfile::tempdir().unwrap();
    let lt2 = Arc::new(Lingtai::open(dir2.path()).unwrap());
    upsert(&lt2, "s-1", CONTENT).await;
    let (rep, _, _) = run_redacting(&lt2, ONE_ITEM, vec![verdict], true, false).await;
    assert_eq!((rep.check_corrected, rep.redacted), (1, 0));
    let active = memories(&lt2, MemoryStatus::Active).await;
    assert!(active[0].body.contains(GITHUB_TOKEN), "关态产出直通");
}

/// 留审臂的判词同样先脱敏再落事件：`memories.added` 的 `check_reason`
/// 是替换后的标记，不带明文凭据。
#[tokio::test]
async fn held_reason_is_redacted_before_it_lands_on_the_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let verdict = ok(&format!(
        r#"{{"verdict":"contradictory","reason":"流水相反，token {GITHUB_TOKEN} 写错了"}}"#
    ));

    let (rep, _, _) = run_redacting(&lt, ONE_ITEM, vec![verdict], true, true).await;
    assert_eq!(
        (rep.check_checked, rep.check_corrected, rep.check_pending),
        (1, 0, 1),
        "{rep:?}"
    );
    let pending = memories(&lt, MemoryStatus::Pending).await;
    assert_eq!(pending.len(), 1);
    let added = events_of(dir.path(), "memories.added");
    assert_eq!(added.len(), 1);
    assert_eq!(
        added[0].1,
        json!({
            "memory_id": pending[0].id,
            "scope": "personal:default:lingtai",
            "check": "contradictory",
            "check_reason": format!(
                "流水相反，token {} 写错了",
                lingtai_dream::redact::redacted_marker("github_token")
            ),
        }),
        "留审行的判词脱敏后才落事件"
    );
}

/// 原文取编码器看到的那一段：超过截断上限的长段，判别请求里的原文与
/// 编码请求里的原文逐字相同（已截断，不是未截断的全文）。
#[tokio::test]
async fn check_sees_the_same_truncated_transcript_as_the_encoder() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let long = "定下来用 pnpm，理由是磁盘占用低。".repeat(3000);
    assert!(long.chars().count() > 24_000);
    upsert(&lt, "s-1", &long).await;
    let server = seq_server(vec![ok(ONE_ITEM), ok(CONSISTENT)]).await;
    let chat = client(&server);
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.check_checked, 1);
    let reqs = server.received_requests().await.expect("captured");
    assert_eq!(reqs.len(), 2, "提炼一次 + 校验一次");
    let encoder_input: Value = reqs[0].body_json().unwrap();
    let encoder_input = encoder_input["messages"][1]["content"].as_str().unwrap();
    assert_eq!(encoder_input.chars().count(), 24_000, "编码请求里已截断");
    let user = judge_user_content(&server).await;
    let user: Value = serde_json::from_str(&user).unwrap();
    assert_eq!(user["transcript_content"], json!(encoder_input));
}

/// 开关关闭：纵向校验与横向对账一并短路——判别端点零调用，计数恒 0。
#[tokio::test]
async fn audit_on_write_false_skips_the_check_entirely() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let (rep, _, audit) = run(
        &lt,
        ONE_ITEM,
        vec![ok(r#"{"verdict":"unverifiable","reason":"不该被调到"}"#)],
        false,
    )
    .await;
    assert_eq!(rep.memories_created, 1);
    assert_eq!(counts(&rep), (0, 0, 0, 0));
    assert!(audit.received_requests().await.unwrap().is_empty());
    assert_eq!(memories(&lt, MemoryStatus::Active).await.len(), 1);
    assert_eq!(
        payload_counts(dir.path()),
        (Some(0), Some(0), Some(0), Some(0)),
        "关态四键恒 0"
    );
}

/// encode 的三种产物类型（episodic / user / feedback）都过校验。
#[tokio::test]
async fn all_product_types_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", CONTENT).await;
    let three = r#"[
        {"title":"情形","body":"情形记忆正文。","type":"episodic"},
        {"title":"偏好","body":"偏好记忆正文。","type":"user"},
        {"title":"纠正","body":"纠正记忆正文。","type":"feedback"}
    ]"#;
    let (rep, _, audit) = run(&lt, three, vec![ok(CONSISTENT); 3], true).await;
    assert_eq!(rep.memories_created, 3);
    assert_eq!(counts(&rep), (3, 0, 0, 0));
    assert_eq!(audit.received_requests().await.unwrap().len(), 3);
}
