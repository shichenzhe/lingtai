//! 晋升级（promote_pass L1+L2，M44 spec Part C，R-M44-2/3/4/6/7）行为
//! 测试：wiremock 假 chat + tempdir 库（sqlite，dream 测试族无 embedder
//! 先例），覆盖路由表全臂——①高置信晋升（active + `lt:promote:` 指针 +
//! `memories.approved` pipeline=promote 事件 + `dream.promote` 事件形状 +
//! 原件双活不动）②低置信 pending 提议（无 approved 事件）③判不值得 →
//! 内容寻址否决 memo（二轮 memo 命中零 LLM）④无 ACL 行资格门拦截
//! （零写入零 LLM）⑤二轮指针防重全 skip ⑥目标库 knn 前置查重（零 LLM）
//! ⑦失败语义（不可达整轮 Err / HTTP 5xx 计数跳过 / 坏 JSON 计数跳过且
//! 不写 memo——下轮重试成功）⑧chat 缺席整轮 skip。另锁请求形状（system
//! prompt 逐字 + user JSON {project, memory{id,title,body}}）。
//! L2 泛化相（⑨-⑬）：⑨双项目等价簇 + 双映射 + org_level 高置信 →
//! team:eng 一条 active 泛化件（sources 含候选与等价件两条
//! `lt:generalize:` 指针；等价件零触达；二轮全 skip）⑩无映射 →
//! no_team_mapping 计数（零 LLM）⑪目标 team 库前置查重拦截（零 LLM）
//! ⑫低置信 → pending 提议 ⑬!org_level → `gv:` memo（二轮全 skip）。

use std::path::Path;
use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_core::backend::Role;
use lingtai_core::llm::{ChatCfg, ChatClient, EmbedCfg};
use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
use lingtai_core::vector::Embedder;
use lingtai_dream::encode::content_hash16;
use lingtai_dream::promote::{
    GENERALIZE_SYSTEM_PROMPT, PROMOTE_SYSTEM_PROMPT, generalize_memo_key, promote_memo_key,
};
use lingtai_dream::promote_pass;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CONF_FLOOR: f64 = 0.8;
const DEDUP_SIM: f64 = 0.9;

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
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
    }
}

/// 整轮不可达路径：端口 1 属特权端口且在临时端口范围之外，直连必拒绝
/// （audit_write 测试同款）。
fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

/// 挂 mock embedder（knn 前置查重门只在 embedder 在场时开；mount 保险）。
async fn attach_embedder(lt: &Lingtai) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .mount(&server)
        .await;
    lt.set_embedder(Some(
        Embedder::new(&EmbedCfg {
            base_url: server.uri(),
            model: "test-embed-model".into(),
            api_key: None,
            dims: None,
        })
        .unwrap(),
    ));
    server
}

/// 一条 active semantic 记忆（scope/title/body 参数化；body ≥10 字符过
/// semantic 校验）。
async fn add_semantic(lt: &Lingtai, scope: &str, title: &str, body: &str) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec!["主题".into()],
        sources: vec![],
    })
    .await
    .unwrap()
}

/// 与 [`lingtai_dream::promote`] 的 content_hash16_of 同式（title+body 的
/// FNV-1a）——e2e 侧重算 memo 键断言内容寻址形态。
fn memo_key_of(m: &Memory) -> String {
    promote_memo_key(
        &m.id,
        &content_hash16(&format!(
            "{}\n\n{}",
            m.title.as_deref().unwrap_or(""),
            m.body
        )),
    )
}

/// L2 泛化否决 memo 键同式（`gv:` 前缀）。
fn gv_memo_key_of(m: &Memory) -> String {
    generalize_memo_key(
        &m.id,
        &content_hash16(&format!(
            "{}\n\n{}",
            m.title.as_deref().unwrap_or(""),
            m.body
        )),
    )
}

/// 直查 memory_versions 行数（双活断言——原件零版本快照）。
fn versions_of(data_dir: &Path, memory_id: &str) -> Vec<(i64, String, String)> {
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

/// 直查 events 表的 memories.approved payload（audit_write 测试同款）。
fn approved_payloads(data_dir: &Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT payload FROM events WHERE kind = 'memories.approved' ORDER BY id ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .map(|p| serde_json::from_str(&p).unwrap())
        .collect()
}

/// 直查 events 表的 dream.promote payload（link 测试同款只读直查）。
fn dream_promote_payloads(data_dir: &Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT payload FROM events WHERE kind = 'dream.promote'
             ORDER BY at ASC, id ASC",
        )
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
        .collect()
}

/// 从捕获请求解析 user JSON（messages[1]）。
fn user_json_of(req: &wiremock::Request) -> serde_json::Value {
    let body: serde_json::Value = req.body_json().expect("json body");
    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap()
}

async fn memories_in(lt: &Lingtai, scope: &str, status: &MemoryStatus) -> Vec<Memory> {
    lt.store
        .list_memories(None, Some(status), Some(scope), 10, 0)
        .await
        .unwrap()
}

/// ① 高置信晋升：active 落 `project:lingtai` + sources 指针
/// `lt:promote:<原id>` + type/title/body/tags 逐字复制 + confidence 0.5 +
/// `memories.approved`（pipeline=promote）+ `dream.promote` 事件形状
/// （owners/l1/l2）+ 原件双活不动（零版本快照）+ 请求形状。
#[tokio::test]
async fn high_conf_promotes_active_pointer_and_events() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    let orig = add_semantic(
        &lt,
        "personal:alice:lingtai",
        "连接池治理",
        "连接池耗尽时用 pgbouncer 缓解，并配置池上限与超时。",
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"worth_sharing": true, "confidence": 0.9, "reason": "跨人通用"}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l1.candidates, rep.l1.promoted),
        (1, 1),
        "高置信 → 晋升"
    );
    assert_eq!(rep.skipped_reason, None);

    // 新记忆：project scope + active + 逐字复制 + 指针 source + confidence 0.5
    let promoted = memories_in(&lt, "project:lingtai", &MemoryStatus::Active).await;
    assert_eq!(promoted.len(), 1);
    let p = &promoted[0];
    assert_eq!(p.type_, MemoryType::Semantic);
    assert_eq!(p.title, orig.title, "title 逐字复制");
    assert_eq!(p.body, orig.body, "body 逐字复制");
    assert_eq!(p.tags, orig.tags, "tags 逐字复制");
    assert!((p.confidence - 0.5).abs() < 1e-9, "confidence 固定 0.5");
    assert_eq!(
        p.sources,
        vec![format!("lt:promote:{}", orig.id)],
        "指针 source"
    );

    // 原件双活（R-M44-3）：仍 active、scope 不动、零版本快照
    let o = lt.store.get_memory(&orig.id).await.unwrap().unwrap();
    assert_eq!(o.status, MemoryStatus::Active);
    assert_eq!(o.scope, "personal:alice:lingtai");
    assert!(
        versions_of(dir.path(), &orig.id).is_empty(),
        "原件零版本快照"
    );

    // memories.approved 事件（M30 §B1 形态，pipeline=promote）
    let ap = approved_payloads(dir.path());
    assert_eq!(ap.len(), 1);
    assert_eq!(
        ap[0],
        json!({"memory_id": p.id, "pipeline": "promote", "reason": "auto: promote"})
    );

    // dream.promote 事件：owners + l1 计数 + l2 零计数（无 project 候选）
    let dp = dream_promote_payloads(dir.path());
    assert_eq!(dp.len(), 1, "非全零轮单条事件");
    assert_eq!(dp[0]["owners"], json!(["alice"]), "送判 owner 去重集");
    assert_eq!(dp[0]["l1"]["candidates"], json!(1));
    assert_eq!(dp[0]["l1"]["promoted"], json!(1));
    assert_eq!(dp[0]["l1"]["pending_proposed"], json!(0));
    assert_eq!(dp[0]["l1"]["declined"], json!(0));
    assert_eq!(dp[0]["l1"]["skipped_not_member"], json!(0));
    assert_eq!(dp[0]["l2"]["candidates"], json!(0), "无 project 候选");
    assert_eq!(dp[0]["l2"]["generalized"], json!(0));

    // 请求形状：system prompt 逐字；user JSON {project, memory{id,title,body}}
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1, "一次单条判定调用");
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(PROMOTE_SYSTEM_PROMPT)
    );
    let user = user_json_of(&reqs[0]);
    assert_eq!(user["project"], json!("lingtai"), "项目 slug 入 payload");
    assert_eq!(user["memory"]["id"], json!(orig.id));
    assert_eq!(user["memory"]["title"], json!("连接池治理"));
    assert_eq!(
        user["memory"]["body"],
        json!("连接池耗尽时用 pgbouncer 缓解，并配置池上限与超时。")
    );
}

/// ② 低置信（worth 而 confidence < floor）：同形 pending 提议——无
/// approved 事件；事件 l1.pending_proposed 计数。
#[tokio::test]
async fn low_conf_proposes_pending_without_approved_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    add_semantic(
        &lt,
        "personal:alice:lingtai",
        "巡检流程",
        "数据库巡检按周执行，先查慢查询再查连接数。",
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"worth_sharing": true, "confidence": 0.3, "reason": "有价值但拿不准"}"#)
            .await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l1.candidates, rep.l1.pending_proposed, rep.l1.promoted),
        (1, 1, 0),
        "worth 而低置信 → pending 提议"
    );

    // project scope 落 pending 一条（/review 面）；active 零
    let pending = memories_in(&lt, "project:lingtai", &MemoryStatus::Pending).await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].sources.len(), 1);
    assert!(pending[0].sources[0].starts_with("lt:promote:"));
    assert!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .is_empty()
    );

    // 无 approved 事件（pending 非自动批准）；dream.promote 记 pending_proposed
    assert!(
        approved_payloads(dir.path()).is_empty(),
        "pending 不落 approved"
    );
    let dp = dream_promote_payloads(dir.path());
    assert_eq!(dp.len(), 1);
    assert_eq!(dp[0]["l1"]["pending_proposed"], json!(1));
    assert_eq!(dp[0]["l1"]["promoted"], json!(0));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// ③ 判不值得：写内容寻址否决 memo（`pv:<id>:<hash16>`）+ 零写入；
/// 二轮 memo 命中 → declined 计数、零 LLM 调用。
#[tokio::test]
async fn declined_writes_content_addressed_memo() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    let orig = add_semantic(
        &lt,
        "personal:alice:lingtai",
        "个人偏好",
        "我个人喜欢在深夜重构代码，白天开会效率高。",
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"worth_sharing": false, "confidence": 0.9, "reason": "个人偏好"}"#)
            .await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat.clone()),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l1.candidates, rep.l1.declined, rep.l1.promoted),
        (1, 1, 0)
    );
    assert!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .is_empty(),
        "判不值得零写入"
    );
    assert!(approved_payloads(dir.path()).is_empty());

    // 否决 memo 在场（内容寻址键形态）
    let key = memo_key_of(&orig);
    assert!(
        key.starts_with(&format!("pv:{}:", orig.id)),
        "pv: 键形态：{key}"
    );
    assert_eq!(
        lt.store.get_dream_state(&key).await.unwrap().as_deref(),
        Some("1"),
        "否决 memo 落库"
    );

    // 二轮：memo 命中 → declined 计数、零新增 LLM 调用
    let rep2 = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep2.l1.candidates, rep2.l1.declined),
        (1, 1),
        "memo 命中计 declined"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "二轮零 LLM 调用（memo 防重）"
    );
}

/// ④ 无 ACL 行（资格门，R-M44-2）：skipped_not_member 计数、零写入、
/// 零 LLM 调用（reader 角色同拒——单测矩阵已锁，e2e 锁无行主路径）。
#[tokio::test]
async fn no_acl_row_skips_with_zero_writes() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    add_semantic(
        &lt,
        "personal:alice:lingtai",
        "选型记录",
        "本项目统一用 pnpm 管理依赖，锁文件入库。",
    )
    .await;

    let (server, chat) = chat_returning(r#"{"worth_sharing": true, "confidence": 0.9}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep.l1.candidates,
            rep.l1.skipped_not_member,
            rep.l1.promoted
        ),
        (1, 1, 0),
        "无行不晋（超管旁路不获资格）"
    );
    assert!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .is_empty(),
        "零写入"
    );
    assert!(approved_payloads(dir.path()).is_empty(), "零 approved 事件");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "资格门在 LLM 前——零调用"
    );
}

/// ⑤ 二轮全 skip：高置信晋升后重跑——指针防重命中（skipped_promoted）、
/// 零新增记忆、零新增 LLM 调用。
#[tokio::test]
async fn second_round_fully_skips_via_pointer_guard() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    add_semantic(
        &lt,
        "personal:alice:lingtai",
        "部署约束",
        "生产环境部署窗口为每周二凌晨，需提前两小时冻结变更。",
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"worth_sharing": true, "confidence": 0.9, "reason": "团队都该知道"}"#)
            .await;
    let rep1 = promote_pass(
        Arc::clone(&lt),
        Some(chat.clone()),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(rep1.l1.promoted, 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // 二轮：候选仍入窗（无水位）→ 指针防重拦截
    let rep2 = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep2.l1.candidates,
            rep2.l1.skipped_promoted,
            rep2.l1.promoted
        ),
        (1, 1, 0),
        "二轮指针防重全 skip"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "二轮零 LLM 调用"
    );
    assert_eq!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .len(),
        1,
        "不重复晋升"
    );
    assert_eq!(
        approved_payloads(dir.path()).len(),
        1,
        "approved 事件不重复"
    );
}

/// ⑥ 目标库前置查重（防重③）：目标 scope 已有高余弦近邻（knn top-1 ≥
/// dedup_sim）→ deduped 计数、零 LLM 调用、零写入。dims=2 + mock embedder
/// （无 embedder 时本门跳过——门开的前提）。
#[tokio::test]
async fn target_library_near_duplicate_dedups_without_llm() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    // 句柄必须绑活到测试尾：丢弃即关服，后续 MockServer 可能复用该端口
    // ——背景嵌入会打进 chat 假服污染 received_requests（端口复现见 ⑨）。
    let _embedder_srv = attach_embedder(&lt).await;
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    // 目标库既有条（active semantic，向量与候选近同向：余弦 ~0.995）
    let existing = add_semantic(
        &lt,
        "project:lingtai",
        "既有治理",
        "连接池耗尽用 pgbouncer 缓解的既定方案说明。",
    )
    .await;
    lt.store
        .upsert_vector(&existing.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    let orig = add_semantic(
        &lt,
        "personal:alice:lingtai",
        "候选治理",
        "连接池耗尽的缓解方案复盘与结论整理。",
    )
    .await;
    lt.store
        .upsert_vector(&orig.id, 2, &[1.0, 0.0])
        .await
        .unwrap();

    let (server, chat) = chat_returning(r#"{"worth_sharing": true, "confidence": 0.9}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l1.candidates, rep.l1.deduped, rep.l1.promoted),
        (1, 1, 0),
        "目标库近重复 → deduped"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "查重门在 LLM 前——零调用"
    );
    // project scope 仍只有既有条（零新写入）
    let actives = memories_in(&lt, "project:lingtai", &MemoryStatus::Active).await;
    assert_eq!(actives.len(), 1);
    assert_eq!(actives[0].id, existing.id);
}

/// ⑦ 失败语义：不可达 → 整轮 Err（零写入）；HTTP 5xx → skipped_llm_error
/// 计数跳过；坏 JSON → skipped_parse_fail 计数跳过且**不写 memo**——
/// 换正常 chat 后同候选重试成功（无水位不丢）。
#[tokio::test]
async fn llm_failure_semantics_err_status_and_parse() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    let orig = add_semantic(
        &lt,
        "personal:alice:lingtai",
        "备份策略",
        "数据库按日全量备份加 binlog 增量，保留三十天。",
    )
    .await;

    // 不可达 → 整轮 Err（零写入零 memo）
    let dead = dead_chat();
    assert!(
        promote_pass(
            Arc::clone(&lt),
            Some(dead),
            20,
            CONF_FLOOR,
            CONF_FLOOR,
            DEDUP_SIM,
            false
        )
        .await
        .is_err(),
        "不可达整轮 Err"
    );
    assert!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .is_empty()
    );
    assert!(
        lt.store
            .get_dream_state(&memo_key_of(&orig))
            .await
            .unwrap()
            .is_none()
    );

    // HTTP 5xx → skipped_llm_error 计数跳过（不 Err、零写入零 memo）
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l1.candidates, rep.l1.skipped_llm_error, rep.l1.promoted),
        (1, 1, 0)
    );
    assert!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .is_empty()
    );
    assert!(
        lt.store
            .get_dream_state(&memo_key_of(&orig))
            .await
            .unwrap()
            .is_none()
    );

    // 坏 JSON → skipped_parse_fail 计数跳过，不写 memo（下轮可重试）
    let (_s, chat) = chat_returning("这不是 JSON 对象（坏输出演示）").await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep.l1.candidates,
            rep.l1.skipped_parse_fail,
            rep.l1.promoted
        ),
        (1, 1, 0)
    );
    assert!(
        lt.store
            .get_dream_state(&memo_key_of(&orig))
            .await
            .unwrap()
            .is_none(),
        "parse 失败不写 memo——内容未被否决"
    );

    // 同候选换正常 chat → 重试成功（无水位不丢）
    let (_s, chat) =
        chat_returning(r#"{"worth_sharing": true, "confidence": 0.9, "reason": "重试成功"}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(rep.l1.promoted, 1, "parse 失败后下轮重试成功");
    assert_eq!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .len(),
        1
    );
}

/// ⑧ chat 缺席 → 整轮 skip：skipped_reason = "no chat"，全零计数、
/// 零写入零事件零报错。
#[tokio::test]
async fn chat_absent_skips_whole_round_zero_writes() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_acl("project:lingtai", "alice", Role::Writer)
        .await
        .unwrap();
    add_semantic(
        &lt,
        "personal:alice:lingtai",
        "候选条目",
        "接口超时统一按五秒熔断并记录追踪号。",
    )
    .await;

    let rep = promote_pass(
        Arc::clone(&lt),
        None,
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(rep.skipped_reason.as_deref(), Some("no chat"));
    assert_eq!(rep.l1, lingtai_dream::L1Rep::default(), "skip 态全零");
    assert_eq!(rep.l2, lingtai_dream::L2Rep::default(), "skip 态全零");
    assert!(
        memories_in(&lt, "project:lingtai", &MemoryStatus::Active)
            .await
            .is_empty()
    );
    assert!(approved_payloads(dir.path()).is_empty());
    assert!(dream_promote_payloads(dir.path()).is_empty(), "零事件");
}

/// ⑨ L2 泛化主路径（R-M44-4/6）：project:lingtai 与 project:mcp-gateway
/// 各一条近余弦（cos ≈ 0.995 ≥ dedup_sim）等价记忆 + 双双映射 team:eng
/// + wiremock 回 org_level 高置信 → team:eng 落**一条** active 泛化件，
/// sources 含候选与等价件两条 `lt:generalize:` 指针；请求形状
/// {team, memory, equivalents}；等价件零触达（原位 active + 零版本快照
/// ——R-M44-6 簇仅信号）；approved 事件 pipeline=generalize；二轮全
/// skip（双指针防重）。
#[tokio::test]
async fn l2_generalizes_equivalent_project_memories_to_team() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    // 句柄必须绑活到测试尾：丢弃即关服，后续 MockServer 可能复用该端口
    // ——背景嵌入会打进 chat 假服污染 received_requests（端口复现见 ⑨）。
    let _embedder_srv = attach_embedder(&lt).await;
    lt.store
        .set_project_team("lingtai", "team:eng")
        .await
        .unwrap();
    lt.store
        .set_project_team("mcp-gateway", "team:eng")
        .await
        .unwrap();
    let a = add_semantic(
        &lt,
        "project:lingtai",
        "限流治理",
        "对外接口统一按令牌桶限流，突发上限两倍且秒级收敛。",
    )
    .await;
    lt.store.upsert_vector(&a.id, 2, &[1.0, 0.0]).await.unwrap();
    let b = add_semantic(
        &lt,
        "project:mcp-gateway",
        "限流治理等价",
        "网关对外接口统一按令牌桶限流，突发上限两倍并秒级收敛。",
    )
    .await;
    lt.store
        .upsert_vector(&b.id, 2, &[0.99, 0.1])
        .await
        .unwrap();

    let (server, chat) =
        chat_returning(r#"{"org_level": true, "confidence": 0.9, "reason": "跨项目通用"}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat.clone()),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    // 两候选：先处理者泛化，后者被多指针防重拦截
    assert_eq!(
        (
            rep.l2.candidates,
            rep.l2.generalized,
            rep.l2.skipped_promoted
        ),
        (2, 1, 1),
        "一等价对只泛化一次"
    );
    assert_eq!(rep.l1.candidates, 0, "无 personal 候选——L1 零漂移");
    assert_eq!(rep.skipped_reason, None);

    // team:eng 一条 active 泛化件：逐字复制判定候选 + 双指针 sources +
    // confidence 0.5（recent 序 modified_at DESC——先处理者二选一，按
    // 请求捕获定位后统一断言）
    let team_mems = memories_in(&lt, "team:eng", &MemoryStatus::Active).await;
    assert_eq!(team_mems.len(), 1, "等价对只落一条");
    let g = &team_mems[0];
    let mut want = vec![
        format!("lt:generalize:{}", a.id),
        format!("lt:generalize:{}", b.id),
    ];
    let mut got = g.sources.clone();
    want.sort();
    got.sort();
    assert_eq!(got, want, "候选 + 等价簇成员各一条指针");
    assert!((g.confidence - 0.5).abs() < 1e-9, "confidence 固定 0.5");

    // 请求形状：一次判定调用；system prompt 逐字；user JSON 三键
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1, "第二候选指针防重——仅一次判定调用");
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(GENERALIZE_SYSTEM_PROMPT)
    );
    let user = user_json_of(&reqs[0]);
    assert_eq!(
        user["team"],
        json!("team:eng"),
        "team 全形 scope 入 payload"
    );
    let judged_id = user["memory"]["id"].as_str().unwrap().to_string();
    let (cand, equiv, equiv_project) = if judged_id == a.id {
        (&a, &b, "mcp-gateway")
    } else {
        (&b, &a, "lingtai")
    };
    assert_eq!(g.title, cand.title, "title 逐字复制判定候选");
    assert_eq!(g.body, cand.body, "body 逐字复制判定候选");
    assert_eq!(g.tags, cand.tags, "tags 逐字复制判定候选");
    let eqs = user["equivalents"].as_array().expect("equivalents array");
    assert_eq!(eqs.len(), 1, "等价簇恰一条（另一 project 的近余弦）");
    assert_eq!(eqs[0]["project"], json!(equiv_project));
    assert_eq!(eqs[0]["title"], json!(equiv.title));
    assert_eq!(eqs[0]["body"], json!(equiv.body));

    // 等价件零触达（R-M44-6：簇仅信号——不动不标不归并）
    for orig in [&a, &b] {
        let o = lt.store.get_memory(&orig.id).await.unwrap().unwrap();
        assert_eq!(o.status, MemoryStatus::Active, "原件原位 active");
        assert!(versions_of(dir.path(), &orig.id).is_empty(), "零版本快照");
    }

    // approved 事件（pipeline=generalize）+ dream.promote 事件 l2 计数
    let ap = approved_payloads(dir.path());
    assert_eq!(ap.len(), 1);
    assert_eq!(
        ap[0],
        json!({"memory_id": g.id, "pipeline": "generalize", "reason": "auto: generalize"})
    );
    let dp = dream_promote_payloads(dir.path());
    assert_eq!(dp.len(), 1, "非全零轮单条事件");
    assert_eq!(dp[0]["owners"], json!([]), "L2 候选无 owner 段");
    assert_eq!(dp[0]["l2"]["candidates"], json!(2));
    assert_eq!(dp[0]["l2"]["generalized"], json!(1));
    assert_eq!(dp[0]["l2"]["skipped_promoted"], json!(1));
    assert_eq!(dp[0]["l2"]["no_team_mapping"], json!(0));

    // 二轮：两候选都命中指针防重（sources 多指针）——零新增 LLM 调用
    let rep2 = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep2.l2.candidates,
            rep2.l2.skipped_promoted,
            rep2.l2.generalized
        ),
        (2, 2, 0),
        "二轮双指针防重全 skip"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "二轮零 LLM 调用"
    );
    assert_eq!(
        memories_in(&lt, "team:eng", &MemoryStatus::Active)
            .await
            .len(),
        1,
        "不重复泛化"
    );
    assert_eq!(approved_payloads(dir.path()).len(), 1, "approved 不重复");
}

/// ⑩ 无归属映射：project:other 的候选 → no_team_mapping 计数（事件
/// 断言）、零 LLM 调用、零写入（不判不强造目标）。
#[tokio::test]
async fn l2_no_team_mapping_skips_without_llm() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    add_semantic(
        &lt,
        "project:other",
        "孤儿项目",
        "未登记归属映射的项目知识，不进入任何团队库。",
    )
    .await;

    let (server, chat) = chat_returning(r#"{"org_level": true, "confidence": 0.9}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep.l2.candidates,
            rep.l2.no_team_mapping,
            rep.l2.generalized
        ),
        (1, 1, 0),
        "无映射 → no_team_mapping"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "映射门在 LLM 前——零调用"
    );
    assert!(
        lt.store
            .list_memories(None, None, Some("team:*"), 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "零写入（team: 前缀全空）"
    );
    let dp = dream_promote_payloads(dir.path());
    assert_eq!(dp.len(), 1);
    assert_eq!(dp[0]["l2"]["no_team_mapping"], json!(1));
    assert_eq!(dp[0]["l2"]["generalized"], json!(0));
}

/// ⑪ 目标 team 库前置查重（L2 防重③）：team:eng 已有高余弦 active（knn
/// top-1 ≥ dedup_sim）→ deduped 拦截、零 LLM 调用（断言调用数）、零
/// 写入。dims=2 + mock embedder（门开的前提）。
#[tokio::test]
async fn l2_team_library_near_duplicate_dedups_without_llm() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    // 句柄必须绑活到测试尾：丢弃即关服，后续 MockServer 可能复用该端口
    // ——背景嵌入会打进 chat 假服污染 received_requests（端口复现见 ⑨）。
    let _embedder_srv = attach_embedder(&lt).await;
    lt.store
        .set_project_team("lingtai", "team:eng")
        .await
        .unwrap();
    // 目标 team 库既有条（active semantic，向量与候选近同向：余弦 ~0.995）
    let existing = add_semantic(
        &lt,
        "team:eng",
        "既有规范",
        "对外接口统一限流的既定团队规范条目。",
    )
    .await;
    lt.store
        .upsert_vector(&existing.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    let orig = add_semantic(
        &lt,
        "project:lingtai",
        "候选治理",
        "对外接口限流方案的复盘结论与参数整理。",
    )
    .await;
    lt.store
        .upsert_vector(&orig.id, 2, &[1.0, 0.0])
        .await
        .unwrap();

    let (server, chat) = chat_returning(r#"{"org_level": true, "confidence": 0.9}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l2.candidates, rep.l2.deduped, rep.l2.generalized),
        (1, 1, 0),
        "目标 team 库近重复 → deduped"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "查重门在 LLM 前——零调用"
    );
    let actives = memories_in(&lt, "team:eng", &MemoryStatus::Active).await;
    assert_eq!(actives.len(), 1, "零新写入");
    assert_eq!(actives[0].id, existing.id);
}

/// ⑫ 低置信（org_level 而 confidence < floor）：team scope 同形 pending
/// 提议——无 approved 事件；事件 l2.pending_proposed 计数。
#[tokio::test]
async fn l2_low_conf_proposes_pending_without_approved_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_project_team("lingtai", "team:eng")
        .await
        .unwrap();
    add_semantic(
        &lt,
        "project:lingtai",
        "值班经验",
        "值班时先看告警聚合再看慢查询，按 Runbook 逐项排查。",
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"org_level": true, "confidence": 0.3, "reason": "通用但拿不准"}"#).await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            rep.l2.candidates,
            rep.l2.pending_proposed,
            rep.l2.generalized
        ),
        (1, 1, 0),
        "org_level 而低置信 → pending 提议"
    );
    let pending = memories_in(&lt, "team:eng", &MemoryStatus::Pending).await;
    assert_eq!(pending.len(), 1);
    // pending 条的指针指向 project 原件（id 不同——新条是复制件）
    let orig = lt
        .store
        .list_memories(
            None,
            Some(&MemoryStatus::Active),
            Some("project:lingtai"),
            10,
            0,
        )
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        pending[0].sources,
        vec![format!("lt:generalize:{}", orig.id)]
    );
    assert!(
        memories_in(&lt, "team:eng", &MemoryStatus::Active)
            .await
            .is_empty()
    );
    assert!(
        approved_payloads(dir.path()).is_empty(),
        "pending 不落 approved"
    );
    let dp = dream_promote_payloads(dir.path());
    assert_eq!(dp.len(), 1);
    assert_eq!(dp[0]["l2"]["pending_proposed"], json!(1));
    assert_eq!(dp[0]["l2"]["generalized"], json!(0));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// ⑬ !org_level：declined + 内容寻址 `gv:<id>:<hash16>` memo（键形态 +
/// 值 "1"）；二轮 memo 命中 → declined 计数、零新增 LLM 调用、零写入。
#[tokio::test]
async fn l2_not_org_level_declines_with_memo_second_round_skips() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .set_project_team("lingtai", "team:eng")
        .await
        .unwrap();
    let orig = add_semantic(
        &lt,
        "project:lingtai",
        "单项目惯例",
        "本项目内部目录结构的命名惯例说明，仅此项目适用。",
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"org_level": false, "confidence": 0.9, "reason": "仅单项目适用"}"#)
            .await;
    let rep = promote_pass(
        Arc::clone(&lt),
        Some(chat.clone()),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep.l2.candidates, rep.l2.declined, rep.l2.generalized),
        (1, 1, 0)
    );
    assert!(
        memories_in(&lt, "team:eng", &MemoryStatus::Active)
            .await
            .is_empty(),
        "判不泛化零写入"
    );
    assert!(approved_payloads(dir.path()).is_empty());

    // 泛化否决 memo 在场（gv: 键形态 + 值 "1"）
    let key = gv_memo_key_of(&orig);
    assert!(
        key.starts_with(&format!("gv:{}:", orig.id)),
        "gv: 键形态：{key}"
    );
    assert_eq!(
        lt.store.get_dream_state(&key).await.unwrap().as_deref(),
        Some("1"),
        "泛化否决 memo 落库"
    );

    // 二轮：memo 命中 → declined 计数、零新增 LLM 调用
    let rep2 = promote_pass(
        Arc::clone(&lt),
        Some(chat),
        20,
        CONF_FLOOR,
        CONF_FLOOR,
        DEDUP_SIM,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep2.l2.candidates, rep2.l2.declined),
        (1, 1),
        "memo 命中计 declined"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "二轮零 LLM 调用（memo 防重）"
    );
    assert!(
        memories_in(&lt, "team:eng", &MemoryStatus::Active)
            .await
            .is_empty()
    );
}
