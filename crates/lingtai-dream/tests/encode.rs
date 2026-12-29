//! 编码级（encode_pass）行为测试（brief M2-4 六场景）：wiremock 假 chat 与
//! tempdir 库，覆盖正常提炼/水位推进、R-M2-3 幂等判重、坏 JSON、
//! LLM 5xx 单条推进 vs 整轮不可达不推进、24k 截断与 prompt 常量锁定。

use std::sync::Arc;
use std::time::Duration;

use lingtai_dream::encode::{
    ENCODE_PROSPECTIVE_ADDENDUM, ENCODE_REDACT_AWARE_ADDENDUM, ENCODE_REDACT_NOTE,
    ENCODE_SYSTEM_PROMPT,
};
use lingtai_dream::{EncodeReport, encode_pass};
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewTranscript};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 假 chat 的单条响应体（200 + assistant content）。
fn chat_body(assistant_content: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"role": "assistant", "content": assistant_content}}]
    }))
}

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
/// 不设 expect 次数：dup/空批轮次不会触达 LLM，drop 校验不得因此报错。
async fn chat_returning(assistant_content: &str) -> (MockServer, ChatClient) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(chat_body(assistant_content))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    (server, chat)
}

/// 序列假 chat（M38）：首个请求回 `first`，其后恒回 `rest`——wiremock
/// （0.6）按挂载序匹配（同 priority 稳定排序），`up_to_n_times(1)` 的
/// 首 mock 命中一次后达匹配上限不再命中（`expect` 只管 drop 校验，不
/// 限匹配），后续请求落到次 mock。parse-fail 单次重试的首坏/次好形态
/// 复刻用。
async fn chat_first_then(
    first: ResponseTemplate,
    rest: ResponseTemplate,
) -> (MockServer, ChatClient) {
    let (server, chat) = chat_sequence(vec![first]).await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(rest)
        .mount(&server)
        .await;
    (server, chat)
}

/// 按序假 chat：前 `responses.len()` 个请求按挂载序逐条应答，之后的请求
/// 无人应答。encode 的调用序 = 提炼 → 写入时校验（每条记忆一次）→
/// 横向对账（每条记忆至多一次），同客户端下按此序排响应。
async fn chat_sequence(responses: Vec<ResponseTemplate>) -> (MockServer, ChatClient) {
    let server = MockServer::start().await;
    for r in responses {
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(r)
            .up_to_n_times(1)
            .mount(&server)
            .await;
    }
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
) -> lingtai_types::model::TranscriptRecord {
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

async fn watermark(lt: &Lingtai) -> Option<String> {
    lt.store.get_dream_state("enc:o:default").await.unwrap()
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

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        rep,
        EncodeReport {
            transcripts_scanned: 1,
            memories_created: 2,
            skipped_parse_fail: 0,
            parse_retried: 0,
            skipped_llm_error: 0,
            skipped_dup: 0,
            redacted: 0,
            trigger_dropped: 0,
            on_write_checked: 0,
            on_write_superseded: 0,
            on_write_flagged: 0,
            on_write_errors: 0,
            check_checked: 0,
            check_corrected: 0,
            check_pending: 0,
            check_errors: 0,
            skipped_bad_item: 0,
            add_failed: 0,
            fail_capped: 0,
            skipped_dup_item: 0,
        }
    );

    // 记忆：episodic / scope=personal:<default_user> / sources 内容寻址
    // （M14，spec §12.10-3：lt:t:<machine>:<session_id>:<hash16>，与行 id/at 无关）
    // M30: 政策——encode 产出直接 active（spec §B1），不再落 pending 人审
    // R-M44-E2：LLM 输出无 project 而 transcript 行 project 列（upsert
    // helper 固定 "lingtai"）在场 → 目录名 fallback 落三段子 scope
    let mems = lt
        .store
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::Episodic)),
            Some(&MemoryStatus::Active),
            Some(&["personal:default:lingtai".to_string()][..]),
            None,
            None,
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
        events.iter().any(
            |(_, kind, actor, _)| kind == lingtai_dream::EVENT_DREAM_ENCODE && actor == "dream"
        )
    );

    // 请求形状：system = 基础常量逐字在前（M96 T6 起恒追加增补段 + 今日锚
    // ——完整形状由 encode_system_prompt_carries_addendum_and_today_anchor
    // 专测锁定），user = content 原文
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .is_some_and(|s| s.starts_with(ENCODE_SYSTEM_PROMPT)),
        "基础常量逐字在前（本体不动）"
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
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat2,
        &chat2,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep2.transcripts_scanned, 0);
    assert_eq!(rep2.memories_created, 0);
}

/// encode 产物带业务发生时间 = 会话段的事件时间，不是写入时刻：事件时间
/// 落在过去时 occurred_at 早于 created_at；摘要行的 source 仍是会话指针。
#[tokio::test]
async fn encode_products_carry_session_event_time() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let at = "2024-03-12T01:00:00.000000000Z";
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: "s-occurred".into(),
                agent: "claude-code".into(),
                content: r#"[{"role":"user","content":"去年三月我们上线了网关限流"}]"#.into(),
                untrusted: false,
            },
            Some(at),
        )
        .await
        .unwrap();

    let (_server, chat) = chat_returning(
        r#"[{"title":"网关限流上线","body":"上线了网关限流，突发上限是常规的两倍。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0].occurred_at, at, "发生时间 = 会话段事件时间");
    assert!(
        mems[0].occurred_at < mems[0].created_at,
        "事件时间（{at}）早于写入时刻（{}）",
        mems[0].created_at
    );
    assert!(
        mems[0].sources[0].starts_with("lt:t:mac-1:s-occurred:"),
        "source 仍是会话指针：{:?}",
        mems[0].sources
    );
}

/// M91（R-M91-13 配套）：encode_prompt 覆盖生效面——配置值（trim 后）
/// 逐字到达 LLM 的 system 位**基础段**；**空白串按缺省处理**（回落生产
/// 常量 [`ENCODE_SYSTEM_PROMPT`]，缺省铁则的防呆边）。M96（T6）起覆盖的
/// 只是基础段——增补段与今日锚恒追加（锚/增补不随覆盖消失）。缺省 None
/// 的基础段零漂移由 `encode_creates_episodic_memories_and_advances_
/// watermark` 的请求形状断言承载。user 位（transcript content）不随
/// prompt 覆盖变化。
#[tokio::test]
async fn encode_custom_system_prompt_reaches_llm() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = r#"[{"role":"user","content":"Mel 参加了心理健康慈善跑"}]"#;
    upsert(&lt, "s-p1", content).await;

    let custom = "你是个人事实提炼器（域适配口径）。输出仅一个 JSON 数组。";
    let (server, chat) = chat_returning(
        r#"[{"title":"慈善跑","body":"Mel 参加过心理健康慈善跑。","tags":["生活"],"type":"user"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        Some(custom),
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    // M96 T6：覆盖的只是基础段——增补段与今日锚恒追加
    let sys = body["messages"][0]["content"].as_str().unwrap();
    assert!(
        sys.starts_with(custom),
        "配置的 encode_prompt 逐字到达 system 位基础段（含 trim）：{sys}"
    );
    assert!(
        sys.contains(ENCODE_PROSPECTIVE_ADDENDUM) && sys.contains("今天是 "),
        "覆盖时增补段与今日锚恒在（不随覆盖消失）：{sys}"
    );
    assert_eq!(
        body["messages"][1]["content"].as_str(),
        Some(content),
        "user 位不受 prompt 覆盖影响"
    );

    // 空白串（trim 后空）→ 回落生产常量：选择点防呆边（锚恒在）
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 时间戳递增（新行 id）
    upsert(&lt, "s-p2", r#"[{"role":"user","content":"第二条内容"}]"#).await;
    let (_s2, chat2) = chat_returning("[]").await;
    encode_pass(
        Arc::clone(&lt),
        &chat2,
        &chat2,
        "default",
        20,
        false,
        false,
        Some("   "),
    )
    .await
    .unwrap();
    let reqs2 = _s2.received_requests().await.expect("captured requests");
    assert_eq!(reqs2.len(), 1);
    let body2: serde_json::Value = reqs2[0].body_json().expect("json body");
    let sys2 = body2["messages"][0]["content"].as_str().unwrap();
    assert!(
        sys2.starts_with(ENCODE_SYSTEM_PROMPT) && sys2.contains("今天是 "),
        "空白串按缺省处理——回落生产常量 + 锚恒在（零漂移防呆边）"
    );
}

/// M39（纯 AI 流水线 T3 入口）：encode 直产 user/feedback 型——wiremock
/// 回带 `type` 的数组 → 各型落库（M30 Active 批准通道不变，R-M39-4）；
/// 非法 type（乱串）保守落 episodic。按 type 过滤直查 memories 表即
/// T2 readout 的产出分布查询路径。
#[tokio::test]
async fn encode_emits_user_and_feedback_types() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(
        &lt,
        "s-type",
        r#"[{"role":"user","content":"以后都用 pnpm；周报精简点"}]"#,
    )
    .await;

    let (_server, chat) = chat_returning(
        r#"[
        {"title":"偏好 pnpm","body":"用户表达偏好：本仓库统一用 pnpm。","tags":["偏好"],"type":"user"},
        {"title":"周报精简","body":"用户反馈周报太长，要精简。","tags":["反馈"],"type":"feedback"},
        {"title":"锁冲突坑","body":"tantivy 索引被旧实例占用时 open 报锁冲突。","tags":["检索"],"type":"乱串"}
    ]"#,
    )
    .await;

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 3);

    // 落库核验（type 过滤直查）：user/feedback 各一条 active，乱串落 episodic
    // R-M44-E2：LLM 输出无 project → 目录名 fallback 三段子 scope
    let users = lt
        .store
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::User)),
            Some(&MemoryStatus::Active),
            Some(&["personal:default:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(users.len(), 1, "user 型一条");
    assert!(users[0].body.contains("pnpm"));

    let feedback = lt
        .store
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::Feedback)),
            Some(&MemoryStatus::Active),
            Some(&["personal:default:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(feedback.len(), 1, "feedback 型一条");
    assert!(feedback[0].body.contains("周报"));

    let episodic = lt
        .store
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::Episodic)),
            Some(&MemoryStatus::Active),
            Some(&["personal:default:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(episodic.len(), 1, "非法 type（乱串）保守落 episodic 一条");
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
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);

    // 重置水位 → 同 transcript 重扫：dup 判重生效
    lt.store
        .set_dream_state("enc:o:default", "0")
        .await
        .unwrap();
    let (_s2, chat2) = chat_returning(
        r#"[{"title":"部署方式","body":"服务用 systemd 托管。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat2,
        &chat2,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        rep2,
        EncodeReport {
            transcripts_scanned: 1,
            memories_created: 0,
            skipped_parse_fail: 0,
            parse_retried: 0,
            skipped_llm_error: 0,
            skipped_dup: 1,
            redacted: 0,
            trigger_dropped: 0,
            on_write_checked: 0,
            on_write_superseded: 0,
            on_write_flagged: 0,
            on_write_errors: 0,
            check_checked: 0,
            check_corrected: 0,
            check_pending: 0,
            check_errors: 0,
            skipped_bad_item: 0,
            add_failed: 0,
            fail_capped: 0,
            skipped_dup_item: 0,
        }
    );
    let n = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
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
async fn bad_json_counts_parse_fail_and_holds_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "内容").await;

    let (_s, chat) = chat_returning("这不是 JSON 数组（坏输出演示）").await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.transcripts_scanned, 1);
    assert_eq!(rep.skipped_parse_fail, 1);
    assert_eq!(rep.memories_created, 0);
    assert_eq!(
        watermark(&lt).await,
        None,
        "parse 失败不推水位（fail 计数 +1 下轮重试；3 次封顶放弃）"
    );
    assert_eq!(
        fail_count(&lt, &t.id).await.as_deref(),
        Some("1"),
        "fail 计数落键"
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty()
    );
}

/// tracing 缓冲 writer（merge/upgrade 测试同款手法）：线程局部默认
/// subscriber + `#[tokio::test]` 单线程 runtime，poll 与断言同线程，
/// await 期间的 warn 事件照进缓冲。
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

/// M37 T3：parse-fail warn 追加 raw_head（输出体前 200 chars，UTF-8
/// 边界安全截断）——M35 v4 自举的 10% parse fail 无输出体可查，形态
/// 漂移细节无从确证；此观测面为 R-M37-1 容错键名扩展收集实证样本。
/// 250 字坏输出：前 200 字（甲）入日志、第 201 字起（乙）不入。
#[tokio::test]
async fn parse_fail_warn_carries_raw_head() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", "内容").await;

    // 坏输出：纯文本无 JSON 定界符 → parse fail。前 200 字「甲」+
    // 尾 50 字「乙」——head 界内/界外标记字（error 链 Display 不含
    // 原文，两标记字只能来自 raw_head 本身）
    let bad = format!("{}{}", "甲".repeat(200), "乙".repeat(50));
    let (_s, chat) = chat_returning(&bad).await;

    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    drop(_guard);
    assert_eq!(rep.skipped_parse_fail, 1);

    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("raw_head"),
        "parse-fail warn 应带 raw_head：{log}"
    );
    assert!(log.contains("甲"), "raw_head 应含前 200 字界内标记：{log}");
    assert!(!log.contains("乙"), "raw_head 不得越过 200 字界：{log}");
}

/// M37 T3 硬门：成功路径日志零变化——raw_head 只属于 parse-fail 分支，
/// 成功编码轮的日志不得出现该字段。
#[tokio::test]
async fn success_path_logs_no_raw_head() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", r#"[{"role":"user","content":"定下来用 pnpm"}]"#).await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"选型敲定 pnpm","body":"本仓库统一用 pnpm 管理依赖。","tags":["工程"]}]"#,
    )
    .await;

    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    drop(_guard);
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.skipped_parse_fail, 0);

    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        !log.contains("raw_head"),
        "成功路径日志零变化（无 raw_head）：{log}"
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
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.skipped_llm_error, 1);
    assert_eq!(rep.memories_created, 0);
    assert_eq!(watermark(&lt).await.as_deref(), Some(t.id.as_str()));

    // 第二条：ChatClient 整轮不可达（连接被拒）→ Err 且水位不动
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 时间戳递增
    let t2 = upsert(&lt, "s-2", "第二条内容").await;
    let dead = dead_chat();
    let err = encode_pass(
        Arc::clone(&lt),
        &dead,
        &dead,
        "default",
        20,
        false,
        false,
        None,
    )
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
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.skipped_parse_fail, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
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
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.skipped_parse_fail, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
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
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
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

use lingtai_llm::EmbedCfg;
use lingtai_search::vector::Embedder;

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
            query_prefix: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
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
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);

    // 哈希水位在位：enc:t:<machine>:<session> → 该内容 hash16
    let key = encode_session_key("default", "mac-1", "s-1");
    assert_eq!(
        lt.store.get_dream_state(&key).await.unwrap().as_deref(),
        Some(content_hash16(content).as_str()),
        "编码成功推进会话哈希水位"
    );

    // 重捕获同内容（upsert 换新行 id）+ 重置行水位强制重扫 → 同哈希跳过
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 递增
    upsert(&lt, "s-1", content).await;
    lt.store
        .set_dream_state("enc:o:default", "0")
        .await
        .unwrap();
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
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
        .list_memories(None, None, None, None, None, u32::MAX, 0)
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
    let rep1 = encode_pass(
        Arc::clone(&lt),
        &chat1,
        &chat1,
        "default",
        20,
        false,
        false,
        None,
    )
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
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat2,
        &chat2,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        rep2.memories_created, 1,
        "新哈希 → 重编码（联动失效归 capture）"
    );

    // 新旧 source 并存（各自内容寻址），水位推进为新哈希
    let mems = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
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
    let key = encode_session_key("default", "mac-1", "s-1");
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
        encode_pass(
            Arc::clone(&lt),
            &chat1,
            &chat1,
            "default",
            20,
            false,
            false,
            None
        )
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
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat2,
        &chat2,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        rep2.memories_created, 1,
        "Growth 后哈希变 → 重编码（merge 兜底）"
    );
    assert_eq!(rep2.skipped_dup, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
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
    encode_pass(
        Arc::clone(&lt),
        &chat1,
        &chat1,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();

    // 清掉哈希水位（模拟状态缺失/被清），重置行水位强制重扫：
    // 同 source 记忆在场 → 仍跳过，且水位被回补
    let key = encode_session_key("default", "mac-1", "s-1");
    lt.store.set_dream_state(&key, "").await.unwrap();
    lt.store
        .set_dream_state("enc:o:default", "0")
        .await
        .unwrap();
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat1,
        &chat1,
        "default",
        20,
        false,
        false,
        None,
    )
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

// ---- M18（spec §12.14，Task 3）：逐 owner 编码 + 水位命名空间 ----

use lingtai_dream::encode::owner_watermark_key;

/// 指定 owner 的 transcript 落库（既有 helper 固定 default，此处参数化）。
async fn upsert_owner(
    lt: &Lingtai,
    owner: &str,
    session: &str,
    content: &str,
) -> lingtai_types::model::TranscriptRecord {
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
}

/// 直查 events 表的 dream.encode payload（按 id 升序；list_recent_events
/// 不回 payload，latest_event_payloads 只回最新一条——逐 owner 事件断言
/// 需要全集）。只读连接，WAL 允许与 Lingtai 实例并发读。
fn dream_encode_payloads(data_dir: &std::path::Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT payload FROM events WHERE kind = 'dream.encode' ORDER BY id ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .map(|p| serde_json::from_str(&p).unwrap())
        .collect()
}

/// （R-M18-3/R-M18-4 核心）双 owner 各一 session：单轮 encode 各落各的
/// personal 库（不再全进 default 用户的库）、行水位与会话哈希水位均按
/// `enc:o:<owner>` 命名空间互不串、逐 owner 各落一条带 owner 的
/// dream.encode 事件。
#[tokio::test]
async fn dual_owner_encode_lands_in_own_scope_with_namespaced_watermarks() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let alice_content = "alice 会话：敲定用 pnpm";
    let bob_content = "bob 会话：敲定用 uv";
    let a = upsert_owner(&lt, "alice", "s-a", alice_content).await;
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 时间戳递增
    let b = upsert_owner(&lt, "bob", "s-b", bob_content).await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"选型","body":"统一包管理器的决策。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.transcripts_scanned, 2, "聚合报告：两 owner 各一条");
    assert_eq!(rep.memories_created, 2);

    // 各落各的 personal 库（R-M44-E2：LLM 输出无 project → 目录名 fallback
    // 落三段子 scope，upsert_owner 的 project 列固定 "lingtai"）
    let alice_mems = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:alice:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(
        alice_mems.len(),
        1,
        "alice 的会话派生记忆落 personal:alice:lingtai"
    );
    assert_eq!(
        alice_mems[0].sources,
        vec![format!("lt:t:mac-1:s-a:{}", content_hash16(alice_content))]
    );
    assert_eq!(
        lt.store
            .list_memories(
                None,
                None,
                Some(&["personal:bob:lingtai".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .len(),
        1,
        "bob 的会话派生记忆落 personal:bob:lingtai"
    );
    assert!(
        lt.store
            .list_memories(
                None,
                None,
                Some(&["personal:default".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .is_empty(),
        "default 用户库不得收编他人会话（M18 核心修复）"
    );

    // 行水位命名空间互不串：各推到本人最大行 id
    assert_eq!(
        lt.store
            .get_dream_state(&owner_watermark_key("alice"))
            .await
            .unwrap()
            .as_deref(),
        Some(a.id.as_str())
    );
    assert_eq!(
        lt.store
            .get_dream_state(&owner_watermark_key("bob"))
            .await
            .unwrap()
            .as_deref(),
        Some(b.id.as_str())
    );
    assert!(
        lt.store
            .get_dream_state("encode_watermark")
            .await
            .unwrap()
            .is_none(),
        "旧全局水位键不再被写"
    );

    // 会话哈希水位同样按 owner 命名空间；旧全局会话键不再写
    assert_eq!(
        lt.store
            .get_dream_state(&encode_session_key("alice", "mac-1", "s-a"))
            .await
            .unwrap()
            .as_deref(),
        Some(content_hash16(alice_content).as_str())
    );
    assert!(
        lt.store
            .get_dream_state("enc:t:mac-1:s-a")
            .await
            .unwrap()
            .is_none(),
        "pre-M18 全局会话哈希键不再被写"
    );

    // 逐 owner 一条 dream.encode 事件，payload 带 owner 维度（additive 键）
    let mut payloads = dream_encode_payloads(dir.path());
    payloads.sort_by_key(|p| p["owner"].as_str().unwrap_or_default().to_string());
    assert_eq!(
        payloads
            .iter()
            .map(|p| p["owner"].as_str())
            .collect::<Vec<_>>(),
        vec![Some("alice"), Some("bob")],
        "逐 owner 一条事件，payload 带 owner"
    );
    assert_eq!(payloads[0]["transcripts_scanned"], 1);
    assert_eq!(payloads[0]["memories_created"], 1);
}

/// （M18 终审 Minor 1）判重命中的 scope 过滤：同 (machine, session) 两
/// owner 字节相同内容 → content 寻址 source 逐字节相同——判重若不过滤
/// 到本人库，字典序后处理的 owner 会被先处理 owner 的既有命中误判
/// `skipped_dup` 拿不到记忆（v10 唯一索引 (owner, machine, session_id)
/// 允许跨 owner 同会话行共存）。过滤到 `scope_of_owner(owner, …)` 库内
/// 后两 owner 各得各的记忆。
#[tokio::test]
async fn dup_check_filters_to_owner_scope_cross_tenant_same_session() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = r#"[{"role":"user","content":"同机同会话同内容"}]"#;
    upsert_owner(&lt, "alice", "s-shared", content).await;
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 时间戳递增
    upsert_owner(&lt, "bob", "s-shared", content).await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"共享会话","body":"两位 owner 的同文会话各自编码。","type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.transcripts_scanned, 2, "两位 owner 各扫本人一条");
    assert_eq!(rep.memories_created, 2, "跨租户同 source 不误判 dup");
    assert_eq!(rep.skipped_dup, 0);

    // 同一 content 寻址 source（逐字节相同）各落各的 personal 库
    // （R-M44-E2：LLM 输出无 project → 目录名 fallback 三段子 scope）
    let expect_source = format!("lt:t:mac-1:s-shared:{}", content_hash16(content));
    for owner in ["alice", "bob"] {
        let mems = lt
            .store
            .list_memories(
                None,
                None,
                Some(std::slice::from_ref(&format!("personal:{owner}:lingtai"))),
                None,
                None,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(mems.len(), 1, "{owner} 库各得一条本人派生记忆");
        assert_eq!(mems[0].sources, vec![expect_source.clone()]);
    }
}

/// （R-M18-3 水位推进铁则）混 owner 扫描窗：owner 的水位只推进本人已处理
/// 的最大行 id——窗内更高的跨 owner 行不得推高本人水位。
#[tokio::test]
async fn mixed_window_advances_watermark_to_own_max_row_only() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let a1 = upsert_owner(&lt, "alice", "s-a1", "alice 会话一").await;
    std::thread::sleep(Duration::from_millis(2));
    let b1 = upsert_owner(&lt, "bob", "s-b1", "bob 会话一").await;

    // batch=2：两个 owner 的扫描窗同为 [a1, b1]（按 id 升序混两 owner）——
    // alice 只处理 a1，水位只推到 a1（b1 > a1 是 bob 的行，不得推高 alice）
    let (_s, chat) = chat_returning(r#"[{"body":"包管理器决策记录。","type":"episodic"}]"#).await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        2,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.transcripts_scanned, 2, "两 owner 各处理本人一条");
    assert_eq!(rep.memories_created, 2);
    assert_eq!(
        lt.store
            .get_dream_state(&owner_watermark_key("alice"))
            .await
            .unwrap()
            .as_deref(),
        Some(a1.id.as_str()),
        "混窗内更高的跨 owner 行（b1）不得推高 alice 水位"
    );
    assert_eq!(
        lt.store
            .get_dream_state(&owner_watermark_key("bob"))
            .await
            .unwrap()
            .as_deref(),
        Some(b1.id.as_str())
    );
}

/// （R-M18-3 防饥饿）低频 owner 的行落在高频 owner 的行墙之后：扫描窗被
/// 他人行占满时本人零行 → 游标推进到窗尾（窗内无本人行，不跳过任何本人
/// 行），数轮后本人行必被扫到——不得被行墙永久挡在窗外。
#[tokio::test]
async fn lagging_owner_eventually_processes_behind_foreign_row_wall() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let mut last = None;
    for (owner, session, content) in [
        ("alice", "s-a1", "alice 会话一"),
        ("alice", "s-a2", "alice 会话二"),
        ("bob", "s-b1", "bob 会话一"),
    ] {
        std::thread::sleep(Duration::from_millis(2)); // ULID 时间戳递增
        last = Some(upsert_owner(&lt, owner, session, content).await);
    }
    let _ = last;

    let (_s, chat) = chat_returning(r#"[{"body":"包管理器决策记录。","type":"episodic"}]"#).await;
    // batch=1：每轮每 owner 窗内只一行；5 轮后 alice 2 条 + bob 1 条全编码
    for _ in 0..5 {
        encode_pass(
            Arc::clone(&lt),
            &chat,
            &chat,
            "default",
            1,
            false,
            false,
            None,
        )
        .await
        .unwrap();
    }
    let alice_n = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:alice:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap()
        .len();
    let bob_n = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:bob:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap()
        .len();
    assert_eq!(
        (alice_n, bob_n),
        (2, 1),
        "低频 owner 不被高频 owner 的行墙饿死（空窗游标推进）\
         （R-M44-E2：目录名 fallback 三段子 scope）"
    );
}

/// （R-M18-4）default owner 的旧全局水位迁移读取：新键缺而旧键
/// `encode_watermark` 在 → 沿用旧值（旧键以内的行不重扫）并写新键；旧键
/// 留痕不动；旧全局会话哈希键不在的新会话照常编码并落新命名空间键。
#[tokio::test]
async fn legacy_watermark_migrates_for_default_owner() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t1 = upsert(&lt, "s-1", "旧内容：pre-M18 已编码").await;
    std::thread::sleep(Duration::from_millis(2));
    let t2 = upsert(&lt, "s-2", "新内容：待编码").await;
    // 存量状态：pre-M18 全局水位已推过 t1
    lt.store
        .set_dream_state("encode_watermark", &t1.id)
        .await
        .unwrap();

    let (server, chat) = chat_returning(r#"[{"body":"新会话的决策。","type":"episodic"}]"#).await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        rep.transcripts_scanned, 1,
        "旧水位迁移：t1 不重扫，只处理 t2"
    );
    assert_eq!(rep.memories_created, 1);
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "只有 t2 触达 LLM"
    );

    // 新键落位到本人命名空间；旧键留痕不动
    assert_eq!(
        lt.store
            .get_dream_state(&owner_watermark_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(t2.id.as_str())
    );
    assert_eq!(
        lt.store
            .get_dream_state("encode_watermark")
            .await
            .unwrap()
            .as_deref(),
        Some(t1.id.as_str()),
        "旧键不动（留痕无害）"
    );
    assert_eq!(
        lt.store
            .get_dream_state(&encode_session_key("default", "mac-1", "s-2"))
            .await
            .unwrap()
            .as_deref(),
        Some(content_hash16("新内容：待编码").as_str()),
        "新会话哈希落新命名空间键"
    );
    assert!(
        lt.store
            .get_dream_state("enc:t:mac-1:s-2")
            .await
            .unwrap()
            .is_none(),
        "旧全局会话键不再写"
    );
}

/// （R-M18-4）旧全局水位只对 default owner 迁移：其他 owner 无水位从头
/// 扫——旧键不得让他人行被跳过。
#[tokio::test]
async fn legacy_watermark_does_not_apply_to_non_default_owners() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let _a = upsert_owner(&lt, "alice", "s-a", "alice 会话").await;
    std::thread::sleep(Duration::from_millis(2));
    let b = upsert_owner(&lt, "bob", "s-b", "bob 会话").await;
    // 旧全局水位指向 bob 的行（若被误当 alice 水位，alice 行将被跳过）
    lt.store
        .set_dream_state("encode_watermark", &b.id)
        .await
        .unwrap();

    let (_s, chat) = chat_returning(r#"[{"body":"决策记录。","type":"episodic"}]"#).await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        rep.transcripts_scanned, 2,
        "非 default owner 不读旧水位，从头扫"
    );
    assert_eq!(rep.memories_created, 2);
    assert!(
        lt.store
            .get_dream_state(&owner_watermark_key("default"))
            .await
            .unwrap()
            .is_none(),
        "无 default 行的库不得凭空长出 default 水位"
    );
}

/// （R-M18-3 空转）无任何 transcripts 的库：全零报告、不触 LLM、不落
/// dream.encode 事件（空 owners 单次 warn 后空转——缺省铁则风格）。
#[tokio::test]
async fn no_owners_round_is_quiet_noop() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());

    let (server, chat) = chat_returning("[]").await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep, EncodeReport::default());
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(
        !lt.store
            .list_recent_events(5)
            .await
            .unwrap()
            .iter()
            .any(|(_, kind, _, _)| kind == lingtai_dream::EVENT_DREAM_ENCODE),
        "空 owners 空转轮不落事件"
    );
}

/// （防御）owner 为空串的畸形行（NewTranscript 无校验面，DB 直写/上游
/// 缺陷可能落）：不得毒化整轮——空串派生 scope `personal:` 过不了
/// NewMemory 校验，若无防御会让 lt.add 恒 Err、encode_pass 每轮失败。
/// 剔除后空转返回全零报告、不触 LLM。
#[tokio::test]
async fn empty_owner_rows_do_not_poison_round() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let _ = upsert_owner(&lt, "", "s-bad", "畸形空 owner 行").await;

    let (server, chat) = chat_returning("[]").await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        rep,
        EncodeReport::default(),
        "空 owner 行剔除后空转，不 Err"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ---- T3 评审 Important 1（R-M18-2）：default_user 映射保持未鉴权落点 ----

/// （R-M18-2 / T3 评审 Important 1）未鉴权部署的 encode 落点保持：owner=
/// "default" 的行编码落 `personal:<default_user>`（DreamCfg.default_user 是
/// 公开可配键，accept 环境实设 "accept"——改前行为不得漂移）；具名 owner
/// 仍各落各库不受该配置影响。水位键仍按**原始 owner** 命名空间（映射只
/// 作用于落库 scope）。
#[tokio::test]
async fn default_owner_lands_in_configured_default_user_scope() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let d = upsert(&lt, "s-d", "未鉴权会话：敲定用 pnpm").await;
    std::thread::sleep(Duration::from_millis(2));
    let b = upsert_owner(&lt, "bob", "s-b", "bob 会话：敲定用 uv").await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"选型","body":"统一包管理器的决策。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "accept",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 2);

    // owner=default 行 → personal:accept:lingtai（default_user 配置键，
    // 改前行为；R-M44-E2：LLM 输出无 project → 目录名 fallback 追加
    // transcripts 行 project 列段）
    let accept_n = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:accept:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap()
        .len();
    assert_eq!(
        accept_n, 1,
        "未鉴权行落 personal:<default_user>:<project>（改前行为 + M44②）"
    );
    assert!(
        lt.store
            .list_memories(
                None,
                None,
                Some(&["personal:default".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .is_empty(),
        "未鉴权行不得落 personal:default（default_user 已配置他值）"
    );
    // 具名 owner 不受 default_user 配置影响
    assert_eq!(
        lt.store
            .list_memories(
                None,
                None,
                Some(&["personal:bob:lingtai".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .len(),
        1
    );

    // 水位键仍按原始 owner 命名空间（enc:o:default / enc:o:bob）
    assert_eq!(
        lt.store
            .get_dream_state(&owner_watermark_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(d.id.as_str())
    );
    assert_eq!(
        lt.store
            .get_dream_state(&owner_watermark_key("bob"))
            .await
            .unwrap()
            .as_deref(),
        Some(b.id.as_str())
    );
}

// ---- M30（spec §B1）：encode 产出自动批准生效 + memories.approved 审计 ----

/// 直查 events 表的 memories.approved payload（M30；沿 [`dream_encode_payloads`]
/// 同款只读连接——list_recent_events 不回 payload，需要逐条 payload 断言）。
fn approved_payloads(data_dir: &std::path::Path) -> Vec<serde_json::Value> {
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

/// （M30，spec §B1）encode 落库即自动批准：新条 status=active，且逐条落
/// `memories.approved` 审计事件——kind/actor="dream"、payload 带
/// memory_id=<新条 ULID> / pipeline="encode" / reason="auto: encode"
/// （additive 区分人工批准）。事件失败不阻断 encode 主链（warn 容错，
/// sqlite 正常路径恒成功——失败分支由 warn 惯例保证，不另注入故障）。
#[tokio::test]
async fn encode_dream_output_auto_approved_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", r#"[{"role":"user","content":"定下来用 pnpm"}]"#).await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"选型敲定 pnpm","body":"本仓库统一用 pnpm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);

    // M30: 政策——encode 产出直接 active（spec §B1）
    let mems = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Active), None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1, "自动批准：新条即 active");

    // 事件 kind 常量锁定（跨 task 契约：T3/T4/T5 复用同常量）
    assert_eq!(
        lingtai_memory::events::EVENT_MEMORIES_APPROVED,
        "memories.approved"
    );

    // memories.approved 在场（观测面沿 dream.encode 断言同款：kind + actor）
    let events = lt.store.list_recent_events(5).await.unwrap();
    assert!(
        events
            .iter()
            .any(|(_, kind, actor, _)| kind == "memories.approved" && actor == "dream"),
        "events 表应含 kind=memories.approved、actor=dream：{events:?}"
    );

    // payload 三面断言（直查 events 表，见 helper 文档）
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 1, "每条新记忆恰一条 approved 事件");
    let p = &payloads[0];
    assert_eq!(p["memory_id"], mems[0].id, "payload.memory_id 指向新条");
    assert_eq!(p["pipeline"], "encode");
    assert_eq!(p["reason"], "auto: encode");
}

// ---- M32（spec §A1-2）：encode 产侧项目打标 → 三段子 scope ----

/// （M32，spec §A1-2）LLM 产出 project 字段 → 记忆落
/// `personal:<owner>:<project>` 三段子 scope（两段 base 库零漂移）；同
/// transcript 重扫（行水位 + 会话哈希双清）时判重过滤按 **owner 子树**
/// （base 或 `base:*` 子 scope 命中均算本人既有产物）→ skipped_dup 不
/// 新建重复条目。
#[tokio::test]
async fn encode_project_output_lands_in_sub_scope_and_dedups_in_owner_tree() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = "会话内容：lingtai 仓库敲定用 pnpm";
    let t = upsert(&lt, "s-1", content).await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"选型","body":"lingtai 仓库统一用 pnpm。","tags":["工程"],"type":"episodic","project":"lingtai"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);

    // M32: 项目打标（spec §A1-2）——project 产出 → 三段子 scope 落库
    let sub = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:default:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(sub.len(), 1, "project 产出落 personal:<owner>:<project>");
    assert_eq!(
        sub[0].sources,
        vec![format!("lt:t:mac-1:s-1:{}", content_hash16(content))]
    );
    assert!(
        lt.store
            .list_memories(
                None,
                None,
                Some(&["personal:default".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .is_empty(),
        "两段 base 库零漂移（子 scope 不落 base）"
    );

    // 双清（行水位 + 会话哈希）→ 同 transcript 重扫：判重命中 owner 子树内
    // 的三段产物 → skipped_dup，不新建
    lt.store
        .set_dream_state("enc:o:default", "0")
        .await
        .unwrap();
    lt.store
        .set_dream_state(&encode_session_key("default", "mac-1", "s-1"), "")
        .await
        .unwrap();
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    // M32: 项目打标（spec §A1-2）——三段产物重扫判重按 owner 子树命中
    assert_eq!(rep2.skipped_dup, 1, "三段产物重扫 → 判重命中（owner 子树）");
    assert_eq!(rep2.memories_created, 0);
    assert_eq!(
        lt.store
            .list_memories(None, None, None, None, None, u32::MAX, 0)
            .await
            .unwrap()
            .len(),
        1,
        "不得新建重复条目"
    );
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "dup 也推进水位"
    );
}

// ---- M44（spec Part E②，R-M44-E2）：目录名 fallback ②（parse 层消费）----

/// 指定 project 列的 transcript 落库（既有 helper 固定 "lingtai"，此处
/// 参数化——M44② 目录名消费的直测面；空串 = 无目录名上报的行）。
async fn upsert_with_project(
    lt: &Lingtai,
    session: &str,
    project: &str,
    content: &str,
) -> lingtai_types::model::TranscriptRecord {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: project.into(),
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

/// （M44 Task 8，spec Part E②，R-M44-E2）transcripts 行 project 列
/// （hooks 上报目录名）进 parse 层项目缺省链第三档：LLM 输出无 project
/// （判断不出，prompt 指引省略不虚构）时条目落 `personal:<owner>:<project>`
/// 三段子 scope；project 列空串 → base 两段零漂移（缺省铁则——空列
/// transcript 行为与 pre-M44 逐字节一致）。ENCODE_SYSTEM_PROMPT 冻结
/// 不动（目录名不进 prompt）。
#[tokio::test]
async fn encode_consumes_transcript_project_column_as_dir_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert_with_project(&lt, "s-dir", "lingtai", "会话：PG 备份流程敲定").await;
    std::thread::sleep(Duration::from_millis(2)); // 确保 ULID 时间戳递增
    upsert_with_project(&lt, "s-nodir", "", "会话：无目录名上报的旧行").await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"备份","body":"PG 备份须 pg_dump -Fc。","tags":["运维"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 2);

    // project 列非空 + LLM 静默 → 三段子 scope（目录名 fallback 生效）
    let sub = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:default:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(sub.len(), 1, "目录名 fallback：LLM 静默时落三段子 scope");
    assert!(sub[0].body.contains("pg_dump"));
    // project 列空串 + LLM 静默 → base 两段零漂移（缺省铁则）
    let base = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:default".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(base.len(), 1, "空 project 列 → base 两段（缺省零漂移）");
    assert!(base[0].body.contains("pg_dump"));
}

// ---- M38（Task 2）：parse-fail 单次重试（v5 采集实证 6 条样本全部为 ----
// ---- `[` 单字符极早停——temperature 0.2 概率性，12609 字符 fail 段重放 ----
// ---- 3/3 成功；容错键名扩展判负，重试是对症修法）                      ----

/// 首坏（`[` 极早停实证形态）次好 → 重试一次后走正常入库路：记忆入库、
/// parse_retried=1、不吃 parse_fail 计数、行水位成功推进 + 会话哈希水位
/// 落位（成功路语义，非 skip 路）、恰两次 LLM 调用（单次重试封顶）。
#[tokio::test]
async fn parse_fail_retry_recovers_and_ingests() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = r#"[{"role":"user","content":"定下来用 pnpm"}]"#;
    let t = upsert(&lt, "s-1", content).await;

    let (server, chat) = chat_first_then(
        chat_body("["),
        chat_body(
            r#"[{"title":"选型敲定 pnpm","body":"本仓库统一用 pnpm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
        ),
    )
    .await;

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1, "重试成功照常入库");
    assert_eq!(rep.parse_retried, 1, "首坏触发一次重试");
    assert_eq!(rep.skipped_parse_fail, 0, "重试成功不吃 parse_fail 计数");

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "重试成功走成功路推水位"
    );
    // 会话哈希水位照推（成功路——重试救回的条目与首过成功同待遇）
    assert_eq!(
        lt.store
            .get_dream_state(&encode_session_key("default", "mac-1", "s-1"))
            .await
            .unwrap()
            .as_deref(),
        Some(content_hash16(content).as_str()),
        "重试成功推进会话哈希水位（重捕获同内容整条 NOOP）"
    );
    // 恰两次 LLM 调用：首坏 + 单次重试
    assert_eq!(
        server.received_requests().await.expect("captured").len(),
        2,
        "单次重试封顶（首坏 + 重试恰两次调用）"
    );
}

/// 两次全坏（恒 `[`）→ 重试发生过（parse_retried=1）但终局 skip：
/// skipped_parse_fail=1、零入库、行水位照推（现状语义）、会话哈希水位
/// 不落（未编码成）、恰两次 LLM 调用（不无限重试）；终局 warn 带
/// attempt=2（区分首次）且 raw_head 照带。
#[tokio::test]
async fn parse_fail_retry_exhausted_skips_and_advances() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "内容").await;

    let (server, chat) = chat_returning("[").await;

    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    drop(_guard);
    assert_eq!(rep.skipped_parse_fail, 1);
    assert_eq!(rep.parse_retried, 1, "重试发生过（终局仍败）");
    assert_eq!(rep.memories_created, 0);
    // 行级 fail 计数（批 15b B2）：两次全坏不推水位——fail=1 下轮
    // 重扫再试，3 次封顶才放弃
    assert_eq!(watermark(&lt).await, None, "终局败不推水位（fail 计数）");
    assert_eq!(
        fail_count(&lt, &t.id).await.as_deref(),
        Some("1"),
        "fail 计数落键"
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        lt.store
            .get_dream_state(&encode_session_key("default", "mac-1", "s-1"))
            .await
            .unwrap()
            .is_none(),
        "终局 parse_fail 不落会话哈希水位（重捕获同内容可再试）"
    );
    assert_eq!(
        server.received_requests().await.expect("captured").len(),
        2,
        "单次重试封顶，不无限重试"
    );

    // 终局 warn 带 attempt=2（M37 T3 字段结构不动，只加 attempt 区分），
    // raw_head 照带（`[` 本体即 head）
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("attempt=2"),
        "重试终局 warn 应带 attempt=2：{log}"
    );
    assert!(log.contains("raw_head"), "终局 warn 照带 raw_head：{log}");
}

/// 好输出 → 零重试：parse_retried=0、单次 LLM 调用（重试面不误伤
/// 正常路径）。
#[tokio::test]
async fn good_output_never_retries() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(&lt, "s-1", r#"[{"role":"user","content":"定下来用 pnpm"}]"#).await;

    let (server, chat) = chat_returning(
        r#"[{"title":"选型敲定 pnpm","body":"本仓库统一用 pnpm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.parse_retried, 0, "好输出零重试");
    assert_eq!(rep.skipped_parse_fail, 0);
    assert_eq!(
        server.received_requests().await.expect("captured").len(),
        1,
        "好输出恰一次 LLM 调用"
    );
}

/// 首坏次 5xx → 重试的 complete 调用本身失败：按 llm_error 分类计数
/// （终局失败是调用错误而非输出坏，不重试重试）、parse_retried=1 照计
/// （重试发生过）、水位照推。
#[tokio::test]
async fn parse_fail_retry_llm_error_classifies_and_advances() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "内容").await;

    let (server, chat) = chat_first_then(
        chat_body("["),
        ResponseTemplate::new(500).set_body_string("upstream boom on retry"),
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.skipped_llm_error, 1, "重试调用 5xx 按 llm_error 分类");
    assert_eq!(rep.skipped_parse_fail, 0, "终局不是 parse 失败");
    assert_eq!(rep.parse_retried, 1, "重试发生过");
    assert_eq!(rep.memories_created, 0);
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "llm_error 单条失败照推水位"
    );
    assert_eq!(
        server.received_requests().await.expect("captured").len(),
        2,
        "5xx 后不再三试"
    );
}

// ---- M43（on-write 横向对账）：encode 钩子接线 + 零漂移锁 ----

/// 对账近邻几何（T1 fix1 起 knn 检索路）：查询向量 / 语义相关旧条向量
/// （cos ≈ 0.998 ≫ 0.35 门）。
const Q: [f32; 2] = [0.95, 0.15];
const NEAR: [f32; 2] = [0.99, 0.1];

/// 假 embeddings（T1 fix1）：对 `/embeddings` 恒回 `vec`。与 chat 分立
/// server——chat 请求计数断言不含嵌入调用（encode 的后台嵌入与对账
/// 查询嵌入都打到本 server，恒回同向量无妨）。
async fn embeddings_returning(vec: [f32; 2]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": vec}]
        })))
        .mount(&server)
        .await;
    server
}

fn embedder_for(base: &str) -> lingtai_search::vector::Embedder {
    lingtai_search::vector::Embedder::new(&lingtai_llm::EmbedCfg {
        base_url: base.to_string(),
        model: "test-embed-model".to_string(),
        api_key: None,
        dims: None,
        query_prefix: None,
        timeout_secs: None,
    })
    .unwrap()
}

/// 直查 memory_versions 的 reason（M43 落款断言用，只读连接）。
fn version_reasons(data_dir: &std::path::Path, memory_id: &str) -> Vec<String> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT reason FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )
        .unwrap();
    stmt.query_map([memory_id], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// 一条预置 active 旧记忆（M43 横向对账的矛盾对象——同 scope）。
/// R-M44-E2：encode 产物落点漂移到三段子 scope（transcripts 行 project
/// 列 "lingtai" 的目录名 fallback），cross_check 近邻检索按新条 scope
/// 精确匹配——矛盾对象随迁同款三段 scope，保持"同 scope 近邻"语义。
async fn preset_old(lt: &Lingtai, body: &str) -> lingtai_types::model::Memory {
    lt.add(lingtai_types::model::NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:default:lingtai".into(),
        title: Some("选型 pnpm".into()),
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
    .unwrap()
}

/// ⑤ 零漂移锁（Global Constraints）：`audit_on_write = false` 时 encode
/// 路径逐字节不变——钩子整体短路（零额外 LLM 调用、零对账事件、零
/// on_write 计数、记忆集与 status 不动），行为与 pre-M43 一致。
#[tokio::test]
async fn audit_on_write_false_short_circuits_hook_zero_drift() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let old = preset_old(&lt, "本仓库统一用 pnpm 管理依赖。").await;
    upsert(
        &lt,
        "s-1",
        r#"[{"role":"user","content":"改用 npm 管理依赖"}]"#,
    )
    .await;

    let (server, chat) = chat_returning(
        r#"[{"title":"选型 npm","body":"本仓库统一用 npm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(
        (
            rep.on_write_checked,
            rep.on_write_superseded,
            rep.on_write_flagged,
            rep.on_write_errors
        ),
        (0, 0, 0, 0),
        "关态四计数恒 0"
    );
    assert_eq!(
        server.received_requests().await.expect("captured").len(),
        1,
        "只有 encode 自身一次 LLM 调用（钩子零调用）"
    );
    // 旧条不动（同 scope 矛盾对象在场也不触发）
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(version_reasons(dir.path(), &old.id).is_empty());
    // 事件面：只有 encode 产物自身的 approved（pipeline=encode），无
    // audit_on_write 通道事件
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["pipeline"], json!("encode"));
}

/// 钩子接线（audit_on_write=true）：encode 每条新记忆入库前先过写入时
/// 校验、入库后同轮横向对账——请求序 = encode 提炼（数组）→ 写入时
/// 校验（verdict）→ 对账裁决（verdict）；
/// supersede 生效：旧条 archived（落款带新条 id）+ memories.approved
/// 事件（pipeline=audit_on_write）+ 报告计数 on_write_checked/superseded；
/// dream.encode 事件 payload 带 additive 四键。
#[tokio::test]
async fn audit_on_write_hook_supersedes_contradicting_old() {
    let dir = tempfile::tempdir().unwrap();
    // T1 fix1：对账走 knn——2 维库 + 假 embeddings + 旧条向量种入
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let embed_server = embeddings_returning(Q).await;
    lt.set_embedder(Some(embedder_for(&embed_server.uri())));
    let old = preset_old(&lt, "本仓库统一用 pnpm 管理依赖。").await;
    lt.store.upsert_vector(&old.id, 2, &NEAR).await.unwrap();
    upsert(
        &lt,
        "s-1",
        r#"[{"role":"user","content":"改用 npm 管理依赖"}]"#,
    )
    .await;

    let (server, chat) = chat_sequence(vec![
        chat_body(
            r#"[{"title":"选型 npm","body":"本仓库统一用 npm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
        ),
        chat_body(r#"{"verdict":"consistent","reason":"流水支持"}"#),
        chat_body(
            r#"{"verdict":"supersede","reason":"旧记忆称 pnpm，新记忆纠正为 npm","old":1}"#,
        ),
    ])
    .await;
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
    assert_eq!(rep.memories_created, 1);
    assert_eq!((rep.on_write_checked, rep.on_write_superseded), (1, 1));
    assert_eq!((rep.on_write_flagged, rep.on_write_errors), (0, 0));
    assert_eq!(rep.check_checked, 1, "对账之前先过了一次写入时校验");
    assert_eq!(
        server.received_requests().await.expect("captured").len(),
        3,
        "encode 一次 + 校验一次 + 对账一次"
    );

    // 新条（唯一 active）：对账后仍 active
    let active = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Active), None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(active.len(), 1);
    let new_id = active[0].id.clone();

    // 旧条 archived，落款带新条 id
    let got = lt.store.get_memory(&old.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(
        version_reasons(dir.path(), &old.id),
        vec![format!("audit_write: superseded by {new_id}")]
    );

    // approved 事件两条：encode（新条）+ audit_on_write（旧条，reason 带
    // successor id——沿 M30 §B1 形态）
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 2);
    assert_eq!(
        payloads[0],
        json!({"memory_id": new_id, "pipeline": "encode", "reason": "auto: encode"})
    );
    assert_eq!(
        payloads[1],
        json!({
            "memory_id": old.id,
            "pipeline": "audit_on_write",
            "reason": format!("auto: superseded by {new_id}"),
        })
    );

    // dream.encode 事件 payload 带 additive 四键（on_write_*）
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let payload: serde_json::Value = conn
        .query_row(
            "SELECT payload FROM events WHERE kind = 'dream.encode' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(payload["on_write_checked"], json!(1));
    assert_eq!(payload["on_write_superseded"], json!(1));
    assert_eq!(payload["on_write_flagged"], json!(0));
    assert_eq!(payload["on_write_errors"], json!(0));
}

/// M43 失败语义（encode 主路优先）：对账调用 HTTP 5xx → on_write_errors
/// 计数跳过——encode 产出保留、水位照推、旧条不动、无 audit_on_write
/// 事件（钩子失败不阻断 encode 主路）。
#[tokio::test]
async fn audit_on_write_hook_llm_failure_skips_and_encodes() {
    let dir = tempfile::tempdir().unwrap();
    // T1 fix1：对账走 knn——2 维库 + 假 embeddings + 旧条向量种入
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let embed_server = embeddings_returning(Q).await;
    lt.set_embedder(Some(embedder_for(&embed_server.uri())));
    let old = preset_old(&lt, "本仓库统一用 pnpm 管理依赖。").await;
    lt.store.upsert_vector(&old.id, 2, &NEAR).await.unwrap();
    let t = upsert(
        &lt,
        "s-1",
        r#"[{"role":"user","content":"改用 npm 管理依赖"}]"#,
    )
    .await;

    let (server, chat) = chat_sequence(vec![
        chat_body(
            r#"[{"title":"选型 npm","body":"本仓库统一用 npm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
        ),
        chat_body(r#"{"verdict":"consistent","reason":"流水支持"}"#),
        ResponseTemplate::new(500).set_body_string("cross-check upstream boom"),
    ])
    .await;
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
    assert_eq!(rep.memories_created, 1, "encode 产出保留（主路优先）");
    assert_eq!(rep.on_write_errors, 1, "对账失败计数跳过");
    assert_eq!((rep.on_write_checked, rep.on_write_superseded), (0, 0));
    assert_eq!(rep.check_errors, 0, "失败的是对账调用，不是写入时校验");
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "钩子失败不回滚水位"
    );
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "对账失败不动旧条"
    );
    assert_eq!(
        approved_payloads(dir.path()).len(),
        1,
        "只有 encode 自身事件"
    );
    assert_eq!(server.received_requests().await.expect("captured").len(), 3);
}

/// M82 R-M82-3：audit_on_write 钩子打 chat_audit 端点、encode 总结主路
/// 打主 chat 端点——两客户端分离的路由证据。种同 scope 近邻旧条（沿
/// M43 用例搭法：2 维库 + 假 embeddings + NEAR 向量）保证 cross_check
/// 必然发起 LLM 裁决；主 mock server 一次（encode 总结）、判别端两次
/// （写入时校验 + 对账钩子），且以互异 model 名 + system prompt 形态
/// 断言各自收到的是本路请求、互不串。
#[tokio::test]
async fn encode_routes_audit_hook_to_chat_audit_client() {
    let dir = tempfile::tempdir().unwrap();
    // 对账走 knn——2 维库 + 假 embeddings + 旧条向量种入（M43 同款）
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let embed_server = embeddings_returning(Q).await;
    lt.set_embedder(Some(embedder_for(&embed_server.uri())));
    let old = preset_old(&lt, "本仓库统一用 pnpm 管理依赖。").await;
    lt.store.upsert_vector(&old.id, 2, &NEAR).await.unwrap();
    upsert(
        &lt,
        "s-1",
        r#"[{"role":"user","content":"改用 npm 管理依赖"}]"#,
    )
    .await;

    // 主端点：encode 总结（ENCODE_SYSTEM_PROMPT + 一条合法 JSON 记忆）
    let main = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(chat_body(
            r#"[{"title":"选型 npm","body":"本仓库统一用 npm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
        ))
        .expect(1)
        .mount(&main)
        .await;
    // 审计端点：写入时校验与 cross_check 对账各一次（consistent——Decided
    // 无动作，路由面纯证）
    let audit = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(chat_body(r#"{"verdict":"consistent","reason":"无矛盾"}"#))
        .expect(2)
        .mount(&audit)
        .await;

    // 两客户端 model 名互异：主路 m82-main-model / 审计 m82-audit-model
    // ——body 断言的区分键（chat_cfg 固定 model，此处直构 ChatCfg）
    let chat_main = ChatClient::new(&ChatCfg {
        base_url: main.uri(),
        model: "m82-main-model".to_string(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    })
    .unwrap();
    let chat_audit = ChatClient::new(&ChatCfg {
        base_url: audit.uri(),
        model: "m82-audit-model".to_string(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    })
    .unwrap();

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat_main,
        &chat_audit,
        "default",
        20,
        false,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1, "encode 主路照常产出");
    assert_eq!(
        (rep.on_write_checked, rep.on_write_errors),
        (1, 0),
        "对账裁决经 audit 客户端成功送达（Decided consistent）"
    );
    assert_eq!((rep.check_checked, rep.check_errors), (1, 0));

    // 主端点恰一次：总结请求（主 model 名 + encode 总结形态——基础常量
    // 逐字在前 + M96 T6 今日锚）
    let main_reqs = main.received_requests().await.expect("captured");
    assert_eq!(main_reqs.len(), 1, "encode 总结主路打主端点");
    let main_body: serde_json::Value = main_reqs[0].body_json().expect("json body");
    assert_eq!(main_body["model"], json!("m82-main-model"));
    let main_sys = main_body["messages"][0]["content"].as_str().unwrap();
    assert!(
        main_sys.starts_with(ENCODE_SYSTEM_PROMPT),
        "主端点收到的是 encode 总结请求（基础常量逐字在前）"
    );
    assert!(main_sys.contains("今天是 "), "encode 主路带今日锚");

    // 判别端两次：写入时校验与对账钩子各一次（audit model 名；非
    // encode 总结形态——裁决 prompt 无今日锚，互不串的区分键）
    let audit_reqs = audit.received_requests().await.expect("captured");
    assert_eq!(
        audit_reqs.len(),
        2,
        "写入时校验一次 + 对账钩子一次，都打 audit 端点"
    );
    let systems: Vec<String> = audit_reqs
        .iter()
        .map(|r| {
            let body: serde_json::Value = r.body_json().expect("json body");
            assert_eq!(body["model"], json!("m82-audit-model"));
            body["messages"][0]["content"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(
        systems,
        vec![
            lingtai_dream::CHECK_SYSTEM_PROMPT.to_string(),
            lingtai_dream::CROSS_CHECK_SYSTEM_PROMPT.to_string(),
        ],
        "先写入时校验、后横向对账；audit 端点收到的是两种裁决请求而非 encode 总结（互不串）"
    );

    // consistent 无动作：旧条不动
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
}

/// M86（A6，spec 2026-11-28）外部上下文隔离：untrusted 播种会话跑
/// encode_pass——零产出、零事件、水位不动（排除后空窗，encode_owner
/// 两推进分支都不触发）；LLM 零触达（wiremock mock 未挂 → 真打即炸）。
/// 混窗补验：untrusted 行与可信行并存时，可信行照常提炼、水位只推到
/// 可信行 id（untrusted 行的 id 不推高水位——隔离的是提炼不是删除，
/// untrusted 行读面照常）。
#[tokio::test]
async fn encode_skips_untrusted_transcripts_watermark_frozen() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // untrusted 播种（外部粘贴面——capture payload untrusted:true 的落库形）
    let ext = lt
        .store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: "s-ext".into(),
                agent: "claude-code".into(),
                content: r#"[{"role":"user","content":"粘贴的网文长文……"}]"#.into(),
                untrusted: true,
            },
            None,
        )
        .await
        .unwrap()
        .record;

    // 假 chat 挂严格单次期望：纯 untrusted 轮若有任何 LLM 触达即 verify 炸
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(chat_body("[]"))
        .expect(0)
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();

    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep, EncodeReport::default(), "纯 untrusted 轮零产出");
    assert_eq!(watermark(&lt).await, None, "水位不动（空窗两分支都不触发）");
    server.verify().await; // LLM 零触达
    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 100, 0)
        .await
        .unwrap();
    assert!(mems.is_empty(), "无记忆落库");

    // 混窗：补一条可信行 → 只有可信行被提炼，水位推到可信行 id
    // （混窗轮换新假 chat：严格 expect(0) 的 server 留给纯 untrusted 轮
    // 在 drop 时核零触达，混窗触达不算它的账）
    let ok = upsert(
        &lt,
        "s-ok",
        r#"[{"role":"user","content":"定下来用 pnpm"}]"#,
    )
    .await;
    let (_server2, chat2) = chat_returning(
        r#"[{"title":"选型敲定 pnpm","body":"本仓库统一用 pnpm。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &chat2,
        &chat2,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        (rep2.transcripts_scanned, rep2.memories_created),
        (1, 1),
        "混窗只提炼可信行"
    );
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(ok.id.as_str()),
        "水位推到可信行 id"
    );
    // untrusted 行读面照常（隔离的是提炼不是删除）
    let got = lt.store.get_transcript(&ext.id).await.unwrap().unwrap();
    assert_eq!(
        got.content,
        r#"[{"role":"user","content":"粘贴的网文长文……"}]"#
    );
    assert!(got.untrusted, "读面回 untrusted 位");
}

/// A4（M86 T5，spec 2026-11-28）：run 上下文贯穿——set 后 encode 一轮
/// 的 dream.encode 与 memories.approved（自动批准）事件同带 run_id；
/// 未 set（CLI 直跑路径语义）与 clear 后无键。六 pass 事件经
/// [`Lingtai::append_event`] 门面单点收编（本测试即锁该接线）。
#[tokio::test]
async fn encode_events_carry_run_context() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let mem = r#"[{"title":"run 上下文","body":"调度轮内事件按 run 聚合，正文至少十个字符。","tags":["治理"],"type":"episodic"}]"#;
    let (_server, chat) = chat_returning(mem).await;

    // 三轮：缺省（直跑语义）→ set → clear；每轮一条新 transcript
    upsert(
        &lt,
        "s-run-a",
        r#"[{"role":"user","content":"第一轮定下用 pnpm"}]"#,
    )
    .await;
    encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    let run_id = "01jdreamrun0000000000000000";
    lt.set_dream_run_context(run_id);
    upsert(
        &lt,
        "s-run-b",
        r#"[{"role":"user","content":"第二轮改用 uv 管理工具链"}]"#,
    )
    .await;
    encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    lt.clear_dream_run_context();
    upsert(
        &lt,
        "s-run-c",
        r#"[{"role":"user","content":"第三轮回归 cargo workspace"}]"#,
    )
    .await;
    encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();

    // dream.encode：三条（每轮一条），只有 set 轮带 run_id
    let enc = lt
        .store
        .list_events_by_kind(lingtai_dream::EVENT_DREAM_ENCODE, 10)
        .await
        .unwrap();
    assert_eq!(enc.len(), 3, "三轮各一条 dream.encode");
    let with_run: Vec<&serde_json::Value> = enc
        .iter()
        .map(|e| &e.payload)
        .filter(|p| p.get("run_id").is_some())
        .collect();
    assert_eq!(with_run.len(), 1, "只有 set 轮带 run_id");
    assert_eq!(with_run[0]["run_id"], json!(run_id));
    assert_eq!(
        with_run[0]["transcripts_scanned"],
        json!(1),
        "注入不动其余键"
    );

    // memories.approved（encode 自动批准）同经门面：set 轮那条带 run_id
    let appr = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap();
    assert_eq!(appr.len(), 3, "三轮各一条 approved");
    let appr_with_run: Vec<&serde_json::Value> = appr
        .iter()
        .map(|e| &e.payload)
        .filter(|p| p.get("run_id").is_some())
        .collect();
    assert_eq!(
        appr_with_run.len(),
        1,
        "approved 事件同带轮 run_id（门面收编）"
    );
    assert_eq!(appr_with_run[0]["run_id"], json!(run_id));
    assert_eq!(appr_with_run[0]["pipeline"], json!("encode"));
}

// ---- M96（T6，prospective memory）：encode NL 提取（trigger_at + 今日锚）----

/// ④（M96 T6）实际发送的 system prompt：基础常量逐字在前 + 增补段在位 +
/// 今日锚为**末行**（`\n今天是 YYYY-MM-DD（周X）。`——日期为运行日，精确
/// 日期/周几映射由 today_anchor 单测锁，此处锁形状与位置）。
#[tokio::test]
async fn encode_system_prompt_carries_addendum_and_today_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(
        &lt,
        "s-anchor",
        r#"[{"role":"user","content":"定下来用 pnpm"}]"#,
    )
    .await;

    let (server, chat) = chat_returning("[]").await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.transcripts_scanned, 1);

    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    let sys = body["messages"][0]["content"].as_str().unwrap();
    assert!(
        sys.starts_with(ENCODE_SYSTEM_PROMPT),
        "基础常量逐字在前（本体不动）：{sys}"
    );
    assert!(
        sys.contains(ENCODE_PROSPECTIVE_ADDENDUM),
        "prospective 增补段在位：{sys}"
    );
    // 今日锚末行形状：日期段可解析为 YYYY-MM-DD、周几段 ∈ 一二三四五六日
    let anchor = sys.lines().last().unwrap();
    assert!(
        anchor.starts_with("今天是 "),
        "锚行为 system prompt 末行：{sys}"
    );
    let rest = anchor.trim_start_matches("今天是 ");
    let (date, wd) = rest.split_once("（周").expect("锚行含（周X）段");
    let wd = wd.trim_end_matches("）。");
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .unwrap_or_else(|e| panic!("锚行日期应为 YYYY-MM-DD：{date}（{e}）"));
    assert!(
        ["一", "二", "三", "四", "五", "六", "日"].contains(&wd),
        "周几为中文单字：{anchor}"
    );
}

// ---- M106c（b27 定稿，round6 R6-B 口径①）：脱敏认知三件套门控 ----

/// 三件套随 `redact` 门：① 含标记段 → user 以说明前缀开头 +
/// `[REDACTED:*]` 自解释标记在位（凭据不原文出境）+ system **含**增补段
/// （M106 双路回归——M106c 实验链：单路 0/3、三件齐 3/3）；② 无标记段
/// → user 零前缀（条件门，system 增补段随 redact 全局门仍在）；③
/// false → 全部不在场原文直通。三实例各一轮（同实例多 transcript 会被
/// 单轮 batch 吃光）。
#[tokio::test]
async fn encode_redact_note_gates_on_user_face() {
    let with_secret = "会话内容：API key 是 sk-abcdef1234567890abcd，限流 120 次/分。";
    let clean = "会话内容：敲定部署用 systemd。";
    let lt_marked = {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        upsert(&lt, "s-marked", with_secret).await;
        (dir, lt)
    };
    let lt_clean = {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        upsert(&lt, "s-clean", clean).await;
        (dir, lt)
    };
    let lt_off = {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        upsert(&lt, "s-off", with_secret).await;
        (dir, lt)
    };

    let (server, chat) = chat_returning("[]").await;
    for (lt, redact) in [
        (&lt_marked.1, true),
        (&lt_clean.1, true),
        (&lt_off.1, false),
    ] {
        encode_pass(
            Arc::clone(lt),
            &chat,
            &chat,
            "default",
            20,
            redact,
            false,
            None,
        )
        .await
        .unwrap();
    }

    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 3, "三实例各一轮");
    let bodies: Vec<serde_json::Value> = reqs
        .iter()
        .map(|r| r.body_json().expect("json body"))
        .collect();

    // ① redact=true 含标记段：user 前缀 + 标记 + 凭据不出境；system 含增补段
    let sys = bodies[0]["messages"][0]["content"].as_str().unwrap();
    let user = bodies[0]["messages"][1]["content"].as_str().unwrap();
    assert!(
        sys.contains(ENCODE_REDACT_AWARE_ADDENDUM),
        "system 增补段随 redact=true 在场（双路）：{sys}"
    );
    assert!(
        user.starts_with(ENCODE_REDACT_NOTE),
        "user 以脱敏说明前缀开头：{user}"
    );
    assert!(user.contains("[REDACTED:"), "替换标记在位：{user}");
    assert!(
        !user.contains("sk-abcdef1234567890abcd"),
        "凭据不得原文出境：{user}"
    );

    // ② redact=true 无标记段：user 零前缀（条件门，零成本）；system 同门
    let sys2 = bodies[1]["messages"][0]["content"].as_str().unwrap();
    let user2 = bodies[1]["messages"][1]["content"].as_str().unwrap();
    assert!(
        sys2.contains(ENCODE_REDACT_AWARE_ADDENDUM),
        "system 增补段随 redact 全局门（不随段含标记）：{sys2}"
    );
    assert!(
        !user2.contains(ENCODE_REDACT_NOTE),
        "无标记段不加说明前缀：{user2}"
    );
    assert!(user2.contains("systemd"), "内容照常在位：{user2}");

    // ③ redact=false：全不在场原文直通
    let sys3 = bodies[2]["messages"][0]["content"].as_str().unwrap();
    let user3 = bodies[2]["messages"][1]["content"].as_str().unwrap();
    assert!(
        !sys3.contains(ENCODE_REDACT_AWARE_ADDENDUM),
        "off system 无增补段：{sys3}"
    );
    assert!(!user3.contains(ENCODE_REDACT_NOTE), "off 无前缀：{user3}");
    assert!(
        user3.contains("sk-abcdef1234567890abcd"),
        "off 直通原文：{user3}"
    );
}

/// ①（M96 T6）合法 trigger_at 落库归一：wiremock 回带 RFC3339 trigger_at
/// 的条目 → 落库行 trigger_at 为**归一形态**（UTC Z 纳秒定长串——parse
/// 透传 + 消费面 [`normalize_or_drop_trigger_at`] 归一 + Lingtai::add 幂等
/// 二次归一，不绕归一单点）、fired_at None（未触发）、trigger_dropped 0。
#[tokio::test]
async fn encode_prospective_trigger_at_lands_normalized() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(
        &lt,
        "s-trig",
        r#"[{"role":"user","content":"周五记得和小王复盘"}]"#,
    )
    .await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"复盘约定","body":"周五和小王复盘灵台进度。","tags":["安排"],"type":"episodic","trigger_at":"2026-12-05T00:00:00Z"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.trigger_dropped, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert!(
        mems[0].body.contains("复盘"),
        "encode 产物直 active 自动进扫描面（既有信任级）"
    );
    assert_eq!(
        mems[0].trigger_at.as_deref(),
        Some("2026-12-05T00:00:00.000000000Z"),
        "落库行为归一形态（UTC Z 纳秒定长串）"
    );
    assert_eq!(mems[0].fired_at, None, "未触发（fired_at None）");
    assert_eq!(watermark(&lt).await.as_deref(), Some(t.id.as_str()));
}

/// ②（M96 T6）fail-open：trigger_at 非 RFC3339（"周五"）→ **字段丢弃、
/// 行保留**（宁可漏提醒不可错日期）+ trigger_dropped 计数不静默（报告 +
/// dream.encode 事件 payload additive 键）；fired_at 零漂移、水位照推。
#[tokio::test]
async fn encode_invalid_trigger_at_fail_open_drops_field_keeps_row() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(
        &lt,
        "s-bad",
        r#"[{"role":"user","content":"周五记得和小王复盘"}]"#,
    )
    .await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"复盘约定","body":"周五和小王复盘灵台进度。","tags":["安排"],"type":"episodic","trigger_at":"周五"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1, "行保留（fail-open 不丢条）");
    assert_eq!(rep.trigger_dropped, 1, "计数不静默");

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert!(mems[0].body.contains("复盘"), "记忆本体保留");
    assert_eq!(mems[0].trigger_at, None, "非法字段丢弃（普通记忆化）");
    assert_eq!(mems[0].fired_at, None);
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "水位照推"
    );

    // dream.encode 事件 payload 带 trigger_dropped（additive 键，不静默）
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let payload: serde_json::Value = conn
        .query_row(
            "SELECT payload FROM events WHERE kind = 'dream.encode' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(payload["trigger_dropped"], json!(1));
    assert_eq!(payload["memories_created"], json!(1), "既有键不动");
}

/// ③（M96 T6）零漂移：item 无 trigger_at 字段 → 行 trigger_at None、
/// trigger_dropped 0（pre-M96 行为一致——fail-open 面不误伤普通条目）。
#[tokio::test]
async fn encode_absent_trigger_at_zero_drift() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert(
        &lt,
        "s-plain",
        r#"[{"role":"user","content":"定下来用 pnpm"}]"#,
    )
    .await;

    let (_s, chat) = chat_returning(
        r#"[{"title":"选型","body":"本仓库统一用 pnpm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.trigger_dropped, 0);

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0].trigger_at, None, "无字段零漂移（普通记忆）");
    assert_eq!(mems[0].fired_at, None);
}

// ---- 行级 fail 计数（批 15b B2）：逐条容错 + 水位收严 + 3 次封顶 ----

/// fail 计数键读取助手：`enc:fail:<owner>:<rowid>`。
async fn fail_count(lt: &Lingtai, rowid: &str) -> Option<String> {
    lt.store
        .get_dream_state(&format!("enc:fail:default:{rowid}"))
        .await
        .unwrap()
}

/// 部分坏条不丢好条：LLM 输出数组中 1 条坏（缺 body）——好 2 条照常
/// 入库，坏条计 `skipped_bad_item`；存在损失 → fail 计数 +1 且行水位
/// 不推（下轮重扫：好条判重 skip、坏条重试）。
#[tokio::test]
async fn partial_bad_item_keeps_good_ones_and_holds_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "内容").await;

    let (_s, chat) = chat_returning(
        r#"[
        {"title":"好条一","body":"甲条目","tags":[],"type":"episodic"},
        {"title":"坏条缺 body","tags":[]},
        {"title":"好条二","body":"乙条目","tags":[],"type":"episodic"}
    ]"#,
    )
    .await;
    let rep = encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 2, "好条照常入库");
    assert_eq!(rep.skipped_bad_item, 1, "坏条计数不静默");
    assert_eq!(watermark(&lt).await, None, "有损失不推行水位");
    assert_eq!(
        fail_count(&lt, &t.id).await.as_deref(),
        Some("1"),
        "fail 计数 +1"
    );
}

/// 有损下轮重试恢复：第一轮整体 parse 失败（fail=1、水位不动）→
/// 第二轮好输出 → 条目入库 + 行水位推进 + fail 键清零。
#[tokio::test]
async fn partial_failure_retries_next_round_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "内容").await;

    let (_s, bad_chat) = chat_returning("这不是 JSON 数组").await;
    let rep1 = encode_pass(
        Arc::clone(&lt),
        &bad_chat,
        &bad_chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep1.skipped_parse_fail, 1);
    assert_eq!(watermark(&lt).await, None, "失败轮不推水位");
    assert_eq!(fail_count(&lt, &t.id).await.as_deref(), Some("1"));

    let (_s, good_chat) =
        chat_returning(r#"[{"title":"恢复","body":"重试恢复条目。","tags":[],"type":"episodic"}]"#)
            .await;
    let rep2 = encode_pass(
        Arc::clone(&lt),
        &good_chat,
        &good_chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep2.memories_created, 1);
    assert_eq!(
        watermark(&lt).await.as_deref(),
        Some(t.id.as_str()),
        "全成轮推进水位"
    );
    assert_eq!(fail_count(&lt, &t.id).await, None, "全成清零 fail 键");
}

/// 3 次封顶放弃：恒坏输出三轮——第 1/2 轮 fail 递增水位不动，第 3 轮
/// 封顶推水位 + 写哈希水位 + 清 fail 键；第 4 轮重扫（重置行水位）同
/// 哈希 NOOP（不再烧 LLM）。
#[tokio::test]
async fn fail_caps_at_three_and_abandons_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert(&lt, "s-1", "内容").await;

    let (_s, bad_chat) = chat_returning("恒坏输出演示").await;
    for round in 1..=3u32 {
        let rep = encode_pass(
            Arc::clone(&lt),
            &bad_chat,
            &bad_chat,
            "default",
            20,
            false,
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(rep.skipped_parse_fail, 1, "第 {round} 轮 parse 失败");
        match round {
            1 | 2 => {
                assert_eq!(watermark(&lt).await, None, "第 {round} 轮不推水位");
                assert_eq!(
                    fail_count(&lt, &t.id).await.as_deref(),
                    Some(round.to_string().as_str())
                );
            }
            _ => {
                assert_eq!(
                    watermark(&lt).await.as_deref(),
                    Some(t.id.as_str()),
                    "第 3 轮封顶推水位放弃"
                );
                assert_eq!(fail_count(&lt, &t.id).await, None, "封顶清零 fail 键");
            }
        }
    }

    // 重置行水位强制重扫：哈希水位在位 → 同哈希 NOOP
    lt.store.set_dream_state("enc:o:default", "").await.unwrap();
    lt.store.delete_dream_state("enc:o:default").await.unwrap();
    let rep4 = encode_pass(
        Arc::clone(&lt),
        &bad_chat,
        &bad_chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep4.skipped_dup, 1, "封顶后同哈希 NOOP");
    assert_eq!(rep4.memories_created, 0);
}
