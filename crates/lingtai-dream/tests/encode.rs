//! 编码级（encode_pass）行为测试（brief M2-4 六场景）：wiremock 假 chat 与
//! tempdir 库，覆盖正常提炼/水位推进、R-M2-3 幂等判重、坏 JSON、
//! LLM 5xx 单条推进 vs 整轮不可达不推进、24k 截断与 prompt 常量锁定。

use std::sync::Arc;
use std::time::Duration;

use lingtai_core::Lingtai;
use lingtai_core::llm::{ChatCfg, ChatClient};
use lingtai_core::model::{MemoryStatus, MemoryType, NewTranscript};
use lingtai_dream::encode::ENCODE_SYSTEM_PROMPT;
use lingtai_dream::{EncodeReport, encode_pass};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
/// 不设 expect 次数：dup/空批轮次不会触达 LLM，drop 校验不得因此报错。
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
    }
}

/// 整轮不可达路径：端口 1 属特权端口且在临时端口范围之外，直连必拒绝。
/// 用 `with_no_proxy` 直连——带系统代理（clash 等）的环境会把"连接被拒"
/// 改写成 HTTP 502，混淆失败分类。
fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

async fn upsert(
    lt: &Lingtai,
    session: &str,
    content: &str,
) -> lingtai_core::model::TranscriptRecord {
    lt.store
        .upsert_transcript(&NewTranscript {
            owner: "default".into(),
            machine: "mac-1".into(),
            project: "lingtai".into(),
            session_id: session.into(),
            agent: "claude-code".into(),
            content: content.into(),
        })
        .await
        .unwrap()
}

async fn watermark(lt: &Lingtai) -> Option<String> {
    lt.store.get_dream_state("encode_watermark").await.unwrap()
}

#[tokio::test]
async fn encode_creates_episodic_memories_and_advances_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", r#"[{"role":"user","content":"定下来用 pnpm"}]"#).await;

    let (server, chat) = chat_returning(
        r#"[
        {"title":"选型敲定 pnpm","body":"本仓库统一用 pnpm 管理依赖，不再引入 npm/yarn。","tags":["工程"],"type":"episodic"},
        {"title":"索引锁坑","body":"tantivy 索引目录被旧实例占用时 open 直接报锁冲突，须先停旧实例。","tags":["检索"],"type":"episodic"}
    ]"#,
    )
    .await;

    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(
        rep,
        EncodeReport {
            transcripts_scanned: 1,
            memories_created: 2,
            skipped_parse_fail: 0,
            skipped_llm_error: 0,
            skipped_dup: 0,
            redacted: 0,
        }
    );

    // 记忆：episodic / pending / scope=personal:<default_user> / sources 内容寻址
    // （M14，spec §12.10-3：lt:t:<machine>:<session_id>:<hash16>，与行 id/at 无关）
    let mems = lt
        .store
        .list_memories(
            Some(&MemoryType::Episodic),
            Some(&MemoryStatus::Pending),
            Some("personal:hjx"),
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(mems.len(), 2);
    let content = r#"[{"role":"user","content":"定下来用 pnpm"}]"#;
    let expect_source = format!(
        "lt:t:mac-1:s-1:{}",
        lingtai_dream::encode::content_hash16(content)
    );
    for m in &mems {
        assert_eq!(m.sources, vec![expect_source.clone()]);
        assert_eq!(m.confidence, 0.5);
    }
    assert!(mems.iter().any(|m| m.body.contains("pnpm")));
    assert!(mems.iter().any(|m| m.body.contains("锁冲突")));

    // 水位推进到最后一条 transcript id
    assert_eq!(watermark(&lt).await.as_deref(), Some(t.id.as_str()));

    // 审计事件落库（actor="dream"，报告字段可查）
    let events = lt.store.list_recent_events(5).await.unwrap();
    assert!(
        events
            .iter()
            .any(|(_, kind, actor, _)| kind == "dream.encode" && actor == "dream")
    );

    // 请求形状：system=ENCODE_SYSTEM_PROMPT（逐字），user=content 原文
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(ENCODE_SYSTEM_PROMPT)
    );
    assert!(
        ENCODE_SYSTEM_PROMPT.contains("记忆编码器"),
        "prompt 常量应在位"
    );
    assert_eq!(
        body["messages"][1]["content"].as_str(),
        Some(r#"[{"role":"user","content":"定下来用 pnpm"}]"#)
    );

    // 再跑一轮：水位之后无新 transcript → scanned=0（无 LLM 调用）
    let (_server2, chat2) = chat_returning("[]").await;
    let rep2 = encode_pass(Arc::clone(&lt), &chat2, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep2.transcripts_scanned, 0);
    assert_eq!(rep2.memories_created, 0);
}

#[tokio::test]
async fn encode_is_idempotent_by_transcript_source() {
    // R-M2-3：同 transcript（重置水位模拟重跑）→ skipped_dup，不新建
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "会话内容：敲定部署用 systemd").await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"部署方式","body":"服务用 systemd 托管。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.memories_created, 1);

    // 重置水位 → 同 transcript 重扫：dup 判重生效
    lt.store
        .set_dream_state("encode_watermark", "0")
        .await
        .unwrap();
    let (_s2, chat2) = chat_returning(
        r#"[{"title":"部署方式","body":"服务用 systemd 托管。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;
    let rep2 = encode_pass(Arc::clone(&lt), &chat2, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(
        rep2,
        EncodeReport {
            transcripts_scanned: 1,
            memories_created: 0,
            skipped_parse_fail: 0,
            skipped_llm_error: 0,
            skipped_dup: 1,
            redacted: 0,
        }
    );
    let n = lt
        .store
        .list_memories(None, None, None, u32::MAX, 0)
        .await
        .unwrap()
        .len();
    assert_eq!(n, 1, "重跑不得新建重复条目");
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "dup 也推进水位"
    );
}

#[tokio::test]
async fn bad_json_counts_parse_fail_and_advances() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "内容").await;

    let (_s, chat) = chat_returning("这不是 JSON 数组（坏输出演示）").await;
    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.transcripts_scanned, 1);
    assert_eq!(rep.skipped_parse_fail, 1);
    assert_eq!(rep.memories_created, 0);
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "坏 JSON 也推进水位（不重试坏条）"
    );
    assert!(
        lt.store
            .list_memories(None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn llm_5xx_advances_but_unreachable_aborts_round() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "第一条内容").await;

    // HTTP 5xx：该条失败（skipped_llm_error），水位仍推进
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .expect(1)
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.skipped_llm_error, 1);
    assert_eq!(rep.memories_created, 0);
    assert_eq!(watermark(&lt).await.as_deref(), Some(t.id.as_str()));

    // 第二条：ChatClient 整轮不可达（连接被拒）→ Err 且水位不动
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 时间戳递增
    let t2 = upsert(&lt, "s-2", "第二条内容").await;
    let dead = dead_chat();
    let err = encode_pass(Arc::clone(&lt), &dead, "hjx", 20, false)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains(&t2.id),
        "整轮失败错误应携带中断处的 transcript id：{err:#}"
    );
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "不可达整轮失败：水位不得推进，下轮重试"
    );
}

#[tokio::test]
async fn fenced_llm_json_is_ingested_not_dropped() {
    // vLLM/本地模型常把有效 JSON 包在 markdown 围栏里：必须正常入库，
    // 而不是 skipped_parse_fail 且水位推进（= 该 transcript 编码永久丢失）
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "会话内容").await;

    let (_s, chat) = chat_returning(
        "```json\n[\n  {\"title\":\"围栏输出\",\"body\":\"模型把 JSON 包在围栏里，也要能入库。\",\"tags\":[\"工程\"],\"type\":\"episodic\"}\n]\n```",
    )
    .await;
    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.skipped_parse_fail, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert!(mems[0].body.contains("围栏里"));
    assert_eq!(mems[0].title.as_deref(), Some("围栏输出"));
    assert_eq!(watermark(&lt).await.as_deref(), Some(t.id.as_str()));
}

#[tokio::test]
async fn chitchat_wrapped_llm_json_is_ingested_not_dropped() {
    // T4-M1 递延：围栏前后夹闲聊文本（"好的，以下是……/希望有帮助"）——
    // 首 [ 到末 ] 切片提取后仍入库，而不是 skipped_parse_fail + 水位推进
    //（= 该 transcript 编码永久丢失）
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "会话内容").await;

    let (_s, chat) = chat_returning(
        "好的，以下是提炼出的记忆：\n```json\n[{\"title\":\"闲聊包裹\",\"body\":\"JSON 前后有闲聊文本也要能入库。\",\"tags\":[\"工程\"],\"type\":\"episodic\"}]\n```\n希望对你有帮助。",
    )
    .await;
    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.skipped_parse_fail, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0].title.as_deref(), Some("闲聊包裹"));
    assert_eq!(watermark(&lt).await.as_deref(), Some(t.id.as_str()));
}

#[tokio::test]
async fn long_content_truncated_to_24k_chars_in_request() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = "字".repeat(30_000);
    upsert(&lt, "s-1", &content).await;

    let (server, chat) = chat_returning("[]").await;
    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.transcripts_scanned, 1);

    let reqs = server.received_requests().await.expect("captured requests");
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert_eq!(
        user.chars().count(),
        24_000,
        "user 输入应截断到 24_000 chars"
    );
    assert!(user.chars().all(|c| c == '字'));
}

// ---- M2-9：encode_pass 每条 add 后 spawn 嵌入（批处理不串行等嵌入） ----

use lingtai_core::llm::EmbedCfg;
use lingtai_core::vector::Embedder;

#[tokio::test]
async fn encode_spawns_embedding_for_created_memories() {
    let dir = tempfile::tempdir().unwrap();
    // dims=2：嵌入 mock 为 2 维（R-M3-6：vec0 表维度 open 时固定）
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    upsert(
        &lt,
        "s-1",
        r#"[{"role":"user","content":"定下来部署用 systemd"}]"#,
    )
    .await;

    let (_cs, chat) = chat_returning(
        r#"[{"title":"部署方式","body":"服务用 systemd 托管，开机自启。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;

    // 假 embeddings：任意单条输入 → 单条二维向量（spawn 的嵌入任务逐条调用）
    let eserver = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .mount(&eserver)
        .await;
    lt.set_embedder(Some(
        Embedder::new(&EmbedCfg {
            base_url: eserver.uri(),
            model: "test-embed-model".into(),
            api_key: None,
            dims: None,
        })
        .unwrap(),
    ));

    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.memories_created, 1);

    // spawn 是 fire-and-forget：轮询等待向量落库（deadline 5s，避免 flaky）
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if lt.store.get_all_vectors().await.unwrap().len() == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "spawn 的嵌入任务未在期限内落库"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---- M14（spec §12.10-3）：encode 判重内容寻址化 + 会话哈希水位 ----

use lingtai_dream::encode::{content_hash16, encode_session_key};

/// 编码成功后 dream_state `enc:t:<machine>:<session_id>` 落内容哈希；
/// 同会话重捕获同内容（Unchanged，行 id 已换）→ 重扫时同哈希整条 NOOP：
/// skipped_dup 计数、零新建、**零 LLM 调用**。
#[tokio::test]
async fn encode_same_content_hash_skips_recaptured_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = "会话内容：敲定部署用 systemd";
    upsert(&lt, "s-1", content).await;

    let (server, chat) = chat_returning(
        r#"[{"title":"部署方式","body":"服务用 systemd 托管。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep.memories_created, 1);

    // 哈希水位在位：enc:t:<machine>:<session> → 该内容 hash16
    let key = encode_session_key("mac-1", "s-1");
    assert_eq!(
        lt.store.get_dream_state(&key).await.unwrap().as_deref(),
        Some(content_hash16(content).as_str()),
        "编码成功推进会话哈希水位"
    );

    // 重捕获同内容（upsert 换新行 id）+ 重置行水位强制重扫 → 同哈希跳过
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 递增
    upsert(&lt, "s-1", content).await;
    lt.store
        .set_dream_state("encode_watermark", "0")
        .await
        .unwrap();
    let rep2 = encode_pass(Arc::clone(&lt), &chat, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep2.transcripts_scanned, 1);
    assert_eq!(rep2.skipped_dup, 1, "同哈希水位 → skipped_dup 同类计数");
    assert_eq!(rep2.memories_created, 0);
    assert_eq!(
        server.received_requests().await.expect("captured").len(),
        1,
        "重捕获同内容不得再触 LLM（全链路 NOOP）"
    );
    let n = lt
        .store
        .list_memories(None, None, None, u32::MAX, 0)
        .await
        .unwrap()
        .len();
    assert_eq!(n, 1, "同内容重报不得新建重复条目");
}

/// Rewrite（新内容）→ 新哈希编码出新 source 条目，与旧条目并存（旧条目
/// 的软失效是 capture 联动的职责，不在 encode pass 内）；会话哈希水位
/// 推进为新内容哈希。
#[tokio::test]
async fn encode_rewrite_new_hash_creates_new_source_coexists() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let old_content = "会话内容：旧分支结论甲";
    let new_content = "会话内容：新分支结论乙（回退后重写）";
    upsert(&lt, "s-1", old_content).await;

    let (_s1, chat1) = chat_returning(
        r#"[{"title":"旧结论","body":"旧分支的结论。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep1 = encode_pass(Arc::clone(&lt), &chat1, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep1.memories_created, 1);

    // Rewrite：同会话换非前缀内容 → 重捕获
    std::thread::sleep(Duration::from_millis(2));
    upsert(&lt, "s-1", new_content).await;
    let (_s2, chat2) = chat_returning(
        r#"[{"title":"新结论","body":"新分支的结论。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep2 = encode_pass(Arc::clone(&lt), &chat2, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(
        rep2.memories_created, 1,
        "新哈希 → 重编码（联动失效归 capture）"
    );

    // 新旧 source 并存（各自内容寻址），水位推进为新哈希
    let mems = lt
        .store
        .list_memories(None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    let sources: Vec<String> = mems.iter().map(|m| m.sources[0].clone()).collect();
    assert_eq!(
        sources,
        vec![
            format!("lt:t:mac-1:s-1:{}", content_hash16(new_content)),
            format!("lt:t:mac-1:s-1:{}", content_hash16(old_content)),
        ],
        "新旧 source 并存（list 序 modified_at DESC：新者在前）"
    );
    let key = encode_session_key("mac-1", "s-1");
    assert_eq!(
        lt.store.get_dream_state(&key).await.unwrap().as_deref(),
        Some(content_hash16(new_content).as_str()),
        "水位推进为最近已编码内容哈希"
    );
}

/// Growth（续写，恰含前缀）→ 哈希变 → 照常重编码，与旧条目并存（现状
/// 语义保留，收敛交给既有 merge pass——R-M14-1）。
#[tokio::test]
async fn encode_growth_reencodes_and_coexists() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let base = "会话前半：敲定方案甲";
    upsert(&lt, "s-1", base).await;
    let (_s1, chat1) = chat_returning(
        r#"[{"title":"前半结论","body":"方案甲的结论。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    assert_eq!(
        encode_pass(Arc::clone(&lt), &chat1, "hjx", 20, false)
            .await
            .unwrap()
            .memories_created,
        1
    );

    // Growth：new.starts_with(old)
    std::thread::sleep(Duration::from_millis(2));
    let grown = format!("{base}；会话后半：补充约束乙");
    upsert(&lt, "s-1", &grown).await;
    let (_s2, chat2) = chat_returning(
        r#"[{"title":"全量结论","body":"全量会话的结论。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep2 = encode_pass(Arc::clone(&lt), &chat2, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(
        rep2.memories_created, 1,
        "Growth 后哈希变 → 重编码（merge 兜底）"
    );
    assert_eq!(rep2.skipped_dup, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 2, "增长前后条目并存");
}

/// 哈希水位缺失而同 source 记忆在场（存量/被清状态）：memories_by_source
/// 判重（双保险）兜住跳过，并回补哈希水位。
#[tokio::test]
async fn encode_dup_fallback_backfills_session_hash_state() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = "会话内容：双保险判重";
    upsert(&lt, "s-1", content).await;
    let (_s1, chat1) =
        chat_returning(r#"[{"title":"判重","body":"双保险。","tags":["工程"],"type":"episodic"}]"#)
            .await;
    encode_pass(Arc::clone(&lt), &chat1, "hjx", 20, false)
        .await
        .unwrap();

    // 清掉哈希水位（模拟状态缺失/被清），重置行水位强制重扫：
    // 同 source 记忆在场 → 仍跳过，且水位被回补
    let key = encode_session_key("mac-1", "s-1");
    lt.store.set_dream_state(&key, "").await.unwrap();
    lt.store
        .set_dream_state("encode_watermark", "0")
        .await
        .unwrap();
    let rep2 = encode_pass(Arc::clone(&lt), &chat1, "hjx", 20, false)
        .await
        .unwrap();
    assert_eq!(rep2.skipped_dup, 1, "双保险：memories_by_source 命中");
    assert_eq!(rep2.memories_created, 0);
    assert_eq!(
        lt.store.get_dream_state(&key).await.unwrap().as_deref(),
        Some(content_hash16(content).as_str()),
        "命中双保险时回补哈希水位"
    );
}
