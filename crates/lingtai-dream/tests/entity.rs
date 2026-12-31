//! 实体级（entity_pass，M46 spec 2026-11-24）行为测试：LLM 三元组抽取 +
//! 规范化合并（upsert_entity 幂等 / insert_relation 四元幂等）+ 逐 owner
//! 水位（`ent:o:<owner>`）稳态安静 + scope 隔离 + 降级铁则（无 chat /
//! enabled=false 整体 skip）+ 失败分类（HTTP 4xx/5xx 与坏 JSON 计数跳过
//! 不阻断、整轮不可达 Err 水位不动）+ 非 active 行不入输入集。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lingtai_dream::entity::entity_memo_key;
use lingtai_dream::entity_pass;
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 一条 active 记忆（2ms 间隔保证 created_at 严格递增——先加者较早）。
async fn add_mem(lt: &Lingtai, scope: &str, title: &str, body: &str) -> Memory {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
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
        .unwrap();
    std::thread::sleep(Duration::from_millis(2));
    m
}

/// 假 chat：`/chat/completions` 恒回 `assistant_content`（200）。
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

/// 整轮不可达路径：端口 1 属特权端口且在临时端口范围之外，直连必拒绝
/// （encode 测试同款——with_no_proxy 防系统代理把"连接被拒"改写成 502）。
fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

/// 直查 events 表全部 dream.entity payload（list_recent_events 不回 payload，
/// 同 merge 测试先例以独立连接只读直查；at 升序）。
fn dream_entity_payloads(data_dir: &Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT payload FROM events WHERE kind = 'dream.entity'
             ORDER BY at ASC, id ASC",
        )
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
        .collect()
}

/// ① 有关系的语料建图：实体规范化合并落库 + 有向关系行（溯源 = 记忆）+
/// 轮计数 + 逐 owner 水位推进 + `dream.entity` 事件 + 输入侧脱敏（M11）。
#[tokio::test]
async fn related_corpus_builds_graph_with_events_and_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_mem(
        &lt,
        "personal:default",
        "迁移复盘",
        "lingtai 从 sqlite 迁移到 PostgreSQL，检索改用 ParadeDB。顺手换掉泄漏的 sk-live-abcdef1234567890。",
    )
    .await;

    // LLM 输出实体名大小写不规范（PostgreSQL/ParadeDB）——清洗面归一到
    // normalize_entity_name 口径（小写折叠）后合并
    let (server, chat) = chat_returning(
        r#"{"entities":[{"name":"Lingtai","type":"项目"},{"name":"PostgreSQL","type":"技术"},{"name":"ParadeDB","type":"技术"}],
            "relations":[{"src":"lingtai","predicate":"迁移到","dst":"postgresql"},{"src":"lingtai","predicate":"使用","dst":"paradedb"}]}"#,
    )
    .await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat.clone()), true)
        .await
        .unwrap();
    assert_eq!(rep.owners, 1);
    assert_eq!(rep.memories_scanned, 1);
    assert_eq!(rep.entities_created, 3, "三个新实体（归一名）");
    assert_eq!(rep.entities_merged, 0);
    assert_eq!(rep.relations_created, 2);
    assert_eq!(rep.no_relations, 0);
    assert_eq!(
        (
            rep.skipped_llm_error,
            rep.skipped_parse_fail,
            rep.skipped_invalid
        ),
        (0, 0, 0)
    );
    assert!(rep.skipped_reason.is_none());

    // 实体行：scope=记忆的 scope，名已归一
    let ents = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap();
    let names: Vec<&str> = ents.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["lingtai", "paradedb", "postgresql"],
        "(name,id) 升序"
    );
    assert!(ents.iter().all(|e| e.scope == "personal:default"));
    let lingtai_id = ents
        .iter()
        .find(|e| e.name == "lingtai")
        .unwrap()
        .id
        .clone();

    // 关系行：有向三元组 + 溯源记忆 + scope
    let rels = lt
        .store
        .relations_from_entities("personal:default", std::slice::from_ref(&lingtai_id), 1)
        .await
        .unwrap();
    assert_eq!(rels.len(), 2);
    assert!(
        rels.iter()
            .all(|r| r.source_memory_id == m.id && r.scope == "personal:default")
    );
    let preds: Vec<&str> = rels.iter().map(|r| r.predicate.as_str()).collect();
    assert!(
        preds.contains(&"使用") && preds.contains(&"迁移到"),
        "{preds:?}"
    );

    // 请求面：title/body 入 prompt 且敏感串已脱敏（M11 保守恒脱敏）；
    // 第二个请求是源段校验（同一份源段 payload 复用，新增校验调用面）
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2, "一记忆两调用（抽取 + 源段校验）");
    let body: serde_json::Value = serde_json::from_slice(reqs[0].body.as_slice()).unwrap();
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("迁移复盘"));
    assert!(!user.contains("sk-live-abcdef1234567890"), "输入侧脱敏");
    let check_body: serde_json::Value = serde_json::from_slice(reqs[1].body.as_slice()).unwrap();
    assert!(
        check_body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("源段"),
        "第二调用走源段校验 prompt"
    );
    assert!(
        !check_body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("sk-live-abcdef1234567890"),
        "校验输入恒脱敏"
    );

    // 水位 + 事件
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(m.created_at.as_str())
    );
    let payloads = dream_entity_payloads(dir.path());
    assert_eq!(payloads.len(), 1, "dream.entity 逐 owner 一条");
    assert_eq!(payloads[0]["owner"], serde_json::json!("default"));
    assert_eq!(payloads[0]["entities_created"], serde_json::json!(3));
    assert_eq!(payloads[0]["relations_created"], serde_json::json!(2));

    // 轮 2（稳态）：水位后无新记忆 → 全零安静、零 LLM、水位不动
    let rep2 = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(
        (
            rep2.owners,
            rep2.memories_scanned,
            rep2.entities_created,
            rep2.relations_created
        ),
        (1, 0, 0, 0)
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "轮 2 零新调用（总量仍轮 1 的抽取 + 校验两条）"
    );
    assert_eq!(dream_entity_payloads(dir.path()).len(), 1, "全零轮不落事件");
}

/// ② 无关系空抽取 = 正常（不报错）+ 重抽幂等（水位回拨强扫：实体
/// upsert 幂等、关系四元主键幂等——同记忆重抽不重复建）。
#[tokio::test]
async fn empty_extraction_normal_and_reextraction_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let a = add_mem(&lt, "personal:default", "无实体", "今天天气不错。").await;

    let (server, chat) = chat_returning(r#"{"entities":[],"relations":[]}"#).await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat.clone()), true)
        .await
        .unwrap();
    assert_eq!(rep.memories_scanned, 1);
    assert_eq!(rep.no_relations, 1, "空数组=正常计数不报错");
    assert_eq!(rep.entities_created + rep.entities_merged, 0);
    assert_eq!(rep.relations_created, 0);
    assert!(
        lt.store
            .entities_for("personal:default", None)
            .await
            .unwrap()
            .is_empty(),
        "空抽取零写入"
    );
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(a.created_at.as_str()),
        "空抽取轮照常推水位（该记忆已消费，不重扫）"
    );

    // 新记忆 b（有关系）；轮 2 只扫 b
    let b = add_mem(
        &lt,
        "personal:default",
        "栈选型",
        "lingtai 使用 postgresql。",
    )
    .await;
    let (_s2, chat2) = chat_returning(
        r#"{"entities":[{"name":"lingtai"},{"name":"postgresql","type":"技术"}],
            "relations":[{"src":"lingtai","predicate":"使用","dst":"postgresql"}]}"#,
    )
    .await;
    drop(server); // 轮 1 的 mock 不再命中（b 的抽取走 chat2）
    let rep2 = entity_pass(Arc::clone(&lt), Some(chat2.clone()), true)
        .await
        .unwrap();
    assert_eq!(rep2.memories_scanned, 1, "a 不重扫");
    assert_eq!(rep2.entities_created, 2);
    assert_eq!(rep2.relations_created, 1);

    // 水位回拨到 a 与 b 之间（a.created_at < b.created_at）强扫 b：重抽
    // 幂等——实体行数不翻倍、关系四元主键去重行数不变
    lt.store
        .set_dream_state(&entity_memo_key("default"), &a.created_at)
        .await
        .unwrap();
    let rep3 = entity_pass(Arc::clone(&lt), Some(chat2), true)
        .await
        .unwrap();
    assert_eq!(
        rep3.entities_merged, 2,
        "重抽命中既有行（merged 非 created）"
    );
    assert_eq!(rep3.entities_created, 0);
    assert_eq!(rep3.relations_created, 1, "计数面=写入调用数（幂等重落）");
    let ents = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap();
    assert_eq!(ents.len(), 2, "实体行不翻倍（(scope,name) 唯一）");
    let ids: Vec<String> = ents.iter().map(|e| e.id.clone()).collect();
    let rels = lt
        .store
        .relations_from_entities("personal:default", &ids, 1)
        .await
        .unwrap();
    assert_eq!(rels.len(), 1, "关系行不翻倍（四元主键幂等）");
    assert_eq!(rels[0].source_memory_id, b.id);
}

/// ③ scope 隔离：alice/bob 同名实体各自行（M18 跨 scope 同名 = 不同实体），
/// 关系与水位互不串库。
#[tokio::test]
async fn scope_isolation_same_named_entities_stay_per_owner() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let a = add_mem(
        &lt,
        "personal:alice",
        "alice 选型",
        "lingtai 使用 postgresql。",
    )
    .await;
    let b = add_mem(&lt, "personal:bob", "bob 选型", "lingtai 使用 postgresql。").await;

    let extraction = r#"{"entities":[{"name":"lingtai"},{"name":"postgresql"}],
        "relations":[{"src":"lingtai","predicate":"使用","dst":"postgresql"}]}"#;
    let (server, chat) = chat_returning(extraction).await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(rep.owners, 2);
    assert_eq!(rep.entities_created, 4, "每 scope 各两行");
    assert_eq!(rep.relations_created, 2);
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        4,
        "每记忆两调用（抽取 + 源段校验）× 2 owner"
    );

    for (scope, mem) in [("personal:alice", &a), ("personal:bob", &b)] {
        let ents = lt.store.entities_for(scope, None).await.unwrap();
        assert_eq!(ents.len(), 2, "{scope} 各自实体行");
        assert!(ents.iter().all(|e| e.scope == scope));
        let lingtai_id = ents
            .iter()
            .find(|e| e.name == "lingtai")
            .unwrap()
            .id
            .clone();
        let rels = lt
            .store
            .relations_from_entities(scope, &[lingtai_id], 1)
            .await
            .unwrap();
        assert_eq!(rels.len(), 1, "{scope} 只见本人关系");
        assert_eq!(rels[0].source_memory_id, mem.id, "溯源=本人记忆");
        assert_eq!(rels[0].scope, scope);
    }
    // 同名实体跨 scope 是不同行（id 不同）
    let alice_pg = lt
        .store
        .entities_for("personal:alice", Some(&["PostgreSQL".into()]))
        .await
        .unwrap();
    let bob_pg = lt
        .store
        .entities_for("personal:bob", Some(&["PostgreSQL".into()]))
        .await
        .unwrap();
    assert_eq!(alice_pg.len(), 1);
    assert_eq!(bob_pg.len(), 1);
    assert_ne!(alice_pg[0].id, bob_pg[0].id, "M18：跨 scope 同名不同实体");
    // 逐 owner 水位各自推进
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("alice"))
            .await
            .unwrap()
            .as_deref(),
        Some(a.created_at.as_str())
    );
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("bob"))
            .await
            .unwrap()
            .as_deref(),
        Some(b.created_at.as_str())
    );
}

/// ④ 降级铁则——无 chat：整体 skip（skipped_reason="no chat"），零写入
/// 零水位零事件零报错（promote 同款）。
#[tokio::test]
async fn no_chat_skips_whole_pass_zero_writes() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;

    let rep = entity_pass(Arc::clone(&lt), None, true).await.unwrap();
    assert_eq!(rep.skipped_reason.as_deref(), Some("no chat"));
    assert_eq!(
        (
            rep.owners,
            rep.memories_scanned,
            rep.entities_created,
            rep.relations_created
        ),
        (0, 0, 0, 0)
    );
    assert!(
        lt.store
            .entities_for("personal:default", None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .is_none(),
        "零水位写入"
    );
    assert!(dream_entity_payloads(dir.path()).is_empty(), "零事件");
}

/// ⑤ 降级铁则——enabled=false：整体 skip（skipped_reason="disabled"），
/// 零写入且不触 LLM（配置关是安静态，不 warn 不刷屏）。
#[tokio::test]
async fn disabled_skips_whole_pass_without_llm_calls() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;

    let (server, chat) = chat_returning(r#"{"entities":[],"relations":[]}"#).await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), false)
        .await
        .unwrap();
    assert_eq!(rep.skipped_reason.as_deref(), Some("disabled"));
    assert_eq!(rep.memories_scanned, 0);
    assert!(
        lt.store
            .entities_for("personal:default", None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "skip 态零 LLM 调用"
    );
}

/// ⑥ 失败分类（编码级纪律）：HTTP 5xx / 坏 JSON → 计数跳过该记忆不阻断
/// pass，水位照常推进（该记忆不重试）；混合轮里后续记忆照常抽取。
#[tokio::test]
async fn llm_5xx_and_bad_json_skip_memory_but_round_continues() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let _a = add_mem(&lt, "personal:default", "第一条", "内容一。").await;
    let b = add_mem(&lt, "personal:default", "第二条", "内容二。").await;

    // 先挂一次性 500，再挂 200 好输出（wiremock 先挂者先匹配）→ 首请求
    // （种子序 = created_at ASC，先 a）500、次请求（b）好输出：a 计数
    // 跳过、b 照常建图
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant",
                "content": r#"{"entities":[{"name":"lingtai"}],"relations":[]}"#}}]
        })))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(rep.memories_scanned, 2);
    assert_eq!(rep.skipped_llm_error, 1, "a 的 5xx 计数跳过");
    assert_eq!(rep.entities_created, 1, "b 照常抽取");
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(b.created_at.as_str()),
        "逐条失败不回退水位（encode 纪律——毒记忆不卡整条流）"
    );
    assert_eq!(
        lt.store
            .entities_for("personal:default", None)
            .await
            .unwrap()[0]
            .name,
        "lingtai"
    );

    // 坏 JSON：整记忆 parse_fail 计数，零写入不报错
    let dir2 = tempfile::tempdir().unwrap();
    let lt2 = Arc::new(Lingtai::open(dir2.path()).unwrap());
    add_mem(&lt2, "personal:default", "坏输出", "内容。").await;
    let (_s2, chat2) = chat_returning("我觉得这条记忆没有可抽取的实体。").await;
    let rep2 = entity_pass(Arc::clone(&lt2), Some(chat2), true)
        .await
        .unwrap();
    assert_eq!(rep2.skipped_parse_fail, 1);
    assert_eq!(rep2.entities_created + rep2.entities_merged, 0);
    assert!(
        lt2.store
            .entities_for("personal:default", None)
            .await
            .unwrap()
            .is_empty()
    );
}

/// ⑦ 整轮不可达（连接被拒）：Err 返回、水位不动，下轮好 chat 重试同窗
/// 成功（profile/encode 同款失败分类）。
#[tokio::test]
async fn unreachable_aborts_round_watermark_held_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;

    let err = entity_pass(Arc::clone(&lt), Some(dead_chat()), true)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("unreachable"),
        "错误文案含 unreachable：{err:#}"
    );
    assert!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .is_none(),
        "不可达整轮失败：水位不动，下轮重试同窗"
    );
    assert!(
        lt.store
            .entities_for("personal:default", None)
            .await
            .unwrap()
            .is_empty()
    );

    // 重试同窗（好 chat）→ 建图成功
    let (_s, chat) = chat_returning(
        r#"{"entities":[{"name":"lingtai"},{"name":"postgresql"}],
            "relations":[{"src":"lingtai","predicate":"使用","dst":"postgresql"}]}"#,
    )
    .await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(rep.memories_scanned, 1, "同窗重试（m 未被跳过）");
    assert_eq!(rep.relations_created, 1);
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(m.created_at.as_str())
    );
}

/// ⑧ 输入集 = active 行（brief 冻结）：pending 行不入扫描集不推水位；
/// 转正后（created_at 仍 > 水位的尾部常见态）下一轮补扫建图。
#[tokio::test]
async fn pending_memory_not_scanned_until_active() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let a = add_mem(
        &lt,
        "personal:default",
        "已生效",
        "lingtai 使用 postgresql。",
    )
    .await;
    // pending 行（promote/upgrade 低置信提议形态）：created_at 晚于 a
    let p = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:default".into(),
            title: Some("待审提议".into()),
            body: "lingtai 部署 paradedb。".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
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
    std::thread::sleep(Duration::from_millis(2));

    let extraction = r#"{"entities":[{"name":"lingtai"},{"name":"postgresql"}],
        "relations":[]}"#;
    let (server, chat) = chat_returning(extraction).await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(rep.memories_scanned, 1, "只有 active 的 a 入扫描集");
    assert_eq!(rep.entities_created, 2, "pending 行不入抽取");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "仅 active 行被处理：一抽取一源段校验（pending 行零 LLM）"
    );
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(a.created_at.as_str()),
        "pending 行不推水位（p.created_at > 水位 → 转正后可补扫）"
    );
    assert!(
        !lt.store
            .entities_for("personal:default", Some(&["paradedb".into()]))
            .await
            .unwrap()
            .iter()
            .any(|e| e.name == "paradedb"),
        "paradedb 只存在于 pending 行——未抽取"
    );

    // 人工批准 p（状态翻转，created_at 不动——仍 > 水位）→ 下一轮补扫
    let activated = NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:default".into(),
        title: Some("待审提议".into()),
        body: "lingtai 部署 paradedb。".into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    lt.update(&p.id, &activated, "human", "test approve")
        .await
        .unwrap();
    // 换 mock：转正行 p 的正文含 paradedb——抽取面相应多一个实体
    let (_s2, chat2) =
        chat_returning(r#"{"entities":[{"name":"lingtai"},{"name":"paradedb"}],"relations":[]}"#)
            .await;
    let rep2 = entity_pass(Arc::clone(&lt), Some(chat2), true)
        .await
        .unwrap();
    assert_eq!(rep2.memories_scanned, 1, "补扫转正行");
    assert_eq!(rep2.entities_created, 1, "paradedb 新实体");
    assert_eq!(rep2.entities_merged, 1, "lingtai 命中既有行");
}

// ---- M57 二期：三级判同（精确 canonical ∪ 别名 → 保守 LLM 批量判同 →
// 别名落表）----

/// 直查 dream_state 表的 `ea:` 判同 memo 键集（events 直查同款先例——
/// 独立连接只读）。
fn disambig_memo_keys(data_dir: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT key FROM dream_state WHERE key LIKE 'ea:%' ORDER BY key ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

/// 按序多响应 mock：第 i 个请求回 `responses[i]`，末位兜底其后所有请求
/// （一记忆的调用序 = 抽取 → 源段校验 → 判同）。
async fn chat_then_seq(responses: &[&str]) -> (MockServer, ChatClient) {
    let server = MockServer::start().await;
    let last = responses.len() - 1;
    for (i, content) in responses.iter().enumerate() {
        let mut mock = Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": content}}]
            })));
        if i < last {
            mock = mock.up_to_n_times(1);
        }
        mock.mount(&server).await;
    }
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    (server, chat)
}

/// 按序双响应 mock：首个请求回 `first`（抽取），其后回 `rest`（源段校验
/// 或判同——空抽取轮校验短路时即判同）。
async fn chat_then(first: &str, rest: &str) -> (MockServer, ChatClient) {
    chat_then_seq(&[first, rest]).await
}

/// ⑨ 级 2 精确命中别名：预置 link_entity_alias(aliasX → entityA) → 后续
/// 抽出（归一后）aliasX → 复用 entityA id、不新建行、不重复落别名。
#[tokio::test]
async fn alias_exact_hit_reuses_canonical_id_without_new_row() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 轮 1：冷启动建 canonical "postgresql"（既有名集空 → 零判同调用）
    add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;
    let (server, chat) =
        chat_returning(r#"{"entities":[{"name":"postgresql","type":"技术"}],"relations":[]}"#)
            .await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(rep.entities_created, 1);
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "冷启动零判同调用（仅一抽取 + 一源段校验）"
    );
    let pg = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap()
        .pop()
        .unwrap();
    // 手工预置别名（Task 3 面；dream.entity 之外的写者标记）
    lt.store
        .link_entity_alias(&pg.id, "postgres db", "personal:default", "test.setup")
        .await
        .unwrap();

    // 轮 2：新记忆抽出 "Postgres DB"（归一 "postgres db"）→ 级 2 精确命中
    add_mem(&lt, "personal:default", "运维", "postgres db 挂了。").await;
    let (server2, chat2) =
        chat_returning(r#"{"entities":[{"name":"Postgres DB"}],"relations":[]}"#).await;
    drop(server);
    let rep2 = entity_pass(Arc::clone(&lt), Some(chat2), true)
        .await
        .unwrap();
    assert_eq!(rep2.entities_merged, 1, "别名命中 = 复用既有行");
    assert_eq!(rep2.entities_created, 0);
    assert_eq!(rep2.aliases_linked, 0, "精确命中不新增别名链接");
    assert_eq!(rep2.disambiguated, 0, "未送判");
    assert_eq!(
        server2.received_requests().await.unwrap().len(),
        2,
        "精确命中（canonical ∪ 别名）零判同调用（仅一抽取 + 一源段校验）"
    );
    // 表面：实体行不增、canonical 名不变、别名表仍一条
    let ents = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap();
    assert_eq!(ents.len(), 1);
    assert_eq!(ents[0].name, "postgresql");
    assert_eq!(ents[0].id, pg.id);
    let aliases = lt
        .store
        .list_entity_aliases("personal:default", None)
        .await
        .unwrap();
    assert_eq!(aliases, vec![("postgres db".into(), pg.id.clone())]);
}

/// ⑩ 级 3 LLM 判同命中：新名 "postgres db" vs canonical "postgresql" →
/// mock 判 same → link_entity_alias 落表（source=dream.entity）+ canonical
/// 名不变 + 不新建 + 事件 additive 计数键 + 判同输入恒脱敏。
#[tokio::test]
async fn llm_disambig_hit_links_alias_canonical_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;
    let (_s1, chat1) =
        chat_returning(r#"{"entities":[{"name":"postgresql","type":"技术"}],"relations":[]}"#)
            .await;
    entity_pass(Arc::clone(&lt), Some(chat1), true)
        .await
        .unwrap();
    let pg = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap()
        .pop()
        .unwrap();

    // 轮 2：新记忆抽两个新名——"postgres db"（判同 same 命中）与一个含
    // 密钥形态的名（判同输入须脱敏）
    add_mem(
        &lt,
        "personal:default",
        "运维",
        "postgres db 挂了，密钥 sk-live-abcdef1234567890 需轮换。",
    )
    .await;
    let (server, chat) = chat_then_seq(&[
        r#"{"entities":[{"name":"postgres db"},{"name":"密钥 sk-live-abcdef1234567890 轮换"}],"relations":[]}"#,
        // 源段校验放行（两候选均被源段支撑——判同面不受扰）
        r#"{"entities":[{"name":"postgres db","verdict":"supported","reason":"源段提到"},{"name":"密钥 sk-live-abcdef1234567890 轮换","verdict":"supported","reason":"源段提到"}],"relations":[]}"#,
        r#"{"same":[{"alias":"postgres db","canonical":"postgresql"}],"distinct":["密钥 sk-live-abcdef1234567890 轮换"]}"#,
    ])
    .await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(rep.disambiguated, 2, "两待判名均落定结论");
    assert_eq!(rep.aliases_linked, 1);
    assert_eq!(rep.entities_merged, 1, "same 复用既有行");
    assert_eq!(rep.entities_created, 1, "distinct 走新建");

    // 表面：别名落表（source=dream.entity）、canonical 行名不变、不新建
    // "postgres db" 行
    let aliases = lt
        .store
        .list_entity_aliases("personal:default", None)
        .await
        .unwrap();
    assert_eq!(aliases, vec![("postgres db".into(), pg.id.clone())]);
    let ents = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap();
    let names: Vec<&str> = ents.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"postgresql"), "canonical 名永不改");
    assert!(!names.contains(&"postgres db"), "判同命中不新建行");
    // 请求面：判同是第 3 个请求（抽取 → 源段校验 → 判同）——payload 含
    // 双侧名单 + 恒脱敏（M11）
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 3, "一抽取 + 一源段校验 + 一判同（批量单次）");
    let body: serde_json::Value = serde_json::from_slice(reqs[2].body.as_slice()).unwrap();
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(
        user.contains("postgres db") && user.contains("postgresql"),
        "{user}"
    );
    assert!(!user.contains("sk-live-abcdef1234567890"), "判同输入恒脱敏");
    // 事件 payload：additive 计数键在场（非全零轮）
    let payloads = dream_entity_payloads(dir.path());
    let last = payloads.last().unwrap();
    assert_eq!(last["disambiguated"], serde_json::json!(2));
    assert_eq!(last["aliases_linked"], serde_json::json!(1));
    // 事件全部轮的键面：既有计数键不受扰（additive）
    assert_eq!(payloads[0]["entities_created"], serde_json::json!(1));

    // 轮 3（稳态收敛）：同一名再现 → 级 2 别名精确命中，零判同调用
    add_mem(&lt, "personal:default", "再记", "postgres db 又挂了。").await;
    let (_s3, chat3) =
        chat_returning(r#"{"entities":[{"name":"postgres db"}],"relations":[]}"#).await;
    let rep3 = entity_pass(Arc::clone(&lt), Some(chat3), true)
        .await
        .unwrap();
    assert_eq!(rep3.disambiguated, 0, "别名库丰富后稳态零判同");
    assert_eq!(rep3.entities_merged, 1);
    assert_eq!(rep3.entities_created, 0);
}

/// ⑪ 级 3 判同否决：mock 判 distinct → upsert_entity 新建 + memo 落
/// dream_state（`ea:` 键）；水位回拨重扫同输入 → 零新 LLM 调用。
#[tokio::test]
async fn llm_disambig_distinct_creates_and_memo_blocks_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let a = add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;
    let (_s1, chat1) =
        chat_returning(r#"{"entities":[{"name":"postgresql","type":"技术"}],"relations":[]}"#)
            .await;
    entity_pass(Arc::clone(&lt), Some(chat1), true)
        .await
        .unwrap();

    // 轮 2：新记忆抽 "nginx" → 待判 → 判 distinct → 新建 + memo
    add_mem(&lt, "personal:default", "新组件", "引入 nginx 做网关。").await;
    let (server, chat) = chat_then_seq(&[
        r#"{"entities":[{"name":"nginx","type":"组件"}],"relations":[]}"#,
        // 源段校验放行（nginx 被源段支撑——判同面不受扰）
        r#"{"entities":[{"name":"nginx","verdict":"supported","reason":"源段提到"}],"relations":[]}"#,
        r#"{"same":[],"distinct":["nginx"]}"#,
    ])
    .await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();
    assert_eq!(rep.disambiguated, 1);
    assert_eq!(rep.aliases_linked, 0);
    assert_eq!(rep.entities_created, 1, "否决走新建");
    let ents = lt
        .store
        .entities_for("personal:default", Some(&["nginx".into()]))
        .await
        .unwrap();
    assert_eq!(ents.len(), 1, "nginx 落 canonical 行");
    assert!(
        lt.store
            .list_entity_aliases("personal:default", None)
            .await
            .unwrap()
            .is_empty(),
        "否决不落别名"
    );
    // memo 落 dream_state（owner 命名空间键）
    let keys = disambig_memo_keys(dir.path());
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(
        keys[0].starts_with("ea:default:"),
        "内容寻址键形态：{}",
        keys[0]
    );

    // 水位回拨到 a 与 b 之间强扫同一条记忆 b（同输入）：nginx 已成
    // canonical → 精确命中，判同零新调用；memo 原位不动
    lt.store
        .set_dream_state(&entity_memo_key("default"), &a.created_at)
        .await
        .unwrap();
    let (_s2, chat2) = chat_returning(r#"{"entities":[{"name":"nginx"}],"relations":[]}"#).await;
    let rep2 = entity_pass(Arc::clone(&lt), Some(chat2), true)
        .await
        .unwrap();
    assert_eq!(rep2.entities_merged, 1, "重扫精确命中");
    assert_eq!(rep2.disambiguated, 0, "零重送");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        3,
        "轮 2 共三调用（抽取 + 源段校验 + 判同）；轮 3 走 chat2 不增此数"
    );
    assert_eq!(disambig_memo_keys(dir.path()).len(), 1, "memo 不翻倍");
}

/// ⑫ 判同失败纪律：LLM 坏 JSON → 计数跳过（待判整批走新建、不丢数据）
/// + 不写 memo + 水位照常推进（不回退）。
#[tokio::test]
async fn llm_disambig_bad_json_falls_back_new_and_advances_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;
    let (_s1, chat1) =
        chat_returning(r#"{"entities":[{"name":"postgresql","type":"技术"}],"relations":[]}"#)
            .await;
    entity_pass(Arc::clone(&lt), Some(chat1), true)
        .await
        .unwrap();

    // 轮 2：抽取好输出，源段校验放行，判同回非 JSON 文本
    let b = add_mem(&lt, "personal:default", "新组件", "引入 nginx 做网关。").await;
    let (_s2, chat2) = chat_then_seq(&[
        r#"{"entities":[{"name":"nginx"}],"relations":[]}"#,
        r#"{"entities":[{"name":"nginx","verdict":"supported","reason":"源段提到"}],"relations":[]}"#,
        "我觉得这些都是不同的新实体。",
    ])
    .await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat2), true)
        .await
        .unwrap();
    assert_eq!(
        rep.check_failed, 0,
        "源段校验已落定（放行），失败面只在判同"
    );
    assert_eq!(rep.skipped_disambig_parse_fail, 1, "坏 JSON 计数跳过");
    assert_eq!(rep.disambiguated, 0, "无结论落定");
    assert_eq!(rep.entities_created, 1, "该批名走新建路径（不丢数据）");
    assert!(
        lt.store
            .entities_for("personal:default", Some(&["nginx".into()]))
            .await
            .unwrap()
            .len()
            == 1
    );
    assert!(
        disambig_memo_keys(dir.path()).is_empty(),
        "坏输出不写 memo（下轮重试）"
    );
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(b.created_at.as_str()),
        "水位照常推进（不回退）"
    );
}

// ---- 源段校验（写入时校验：实体/关系行入库前对照源段裁决）----

/// ⑬ 拦阻面：无支撑实体（docker——源段没提的诱导形态）与明确相反的
/// 关系（postgresql→lingtai「弃用」）不入库 + 逐条计数 + 有支撑候选
/// 照常落库 + 事件 additive 键在场。
#[tokio::test]
async fn source_check_blocks_unsupported_and_contradictory_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_mem(
        &lt,
        "personal:default",
        "迁移复盘",
        "lingtai 从 sqlite 迁移到 postgresql，检索改用 paradedb。",
    )
    .await;

    let extraction = r#"{"entities":[{"name":"lingtai"},{"name":"postgresql"},{"name":"docker"}],
        "relations":[{"src":"lingtai","predicate":"迁移到","dst":"postgresql"},
                     {"src":"postgresql","predicate":"弃用","dst":"lingtai"}]}"#;
    let check = r#"{"entities":[
        {"name":"lingtai","verdict":"supported","reason":"源段主语"},
        {"name":"postgresql","verdict":"supported","reason":"源段提到"},
        {"name":"docker","verdict":"unsupported","reason":"源段没有依据"}],
        "relations":[
        {"src":"lingtai","predicate":"迁移到","dst":"postgresql","verdict":"supported","reason":"源段陈述"},
        {"src":"postgresql","predicate":"弃用","dst":"lingtai","verdict":"contradictory","reason":"源段是迁移到"}]}"#;
    let (server, chat) = chat_then(extraction, check).await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();

    assert_eq!(rep.memories_scanned, 1);
    assert_eq!(rep.entities_created, 2, "docker 被拦不入库");
    assert_eq!(rep.check_blocked_entities, 1);
    assert_eq!(rep.relations_created, 1, "「弃用」被拦不入库");
    assert_eq!(rep.check_blocked_relations, 1);
    assert_eq!(rep.check_failed, 0);
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "一抽取一校验（冷启动零判同）"
    );

    // 表面：docker 无实体行；关系只剩「迁移到」
    let ents = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap();
    let names: Vec<&str> = ents.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["lingtai", "postgresql"], "{names:?}");
    let lingtai_id = ents
        .iter()
        .find(|e| e.name == "lingtai")
        .unwrap()
        .id
        .clone();
    let rels = lt
        .store
        .relations_from_entities("personal:default", &[lingtai_id], 1)
        .await
        .unwrap();
    assert_eq!(rels.len(), 1);
    assert_eq!(rels[0].predicate, "迁移到");
    assert_eq!(rels[0].source_memory_id, m.id);

    // 水位照常推进（被拦不回退——候选已消费）+ 事件 additive 键在场
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(m.created_at.as_str())
    );
    let payloads = dream_entity_payloads(dir.path());
    let last = payloads.last().unwrap();
    assert_eq!(last["check_blocked_entities"], serde_json::json!(1));
    assert_eq!(last["check_blocked_relations"], serde_json::json!(1));
    assert_eq!(last["check_failed"], serde_json::json!(0));
}

/// ⑭ 放行面：全 supported 结论 → 候选照抽取产物落库零拦阻（校验是增强
/// 不是闸门——supported 不改变入库行为）。
#[tokio::test]
async fn source_check_supported_candidates_land_normally() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;

    let extraction = r#"{"entities":[{"name":"lingtai"},{"name":"postgresql"}],
        "relations":[{"src":"lingtai","predicate":"使用","dst":"postgresql"}]}"#;
    let check = r#"{"entities":[
        {"name":"lingtai","verdict":"supported","reason":"源段主语"},
        {"name":"postgresql","verdict":"supported","reason":"源段提到"}],
        "relations":[
        {"src":"lingtai","predicate":"使用","dst":"postgresql","verdict":"supported","reason":"源段陈述"}]}"#;
    let (_server, chat) = chat_then(extraction, check).await;
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();

    assert_eq!(rep.entities_created, 2);
    assert_eq!(rep.relations_created, 1);
    assert_eq!(rep.check_blocked_entities, 0);
    assert_eq!(rep.check_blocked_relations, 0);
    assert_eq!(rep.check_failed, 0);
    let ents = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap();
    assert_eq!(ents.len(), 2);
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(m.created_at.as_str()),
        "放行轮照常推水位"
    );
}

/// ⑮ 失败容错（裁：Err 直入库——校验是增强不是闸门）：校验调用 5xx →
/// 候选照抽取产物全量入库 + check_failed 计数 + 水位照常推进。
#[tokio::test]
async fn source_check_llm_error_writes_candidates_unchecked() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_mem(&lt, "personal:default", "选型", "lingtai 使用 postgresql。").await;

    // 首请求（抽取）200 好输出；其后（源段校验）500
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant",
                "content": r#"{"entities":[{"name":"lingtai"},{"name":"postgresql"}],"relations":[{"src":"lingtai","predicate":"使用","dst":"postgresql"}]}"#}}]
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("judge boom"))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep = entity_pass(Arc::clone(&lt), Some(chat), true)
        .await
        .unwrap();

    assert_eq!(rep.memories_scanned, 1);
    assert_eq!(rep.entities_created, 2, "校验失败直入库（降级铁则）");
    assert_eq!(rep.relations_created, 1);
    assert_eq!(rep.check_failed, 1);
    assert_eq!(rep.check_blocked_entities + rep.check_blocked_relations, 0);
    let ents = lt
        .store
        .entities_for("personal:default", None)
        .await
        .unwrap();
    assert_eq!(ents.len(), 2, "抽取产物不受校验失败损耗");
    assert_eq!(
        lt.store
            .get_dream_state(&entity_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(m.created_at.as_str()),
        "校验失败不卡水位"
    );
}
