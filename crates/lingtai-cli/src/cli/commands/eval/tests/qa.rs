//! QA-judge 链与上下文面（打分链 / context-date / bootstrap 上下文 /
//! per_query / token 计量）。
use super::*;

// ---- M29 Task 1：QA-judge 链（--qa-judge；检索 top-k → chat 生成 → judge 0/1） ----

/// QA 数据集：dataset_n + 全量 answer（QA 链判分锚）。
pub(super) fn dataset_with_answers(n: usize) -> Dataset {
    let mut ds = dataset_n(n);
    for (i, c) in ds.cases.iter_mut().enumerate() {
        c.answer = Some(format!("gold-answer-{i}"));
    }
    ds
}

/// QA-judge 的 chat mock（POST /chat/completions）：按 system prompt 分派
/// ——生成调用（QA_SYSTEM_PROMPT）回 `gen_out`；judge 调用
/// （JUDGE_SYSTEM_PROMPT）按到达序回 `judge_outs`（串行打分循环保证
/// 每查询 gen→judge 交替；序列耗尽重复末项）；其它 system → 400
/// （形状锁：生成/judge 必须用既定 prompt 常量）。
pub(super) async fn mount_chat_qa(server: &MockServer, gen_out: &str, judge_outs: Vec<String>) {
    let gen_out = gen_out.to_string();
    let judge_outs = Arc::new(judge_outs);
    let judge_idx = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |req: &MockRequest| {
            let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("");
            let out = if system == QA_SYSTEM_PROMPT {
                gen_out.clone()
            } else if system == JUDGE_SYSTEM_PROMPT {
                let i = judge_idx.fetch_add(1, Ordering::SeqCst);
                judge_outs
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| judge_outs.last().cloned().unwrap_or_default())
            } else {
                return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": out}}]
            }))
        })
        .mount(server)
        .await;
}

/// [`mount_chat_qa`] 的生成序列形态（M91 T8e）：生成调用（每次
/// 重试各计一次）按到达序回 `gen_outs`（序列耗尽重复末项）；judge
/// 恒回 `judge_out`。空串生成 = thinking 空正文（content 留空 →
/// complete_with_usage bail 空 content 错）。
pub(super) async fn mount_chat_qa_gen_seq(
    server: &MockServer,
    gen_outs: Vec<String>,
    judge_out: &str,
) {
    let gen_outs = Arc::new(gen_outs);
    let judge_out = judge_out.to_string();
    let gen_idx = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |req: &MockRequest| {
            let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("");
            let out = if system == QA_SYSTEM_PROMPT {
                let i = gen_idx.fetch_add(1, Ordering::SeqCst);
                gen_outs
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| gen_outs.last().cloned().unwrap_or_default())
            } else if system == JUDGE_SYSTEM_PROMPT {
                judge_out.clone()
            } else {
                return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": out}}]
            }))
        })
        .mount(server)
        .await;
}

/// 测试用 QA chat 上下文（端点 = mock server；judge_model 进报告断言）。
pub(super) fn qa_chat(server: &MockServer) -> QaChat {
    qa_chat_opts(server, false, false, false)
}

/// [`qa_chat`] 的 M33/M36/M38 旋钮形态：`context_date` =
/// `--qa-context-date` 旗标（开 = 上下文日期前缀；by_subset 分层不受
/// 它控——R-M33-5）、`bootstrap` = `--qa-bootstrap-context` 旗标
/// （开 = 两路 type 过滤前置命中拼装生成上下文——M36 A3-1 消费层
/// 分层模拟）、`per_query` = `--qa-per-query` 旗标（开 = 报告出
/// per_query 数组——M38 opt-in 构造门）。
pub(super) fn qa_chat_opts(
    server: &MockServer,
    context_date: bool,
    bootstrap: bool,
    per_query: bool,
) -> QaChat {
    let cfg = lingtai_llm::ChatCfg {
        base_url: server.uri(),
        model: "mock-judge-model".to_string(),
        api_key: None,
        enable_thinking: None,
    };
    QaChat {
        client: lingtai_llm::ChatClient::new(&cfg).unwrap(),
        judge_model: cfg.model.clone(),
        judge_form: crate::cli::args::JudgeForm::Strict,
        context_date,
        bootstrap_context: bootstrap,
        per_query,
        context_top: QA_CONTEXT_TOP,
        context_sweep: None,
        // M91 T8d：测试缺省 full（plain 臂用例就地覆盖本字段）
        transcript_render: TranscriptRender::Full,
        // M91 AML 契约臂：测试缺省 16k（宽预算用例就地覆盖本字段）
        transcript_ctx_budget: QA_TRANSCRIPT_CTX_BUDGET_TOKENS,
    }
}

/// 测②（M29 --qa-judge 正常态）：chat mock 生成 "ans"、judge 恒回 "1" →
/// score=1.0、n=查询数、judge_parse_fail=0、judge_model 正确、报告含
/// qa_judge 键；请求形状锁：每查询 gen(max_tokens 256) → judge(8) 串行
/// 交替，gen user 含查询与检索上下文，judge user 含 gold answer 与生成
/// 答案；检索指标不受 QA 链影响。
#[test]
fn qa_judge_scores_normal() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let qa = qa_chat(&server);
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa),
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert!((q.score - 1.0).abs() < 1e-9, "judge 恒 1 → 满分：{q:?}");
        assert_eq!(q.n, ds.cases.len(), "n = 查询数（无 skip）");
        assert_eq!(q.judge_parse_fail, 0);
        assert_eq!(q.judge_model, "mock-judge-model");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"qa_judge\""), "报告含 qa_judge 键");
        // 请求形状：串行循环 → 每查询 gen(256)/judge(8) 交替
        let chats = chat_calls(&server).await;
        assert_eq!(chats.len(), 2 * ds.cases.len(), "每查询生成 + 判分两次");
        for (i, r) in chats.iter().enumerate() {
            let v: serde_json::Value = r.body_json().expect("chat body JSON");
            let system = v["messages"][0]["content"].as_str().unwrap();
            let user = v["messages"][1]["content"].as_str().unwrap();
            if i % 2 == 0 {
                assert_eq!(system, QA_SYSTEM_PROMPT, "生成调用 prompt 锚");
                assert_eq!(
                    v["max_tokens"],
                    serde_json::json!(QA_GEN_MAX_TOKENS),
                    "生成 max_tokens 256"
                );
                assert!(
                    user.contains(&ds.cases[i / 2].query),
                    "生成 user 含查询：{user}"
                );
                assert!(user.contains("mock body"), "生成 user 含检索上下文正文");
            } else {
                assert_eq!(system, JUDGE_SYSTEM_PROMPT, "judge 调用 prompt 锚");
                assert_eq!(
                    v["max_tokens"],
                    serde_json::json!(JUDGE_MAX_TOKENS),
                    "judge max_tokens 8"
                );
                let gold = ds.cases[i / 2].answer.as_deref().unwrap();
                assert!(user.contains(gold), "judge user 含 gold answer：{user}");
                assert!(user.contains("ans"), "judge user 含生成答案：{user}");
            }
        }
        // 检索指标不受 QA 链影响（hits = echo ids → recall@5 = 1.0）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
    });
}

/// 测③（M29 judge 非法输出）：首查询 judge 回 "1"、次查询回 "垃圾" →
/// 非法项按 0 计 + judge_parse_fail=1，score = 0.5（n 仍 = 查询数，
/// 非法不剔分母）。
#[test]
fn qa_judge_parse_fail_counts_zero() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string(), "垃圾".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 2);
        assert_eq!(q.judge_parse_fail, 1, "非法输出计数不静默");
        assert!(
            (q.score - 0.5).abs() < 1e-9,
            "1 分 + 0 分（非法按 0）：{q:?}"
        );
    });
}

/// 测③b（M91 T8e QA 生成空 content 单问重试/跳过）：mock 生成到达序
/// 空→好（问 1 重试成功）、空→空（问 2 重试仍空），judge 恒 "1" →
/// 问 1 重试成功进分母（judge 收到重试后的正文）；问 2 两次全空 →
/// 跳过（无 Err 不炸整评测、n 减一、无该问 judge 调用、usage 不
/// 累计空重试）；每问至多一次重试；两汇总行格式锁；检索打分照常。
#[test]
fn qa_gen_empty_content_retry_and_skip() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        // 生成到达序：问 1 空 → 重试好；问 2 空 → 重试仍空（跳过）
        mount_chat_qa_gen_seq(
            &server,
            vec![
                String::new(),
                "ans".to_string(),
                String::new(),
                String::new(),
            ],
            "1",
        )
        .await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap(); // 两次全空不炸整评测（原 fail-fast 崩点）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 1, "跳过问不进 QA 分母（n 减一）：{q:?}");
        assert_eq!(q.judge_parse_fail, 0);
        assert!((q.score - 1.0).abs() < 1e-9, "进分母问照常判分：{q:?}");
        // 请求形状：gen(空)+gen(ans)+judge | gen(空)+gen(空)——每问
        // 至多一次重试，跳过问无 judge 调用（无第三次重试）
        let chats = chat_calls(&server).await;
        let systems: Vec<String> = chats
            .iter()
            .map(|r| {
                let v: serde_json::Value = r.body_json().expect("chat body JSON");
                v["messages"][0]["content"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(
            systems,
            vec![
                QA_SYSTEM_PROMPT.to_string(),
                QA_SYSTEM_PROMPT.to_string(),
                JUDGE_SYSTEM_PROMPT.to_string(),
                QA_SYSTEM_PROMPT.to_string(),
                QA_SYSTEM_PROMPT.to_string(),
            ],
            "重试一次封顶；跳过问无 judge 调用"
        );
        // judge 收到的是问 1 重试后的正文（空首答不进判分）
        let judge_body: serde_json::Value = chats[2].body_json().expect("judge body JSON");
        assert!(
            judge_body["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("ans"),
            "judge user 含重试后的生成答案"
        );
        // 检索指标不受 QA 链影响（两问都照常打分；hits = echo ids）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        // 两汇总行格式锁（重试提示 / 跳过计数）
        assert_eq!(
            qa_gen_retry_note("唯一正文编号"),
            "note: qa-judge gen empty content, retrying once (query \"唯一正文编号\")"
        );
        assert_eq!(
            qa_gen_empty_skip_line(2),
            "qa-judge: 2 queries skipped (empty content after retry)"
        );
    });
}

/// 测④（M29 前置校验）：数据集 queries 无 answer + --qa-judge 开 →
/// 明确报错（文案含 "answer"），评测不跑（零播种零检索）。
#[test]
fn qa_judge_without_answer_errors() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(4); // 无 answer（synth 形态同）
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let err = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("answer"), "文案含 answer 字样：{msg}");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "POST", "/api/memories"),
            0,
            "校验失败不得播种"
        );
        assert_eq!(
            count_requests(&reqs, "GET", "/api/search"),
            0,
            "校验失败不得进打分"
        );
    });
}

/// M29 T1 fix（缺 answer 的 QA 跳过语义）：LOCOMO 原始 444 条 qa 无
/// answer（adversarial 类数据本性）——部分缺失时缺 answer 查询跳过
/// QA 链（不进 QA 分母、chat 零调用），检索打分照常（两查询都进
/// recall 分母）；有 answer 查询照常生成/判分。
#[test]
fn qa_judge_partial_no_answer_skips_qa_not_retrieval() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let mut ds = dataset_n(4); // 2 查询
        ds.cases[0].answer = Some("gold-0".to_string());
        // cases[1] 无 answer → QA 链跳过
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap();
        // QA 只跑 cases[0]：n=1、满分、零 parse fail
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 1, "缺 answer 查询不进 QA 分母：{q:?}");
        assert!((q.score - 1.0).abs() < 1e-9);
        assert_eq!(q.judge_parse_fail, 0);
        // 检索打分两查询照常（echo ids → all.n=2、recall@5=1.0）
        assert_eq!(report.subsets.all.n, 2, "检索打分不受 QA skip 影响");
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        // chat 只发生在有 answer 的查询：1 × (gen + judge)
        assert_eq!(
            chat_calls(&server).await.len(),
            2,
            "缺 answer 查询零 chat 调用"
        );
        // skip 计数行格式（stderr；libtest 捕获不可断，构造函数锁）
        assert_eq!(qa_skip_line(1), "qa-judge: 1 queries skipped (no answer)");
    });
}

/// 零漂移锁（M29）：旗标关（qa=None）→ 报告 JSON 逐字节不含 qa_judge
/// 键（serde skip_serializing_if）。
#[test]
fn qa_judge_flag_off_report_json_has_no_key() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(report.qa_judge.is_none());
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("qa_judge"), "缺省报告零漂移：{json}");
        // M37 per_query 同锁：键在 qa_judge 块内，块不在键不在
        assert!(
            !json.contains("per_query"),
            "per_query 随 qa_judge 缺席：{json}"
        );
    });
}

/// chat 配置解析（控制者裁定：LINGTAI_EVAL_EXTRA_TOML 同源 [llm.chat]）：
/// 缺 env 内容 / 无 chat 段 → 报错文案含 LINGTAI_EVAL_EXTRA_TOML 与
/// [llm.chat] 指引；合法段全键解析且未知节忽略；坏 TOML 报错。
/// 纯函数注入字符串（不写 LINGTAI_EVAL_EXTRA_TOML env——R2 竞态教训）。
#[test]
fn qa_chat_cfg_guidance_and_parse() {
    for bad in ["", "   ", "[search]\nrrf_k = 60\n"] {
        let err = qa_chat_cfg(bad).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("LINGTAI_EVAL_EXTRA_TOML"), "指 env：{msg}");
        assert!(msg.contains("[llm.chat]"), "指配置段：{msg}");
    }
    let cfg = qa_chat_cfg(
        "[llm.chat]\nbase_url = \"http://127.0.0.1:8000/v1\"\nmodel = \"qwen3-32b\"\n\
             api_key = \"sk-x\"\nenable_thinking = false\n\n[search]\nrrf_k = 60\n",
    )
    .unwrap();
    assert_eq!(cfg.base_url, "http://127.0.0.1:8000/v1");
    assert_eq!(cfg.model, "qwen3-32b");
    assert_eq!(cfg.api_key.as_deref(), Some("sk-x"));
    assert_eq!(cfg.enable_thinking, Some(false), "思考模式透传");
    assert!(qa_chat_cfg("[llm.chat\nbroken").is_err(), "坏 TOML 报错");
}

/// answer 前置守卫 + judge 解析三态 + 上下文拼接 + 进度行格式的纯函数锁。
#[test]
fn qa_pure_helpers_locks() {
    // ensure_qa_answers（M29 T1 fix 语义）：有效 answer 为 0 才拒
    //（全缺/全空白）；部分缺失放行（缺 answer 查询走按查询 skip，
    // 见 qa_judge_partial_no_answer_skips_qa_not_retrieval）
    let mut ds = dataset_n(4); // 恒 2 查询
    let err = ensure_qa_answers(&ds).unwrap_err();
    assert!(format!("{err:#}").contains("answer"));
    for c in &mut ds.cases {
        c.answer = Some("a".to_string());
    }
    assert!(ensure_qa_answers(&ds).is_ok());
    ds.cases[0].answer = Some("  ".to_string());
    assert!(
        ensure_qa_answers(&ds).is_ok(),
        "部分空白放行（skip 语义）——另一查询仍有效"
    );
    ds.cases[1].answer = None;
    assert!(
        ensure_qa_answers(&ds).is_err(),
        "空白 + 缺失 = 0 条有效仍拒"
    );
    for c in &mut ds.cases {
        c.answer = None;
    }
    assert!(ensure_qa_answers(&ds).is_err(), "全缺仍拒（synth 形态）");

    // skip 计数行格式（eprintln 走 libtest 捕获，构造函数锁）
    assert_eq!(qa_skip_line(3), "qa-judge: 3 queries skipped (no answer)");

    // 上下文收窄提示行格式（--k max < 5 时；spec §12.25 注记）
    assert_eq!(
        qa_context_narrowed_note(3),
        "note: --k max < 5 → QA context narrowed to 3 hits"
    );

    // parse_judge 三态：严格 "0"/"1"（trim 后），其余按 0 + fail
    assert_eq!(parse_judge_form("1", false), (1.0, true));
    assert_eq!(parse_judge_form("0.8", true), (1.0, true));
    assert_eq!(parse_judge_form("0.3", true), (0.0, true));
    assert_eq!(parse_judge_form("垃圾", true), (0.0, false));
    assert_eq!(parse_judge_form(" 0\n", false), (0.0, true));
    assert_eq!(parse_judge_form("垃圾", false), (0.0, false));
    assert_eq!(parse_judge_form("1.", false), (0.0, false));
    assert_eq!(parse_judge_form("maybe correct", false), (0.0, false));

    // qa_context：前 QA_CONTEXT_TOP 条 title+body 拼接（title 缺省仅 body）
    let mk = |id: &str, title: Option<&str>, body: &str| MemoryDto {
        id: id.to_string(),
        type_: "episodic".to_string(),
        scope: "team:eng".to_string(),
        title: title.map(str::to_string),
        body: body.to_string(),
        confidence: 0.5,
        status: "active".to_string(),
        tags: vec![],
        sources: vec![],
        modified_at: "2026-11-21T00:00:00Z".to_string(),
        occurred_at: "2026-11-21T00:00:00Z".to_string(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        proposal_kind: None,
        proposal_target: None,
        extracted_ids: None,
    };
    let two = vec![mk("a", Some("T"), "B1"), mk("b", None, "B2")];
    assert_eq!(
        qa_context(&two, false, &[], QA_CONTEXT_TOP),
        "T\nB1\n---\nB2"
    );
    let seven: Vec<_> = (0..7)
        .map(|i| mk("x", None, &format!("body-{i}")))
        .collect();
    let ctx = qa_context(&seven, false, &[], QA_CONTEXT_TOP);
    for i in 0..QA_CONTEXT_TOP {
        assert!(ctx.contains(&format!("body-{i}")), "top-5 内：{ctx}");
    }
    assert!(!ctx.contains("body-5"), "第 6 条不进上下文：{ctx}");
    assert!(!ctx.contains("body-6"), "第 7 条不进上下文：{ctx}");

    // M33/M35 --qa-context-date：每条证据块前缀 [YYYY-MM-DD]（M35 起
    // 日期源 = 事件时间回溯结果，dates 与命中窗口平行——title 条前缀
    // 在整个 title+body 块之前；None = 该条无前缀不猜日期）
    let ds = |a: Option<&str>, b: Option<&str>| [a.map(str::to_string), b.map(str::to_string)];
    assert_eq!(
        qa_context(
            &two,
            true,
            &ds(Some("2026-03-15"), Some("2026-03-16")),
            QA_CONTEXT_TOP
        ),
        "[2026-03-15] T\nB1\n---\n[2026-03-16] B2",
        "逐命中独立日期前缀"
    );
    assert_eq!(
        qa_context(&two, true, &ds(None, Some("2026-03-16")), QA_CONTEXT_TOP),
        "T\nB1\n---\n[2026-03-16] B2",
        "无日期命中不加前缀（不猜日期）"
    );
    // 旗标关：dates 不参与（零漂移）
    assert_eq!(
        qa_context(&two, false, &ds(Some("2026-03-15"), None), QA_CONTEXT_TOP),
        "T\nB1\n---\nB2"
    );

    // M35 汇总行格式（eprintln 走 libtest 捕获，构造函数锁）
    assert_eq!(
        qa_context_date_skip_line(3),
        "qa-context-date: 3 hits without event date"
    );

    // 进度行格式（eprintln 走 libtest 捕获，构造函数锁）
    assert_eq!(qa_progress_line(100, 250), "qa-judge: 100/250 done");
}

// ---- M33 Task 1：--qa-context-date（QA 上下文日期前缀）+ by_subset 分层 ----

/// 测①（R-M33-5：分层随 --qa-judge 恒出、日期仍旗标控）：context_date
/// 关 + --qa-judge 开 → 生成调用捕获的 user prompt 无 `[YYYY-MM-DD]`
/// 日期前缀（hits 明明带 modified_at），而 by_subset **在**（分层是
/// qa_judge 报告面的 additive 键，不挂日期旗标——base/rerank 臂无
/// 日期前缀也拿得到 cat2 分层对照）。零漂移锁 = qa 关时 qa_judge 键
/// 整体不出的 M29 缺省报告断言（不受本测影响）。
#[test]
fn qa_context_date_off_no_prefix_but_by_subset_present() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let mut ds = dataset_with_answers(4);
        // 首查询挂 cat2 子集（分层桶有实料可断；次查询仍无 subset 哨兵）
        ds.cases[0].subset = "cat2".to_string();
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)), // context_date 关（缺省）
        )
        .await
        .unwrap();
        // 生成 user 无日期前缀：hits 的 modified_at（2026-11-21）不出现
        for (i, r) in chat_calls(&server).await.iter().enumerate() {
            if i % 2 == 0 {
                let v: serde_json::Value = r.body_json().expect("chat body JSON");
                let user = v["messages"][1]["content"].as_str().unwrap();
                assert!(!user.contains("2026-11-21"), "旗标关不得有日期：{user}");
                assert!(!user.contains('['), "旗标关上下文无前缀语法：{user}");
            }
        }
        // M35 零漂移锁：旗标关不得发回溯请求（--qa-context-date 独占
        // 回溯通道开关）
        let reqs = server.received_requests().await.unwrap();
        assert!(
            reqs.iter()
                .all(|r| !r.url.path().starts_with("/api/transcripts/")),
            "旗标关零回溯调用"
        );
        // 报告：qa_judge 在且 by_subset 在（R-M33-5：分层随 --qa-judge
        // 恒出）——cat2 桶 1.0/1，无 subset 查询不进桶
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
        let cat2 = by.get("cat2").expect("cat2 桶（旗标关也在）");
        assert!((cat2.score - 1.0).abs() < 1e-9, "cat2 score：{cat2:?}");
        assert_eq!(cat2.n, 1);
        assert!(
            !by.contains_key(SUBSET_DEFAULT),
            "无 subset 查询不进桶：{by:?}"
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"qa_judge\""), "qa_judge 键在：{json}");
        assert!(json.contains("\"by_subset\""), "by_subset 键在：{json}");
    });
}

/// 测②（M33 旗标开；M35 日期源事件时间化）：生成 user 每条命中前缀
/// `[YYYY-MM-DD] `——日期取各命中 `lt:t:` 指针回溯的 transcript `at`
/// 日期面（逐命中独立；modified_at 统一放在不同日期 2026-11-21——
/// 其不出现即证前缀不来自行回写时间）；by_subset 按 subset 分桶累计
/// （cat2 两查询判 1/0 → score 0.5、n 2；cat1 一查询 → 1.0/1）；无
/// subset 查询（外部缺省 = SUBSET_DEFAULT 哨兵）不进桶但进总分母。
#[test]
fn qa_context_date_on_prefixes_and_by_subset() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 4 语料 / 4 查询：cat2 ×2、cat1 ×1、无 subset ×1（全带 answer）
        let ds = Dataset {
            turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
            memories: (0..4)
                .map(|i| MemSeed {
                    type_: "episodic",
                    title: None,
                    body: format!("m33-body-{i:03}：temporal 语料编号 {i:03}。"),
                    tags: vec![],
                })
                .collect(),
            cases: vec![
                CaseSeed {
                    query: "m33 查询 cat2 甲".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![0],
                    answer: Some("g0".to_string()),
                },
                CaseSeed {
                    query: "m33 查询 cat2 乙".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![1],
                    answer: Some("g1".to_string()),
                },
                CaseSeed {
                    query: "m33 查询 cat1".to_string(),
                    subset: "cat1".to_string(),
                    gold: vec![2],
                    answer: Some("g2".to_string()),
                },
                CaseSeed {
                    query: "m33 查询 无subset".to_string(),
                    subset: SUBSET_DEFAULT.to_string(), // 外部缺省哨兵 = 无 subset
                    gold: vec![3],
                    answer: Some("g3".to_string()),
                },
            ],
        };
        // M35：命中带互异 lt:t: 指针 + personal scope（owner 反解可达）；
        // modified_at 统一放 2026-11-21（与事件时间不同——不出现即证
        // 日期源已切换）
        let hash_of = |i: usize| match i {
            0 | 2 => "aaaaaaaaaaaaaaaa",
            1 => "bbbbbbbbbbbbbbbb",
            _ => "cccccccccccccccc",
        };
        let hits: Vec<_> = ds
            .memories
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut v = dto_json(&echo_id(&m.body));
                v["scope"] = serde_json::json!("personal:default");
                v["sources"] = serde_json::json!([format!("lt:t:mac:s-1:{}", hash_of(i))]);
                v["modified_at"] = serde_json::json!("2026-11-21T00:00:00Z");
                v
            })
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        // 回溯 mock：三指针 → 互异 at（事件时间三日期）
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
            "2026-03-15T09:00:00Z",
        )
        .await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
            "2026-03-16T10:30:00Z",
        )
        .await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:cccccccccccccccc",
            "2026-03-17T23:59:59Z",
        )
        .await;
        // judge 按查询序（串行链）：cat2甲=1、cat2乙=0、cat1=1、无subset=1
        mount_chat_qa(
            &server,
            "ans",
            vec![
                "1".to_string(),
                "0".to_string(),
                "1".to_string(),
                "1".to_string(),
            ],
        )
        .await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "external",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat_opts(&server, true, false, false)), // M33 旗标开
        )
        .await
        .unwrap();
        // 总分母含无 subset 查询：(1+0+1+1)/4 = 0.75
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 4);
        assert!((q.score - 0.75).abs() < 1e-9, "总分母含 nosub：{q:?}");
        // by_subset：cat2 0.5/2、cat1 1.0/1；无 SUBSET_DEFAULT 桶
        let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
        assert_eq!(by.len(), 2, "只 cat2/cat1 两桶：{by:?}");
        let cat2 = by.get("cat2").expect("cat2 桶");
        assert!((cat2.score - 0.5).abs() < 1e-9, "cat2 score：{cat2:?}");
        assert_eq!(cat2.n, 2);
        let cat1 = by.get("cat1").expect("cat1 桶");
        assert!((cat1.score - 1.0).abs() < 1e-9, "cat1 score：{cat1:?}");
        assert_eq!(cat1.n, 1);
        assert!(
            !by.contains_key(SUBSET_DEFAULT),
            "无 subset 查询不进桶：{by:?}"
        );
        // 报告 JSON 含 by_subset 键与桶名
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"by_subset\""), "by_subset 键在：{json}");
        assert!(json.contains("\"cat2\""), "桶名进 JSON：{json}");
        // 生成 user：每条命中前缀 [YYYY-MM-DD] + 体文（三事件日期各自
        // 出现）；modified_at 日期（2026-11-21）不出现——日期源是事件时间
        for u in gen_users(&server).await {
            assert!(u.contains("[2026-03-15] mock body"), "前缀+体文：{u}");
            assert!(u.contains("[2026-03-16] mock body"), "逐命中日期：{u}");
            assert!(u.contains("[2026-03-17] mock body"), "逐命中日期：{u}");
            assert!(!u.contains("2026-11-21"), "行回写时间不得进前缀：{u}");
        }
    });
}

// ---- --qa-context-date 日期源事件时间化（回溯三态） ----

/// 回溯三态参数化（批 14 T5 表驱动化：旧三测断言并集逐行迁移）：
/// 回溯成功 → 事件时间前缀 / 无指针 → 不回表不猜日期 / 回溯 missing
/// → 不猜日期不回落。共同铁则：modified_at 日期（2026-11-21 统一放
/// hits）恒不出现——证日期源是事件时间而非行回写时间。
#[test]
fn qa_context_date_backtrack_three_states_table_driven() {
    /// sources 形态：Lt = `lt:t:` 指针（可回溯）；File = 非 transcript
    /// 指针（不可回溯）。
    /// 回溯端点形态：Exact = 200 + exact + at；Missing = 200 +
    /// status=missing；端点形态为 None 且 sources=File → 零回溯请求。
    #[derive(Clone, Copy)]
    enum Sources {
        Lt,
        File,
    }
    #[derive(Clone, Copy)]
    enum Endpoint {
        Exact,
        Missing,
    }
    struct Row {
        label: &'static str,
        sources: Sources,
        endpoint: Option<Endpoint>,
        /// 生成 user 应含的事件时间前缀+体文（回溯成功行）
        expect_event_prefix: Option<&'static str>,
        /// 无前缀语法断言（`[` 不出现——不猜日期）
        expect_no_prefix_syntax: bool,
        /// 回溯端点零请求断言（无指针行：不回表）
        expect_zero_backtrack_requests: bool,
    }
    let cases = [
        // 测①（回溯成功 → 事件时间）：两层时间错位的修正面
        Row {
            label: "回溯成功→事件时间",
            sources: Sources::Lt,
            endpoint: Some(Endpoint::Exact),
            expect_event_prefix: Some("[2026-03-15] mock body"),
            expect_no_prefix_syntax: false,
            expect_zero_backtrack_requests: false,
        },
        // 测②（无指针 → 无前缀）：不回表（零请求）、不猜日期、不回落
        Row {
            label: "无指针→无前缀",
            sources: Sources::File,
            endpoint: None,
            expect_event_prefix: None,
            expect_no_prefix_syntax: true,
            expect_zero_backtrack_requests: true,
        },
        // 测③（回溯 missing → 无前缀）：会话无行（200 + missing）
        Row {
            label: "回溯missing→无前缀",
            sources: Sources::Lt,
            endpoint: Some(Endpoint::Missing),
            expect_event_prefix: None,
            expect_no_prefix_syntax: true,
            expect_zero_backtrack_requests: false,
        },
    ];
    const PTR: &str = "lt:t:mac:s-1:aaaaaaaaaaaaaaaa";
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for case in &cases {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| {
                    let mut v = dto_json(&echo_id(&m.body));
                    // 无指针行不加 scope（旧行为原样：owner 反解面仅
                    // 指针行需要）；指针行 personal scope（owner 反解可达）
                    if matches!(case.sources, Sources::Lt) {
                        v["scope"] = serde_json::json!("personal:default");
                    }
                    v["sources"] = serde_json::json!([match case.sources {
                        Sources::Lt => PTR,
                        Sources::File => "lt:file:x.md",
                    }]);
                    v
                })
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            match case.endpoint {
                Some(Endpoint::Exact) => {
                    mount_transcript_at_for(&server, PTR, "2026-03-15T09:00:00Z").await;
                }
                Some(Endpoint::Missing) => {
                    // 回溯端点恒回 200 + status=missing（内容键缺席）
                    Mock::given(method("GET"))
                        .and(path_regex(r"^/api/transcripts/"))
                        .respond_with(
                            ResponseTemplate::new(200)
                                .set_body_json(serde_json::json!({"status": "missing"})),
                        )
                        .mount(&server)
                        .await;
                }
                None => {}
            }
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            eval_body(
                &mock_backend(&server),
                &ds,
                "external",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, true, false, false)),
            )
            .await
            .unwrap();
            let users = gen_users(&server).await;
            if case.expect_event_prefix.is_some() {
                assert!(!users.is_empty(), "{}：QA 链应有生成调用", case.label);
            }
            for u in &users {
                if let Some(prefix) = case.expect_event_prefix {
                    assert!(u.contains(prefix), "{}：事件时间前缀：{u}", case.label);
                }
                if case.expect_no_prefix_syntax {
                    assert!(!u.contains('['), "{}：不加前缀：{u}", case.label);
                }
                assert!(
                    !u.contains("2026-11-21"),
                    "{}：modified_at 日期不得出现：{u}",
                    case.label
                );
            }
            if case.expect_zero_backtrack_requests {
                let reqs = server.received_requests().await.unwrap();
                assert!(
                    reqs.iter()
                        .all(|r| !r.url.path().starts_with("/api/transcripts/")),
                    "{}：不得发回溯请求（owner 反解失败同款零请求）",
                    case.label
                );
            }
        }
    });
}

// ---- M36 Task 2：--qa-bootstrap-context（A3-1 消费层分层模拟） ----

/// M36 测试 dto：id + type + body 可指定（上下文顺序 / type 过滤面的
/// 断言锚——[`dto_json`] 的 body 恒 "mock body" 不可区分）。
fn dto_typed(id: &str, type_: &str, body: &str) -> serde_json::Value {
    let mut v = dto_json(id);
    v["type"] = serde_json::json!(type_);
    v["body"] = serde_json::json!(body);
    v
}

/// [`dto_typed`] 的 Rust 形态（合并语义纯函数测试直接喂 MemoryDto）。
fn dto_of(id: &str, body: &str) -> MemoryDto {
    serde_json::from_value(dto_typed(id, "episodic", body)).unwrap()
}

/// M36 组合路径测试 dto：[`dto_typed`] + personal scope + `lt:t:` 指针
///（--qa-context-date 回溯可达——事件日期前缀的断言锚）。
fn dto_with_pointer(id: &str, type_: &str, body: &str, ptr: &str) -> serde_json::Value {
    let mut v = dto_typed(id, type_, body);
    v["scope"] = serde_json::json!("personal:default");
    v["sources"] = serde_json::json!([ptr]);
    v
}

/// M36 /api/search 的 type 分派 mock（`with_priority(1)` 盖过
/// [`mount_eval_surface`] 的通用 search mock——wiremock 同优先级先挂
/// 者胜）：`type=user` → user 命中集、`type=semantic` → semantic 命中
/// 集、无 type 参数 → main 命中集（主路）。
async fn mount_search_by_type(
    server: &MockServer,
    main: Vec<serde_json::Value>,
    user: Vec<serde_json::Value>,
    semantic: Vec<serde_json::Value>,
) {
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .respond_with(move |req: &MockRequest| {
            let q = req.url.query().unwrap_or_default();
            let hits = if q.contains("type=user") {
                &user
            } else if q.contains("type=semantic") {
                &semantic
            } else {
                &main
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "hits": hits }))
        })
        // priority 1 盖过 mount_eval_surface 的通用 search mock
        //（wiremock 同优先级先挂者胜，with_priority 挂在 Mock 上）
        .with_priority(1)
        .mount(server)
        .await;
}

/// /api/search 请求里指定 type 参数的计数（type 过滤调用面的形状锁）。
fn count_search_with_type(reqs: &[MockRequest], type_: &str) -> usize {
    reqs.iter()
        .filter(|r| {
            r.method.as_str() == "GET"
                && r.url.path() == "/api/search"
                && r.url
                    .query()
                    .unwrap_or_default()
                    .contains(&format!("type={type_}"))
        })
        .count()
}

/// 测①（M36 旗标开）：每 QA 查询主检索后追加两路 type 过滤检索
/// （type=user / type=semantic 各一次、limit=3——wire 形状锁）；前置
/// 命中按 id 去重（user 路位次保留，semantic 路与主路的重叠 id 删）
/// 后**前置于**主路命中进 QA 上下文（顺序锁：user 路 → semantic 路 →
/// 主路）；检索打分不受前置路影响（ranked = 主路序——merged 序若
/// 泄漏进打分，MRR 从 2/3 掉到 0.35，可判别）；报告
/// qa_judge.bootstrap_context = true。
#[test]
fn qa_bootstrap_context_on_prepends_and_dedups() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 4 语料（echo ids E0..E3）/ 2 查询（gold [0,1] / [2]，全带
        // answer → 都进 QA 链）
        let ds = dataset_with_answers(4);
        let (e0, e1, e2) = (
            echo_id(&ds.memories[0].body),
            echo_id(&ds.memories[1].body),
            echo_id(&ds.memories[2].body),
        );
        // 主路：E0/E1/E2（body 可区分——只有 ids 进打分，进上下文的
        // 是 dto body）；user 路：boot-user-A + E0（与主路重叠）；
        // semantic 路：boot-sem-C + E0（再重叠——路间去重面）。
        // 合并窗 = [boot-user-A, E0(user 路 body), boot-sem-C, E1, E2]
        let main = vec![
            dto_typed(&e0, "episodic", "main-body-0"),
            dto_typed(&e1, "episodic", "main-body-1"),
            dto_typed(&e2, "episodic", "main-body-2"),
        ];
        let user = vec![
            dto_typed("boot-user-A", "user", "user 高层画像 A"),
            dto_typed(&e0, "user", "E0 用户层复述"),
        ];
        let semantic = vec![
            dto_typed("boot-sem-C", "semantic", "semantic 机制结论 C"),
            dto_typed(&e0, "semantic", "E0 语义层复述"),
        ];
        let server = MockServer::start().await;
        mount_eval_surface(&server, main.clone(), 0).await;
        mount_search_by_type(&server, main, user, semantic).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat_opts(&server, false, true, false)), // M36 旗标开
        )
        .await
        .unwrap();
        // 请求形状：两查询各发 user / semantic 路一次（limit=3）；
        // 无 type 的主路检索 = 查询 2 + scope 探针 1
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(count_search_with_type(&reqs, "user"), 2, "user 路/查询一次");
        assert_eq!(
            count_search_with_type(&reqs, "semantic"),
            2,
            "semantic 路/查询一次"
        );
        for r in reqs.iter().filter(|r| {
            r.method.as_str() == "GET"
                && r.url.path() == "/api/search"
                && r.url.query().unwrap_or_default().contains("type=")
        }) {
            assert!(
                r.url.query().unwrap_or_default().contains("limit=3"),
                "前置路 top-3：{:?}",
                r.url.query()
            );
        }
        assert_eq!(
            reqs.iter()
                .filter(|r| {
                    r.method.as_str() == "GET"
                        && r.url.path() == "/api/search"
                        && !r.url.query().unwrap_or_default().contains("type=")
                })
                .count(),
            ds.cases.len() + 1,
            "主路检索照常 = 查询数 + scope 探针"
        );
        // 上下文顺序 + 去重：user 路 → E0（user 路 body——重叠 id 保
        // 前置位）→ semantic 路 → 主路剩余（E0 主路位删除 →
        // main-body-0 不出现；路间重复 → 语义层复述不出现）
        let users = gen_users(&server).await;
        assert_eq!(users.len(), ds.cases.len(), "每 QA 查询一次生成调用");
        for u in &users {
            let pos = |needle: &str| {
                u.find(needle)
                    .unwrap_or_else(|| panic!("{needle} 不在：{u}"))
            };
            assert!(
                pos("user 高层画像 A") < pos("E0 用户层复述"),
                "user 路在前：{u}"
            );
            assert!(
                pos("E0 用户层复述") < pos("semantic 机制结论 C"),
                "semantic 路次之：{u}"
            );
            assert!(
                pos("semantic 机制结论 C") < pos("main-body-1"),
                "主路剩余垫后：{u}"
            );
            assert_eq!(
                u.matches("E0 用户层复述").count(),
                1,
                "重叠 id 只保前置位一份：{u}"
            );
            assert!(!u.contains("main-body-0"), "主路重叠位删除：{u}");
            assert!(!u.contains("E0 语义层复述"), "路间重复去重：{u}");
        }
        // 检索打分不受影响：ranked = 主路 [E0,E1,E2]——q1 首位 gold
        // （MRR 1.0）、q2 gold 第 3 位（1/3）→ all MRR = 2/3；若合并窗
        // 泄漏进 ranked，首 gold 位移（0.5 / 0.2 → 均值 0.35）即露馅
        let all = &report.subsets.all;
        assert!(
            (all.mrr - 2.0 / 3.0).abs() < 1e-9,
            "主路序打分：{}",
            all.mrr
        );
        let r5 = all.recall_by_k.iter().find(|r| r.k == 5).unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "recall 照常：{}", r5.recall);
        // 报告键：qa_judge.bootstrap_context = true（additive，旗标开才出）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.bootstrap_context, Some(true));
        assert_eq!(q.n, ds.cases.len(), "QA 分母照常");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"bootstrap_context\""), "键进 JSON：{json}");
    });
}

/// 测②（M36 旗标关 = 零漂移）：--qa-judge 开而 bootstrap 关 → 零
/// type 过滤检索调用（/api/search 无一带 type 参数）、报告无
/// bootstrap_context 键（additive 键只在旗标开出现）。
#[test]
fn qa_bootstrap_context_off_zero_new_calls_or_keys() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)), // bootstrap 关（缺省）
        )
        .await
        .unwrap();
        let reqs = server.received_requests().await.unwrap();
        assert!(
            count_search_with_type(&reqs, "user") == 0
                && count_search_with_type(&reqs, "semantic") == 0,
            "旗标关零 type 过滤调用"
        );
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert!(q.bootstrap_context.is_none(), "旗标关无 additive 键");
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("bootstrap_context"), "报告零新键：{json}");
    });
}

/// 测①′（M36 T2 fix Low-1：组合路径）：--qa-bootstrap-context 与
/// --qa-context-date 同开——日期回溯窗吃**合并后**窗口：前置路命中
///（带 `lt:t:` 指针）也拿事件日期前缀（回溯窗若退回主路窗口，前置
/// 路命中不在主路 → 前缀整体消失——本测即红，防接线回退）；主路
/// 命中（无指针）无前缀；两路 type 过滤调用在组合下照发。
#[test]
fn qa_bootstrap_context_combined_with_context_date() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询全带 answer
        // 主路：echo-id 命中、无指针 → 无日期前缀（前缀只可能来自前置路）
        let main: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        // 前置路：互异指针（personal scope 可回溯）+ 互异事件日期
        let user = vec![dto_with_pointer(
            "boot-user-A",
            "user",
            "user 高层画像 A",
            "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
        )];
        let semantic = vec![dto_with_pointer(
            "boot-sem-C",
            "semantic",
            "semantic 机制结论 C",
            "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
        )];
        let server = MockServer::start().await;
        mount_eval_surface(&server, main.clone(), 0).await;
        mount_search_by_type(&server, main, user, semantic).await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
            "2026-03-15T09:00:00Z",
        )
        .await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
            "2026-03-16T10:30:00Z",
        )
        .await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat_opts(&server, true, true, false)), // 两旗标同开
        )
        .await
        .unwrap();
        // 组合不挤掉 bootstrap 面：两路 type 过滤调用照发（每查询一次）
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_search_with_type(&reqs, "user"),
            ds.cases.len(),
            "user 路在组合下照发"
        );
        assert_eq!(
            count_search_with_type(&reqs, "semantic"),
            ds.cases.len(),
            "semantic 路在组合下照发"
        );
        // 合并窗口上的日期前缀：前置路命中带 [事件日期] 前缀（日期窗
        // 吃合并窗口的直接证据）；主路命中（无指针）无前缀、不回落
        // modified_at
        let users = gen_users(&server).await;
        assert_eq!(users.len(), ds.cases.len(), "每 QA 查询一次生成调用");
        for u in &users {
            assert!(
                u.contains("[2026-03-15] user 高层画像 A"),
                "user 路命中的日期前缀：{u}"
            );
            assert!(
                u.contains("[2026-03-16] semantic 机制结论 C"),
                "semantic 路命中的日期前缀：{u}"
            );
            assert!(
                u.find("user 高层画像 A") < u.find("mock body"),
                "前置路命中在主路命中前：{u}"
            );
            assert!(!u.contains("] mock body"), "无指针主路不加前缀：{u}");
            assert!(!u.contains("2026-11-21"), "不回落 modified_at：{u}");
        }
        // 报告两读数面共存：bootstrap_context 键在场（context_date 无
        // 独立报告键——by_subset 恒出不受两旗标控）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.bootstrap_context, Some(true));
    });
}

/// 测③（M36 合并语义纯函数锁）：前置路内部去重保先到（user 位次在
/// semantic 前——同 id 异 body 时保 user 路的那份）；主路重叠 id 删除
/// （前置位优先）；无重叠时前置于主路原样衔接。
#[test]
fn merge_bootstrap_hits_dedup_and_prepend() {
    let a = dto_of("a", "A");
    let b_user = dto_of("b", "B-user");
    let b_sem = dto_of("b", "B-sem");
    let c = dto_of("c", "C");
    let b_main = dto_of("b", "B-main");
    let d = dto_of("d", "D");
    let merged = merge_bootstrap_hits(
        &[a.clone(), b_user.clone(), b_sem, c.clone()],
        &[b_main, d.clone()],
    );
    let ids: Vec<&str> = merged.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "b", "c", "d"], "去重 + 前置 + 主路衔接");
    assert_eq!(merged[1].body, "B-user", "重叠 id 保留先到（user 路位次）");
    // 空前置路 = 主路原样（旗标开的空命中退化面）
    let only_main = merge_bootstrap_hits(&[], &[a, c]);
    assert_eq!(only_main.len(), 2);
}

// ---- M37 Task 2：qa_judge.per_query 逐查询分数（R-M37-3；M38 改 opt-in） ----

/// 测①（M37 R-M37-3；M38 起改双开形态）：--qa-judge --qa-per-query
/// 双开 → 报告含 per_query 数组——长度 = n（进 QA 链查询数）；HTTP
/// 400 skip 的 idx 缺席（idx = dataset.queries 下标，事后 join 按它
/// 对齐源 dataset 行）；parse fail 条目 score=0.0（与总分「非法输出
/// 按 0 计不剔分母」同口径）；subset 值与 by_subset 键一致（无
/// subset = SUBSET_DEFAULT 哨兵原样记录——by_subset 桶不收，本数组
/// 照记，分母与总分 n 同口径）；JSON 字段形状 idx/subset/score。
/// 旗标关 = 无键由 qa_judge_flag_off_report_json_has_no_key 锁；
/// 仅 --qa-judge（per_query 缺省关）无键由
/// qa_per_query_opt_in_off_report_json_has_no_key 锁（M38）。
#[test]
fn qa_per_query_scores_in_report() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 4 查询：idx0 cat2 判 1；idx1 cat2 检索 400 → skip（下标缺席）；
        // idx2 cat1 judge 回 "垃圾" → parse fail 按 0 计；idx3 无 subset
        // （哨兵）判 0
        let ds = Dataset {
            turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
            memories: (0..4)
                .map(|i| MemSeed {
                    type_: "episodic",
                    title: None,
                    body: format!("m37-body-{i:03}：per-query 分数语料编号 {i:03}。"),
                    tags: vec![],
                })
                .collect(),
            cases: vec![
                CaseSeed {
                    query: "m37 查询 cat2 甲".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![0],
                    answer: Some("g0".to_string()),
                },
                CaseSeed {
                    query: "m37 查询 cat2 乙 10:30".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![1],
                    answer: Some("g1".to_string()),
                },
                CaseSeed {
                    query: "m37 查询 cat1".to_string(),
                    subset: "cat1".to_string(),
                    gold: vec![2],
                    answer: Some("g2".to_string()),
                },
                CaseSeed {
                    query: "m37 查询 无subset".to_string(),
                    subset: SUBSET_DEFAULT.to_string(), // 无 subset 哨兵
                    gold: vec![3],
                    answer: Some("g3".to_string()),
                },
            ],
        };
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        // idx1 检索 400（查询语法类 skip 面）：query_param 精确匹配 +
        // with_priority(1) 盖过 mount_eval_surface 的通用 search mock
        //（mount_search_by_type 同款手法）
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .and(query_param("q", &ds.cases[1].query))
            .respond_with(ResponseTemplate::new(400).set_body_string("query syntax"))
            .with_priority(1)
            .mount(&server)
            .await;
        // judge 按进链序（串行链）：idx0=1、idx2=垃圾（parse fail）、
        // idx3=0
        mount_chat_qa(
            &server,
            "ans",
            vec!["1".to_string(), "垃圾".to_string(), "0".to_string()],
        )
        .await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "external",
            &[5],
            "bm25",
            0,
            None,
            0,
            // M38 双开形态：--qa-judge --qa-per-query（per_query 旋钮开）
            None,
            Some(&qa_chat_opts(&server, false, false, true)),
        )
        .await
        .unwrap();
        // 进链 3 查询（400-skip 不进分母）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 3);
        // 长度 = n；idx 序 = 进链序（dataset 行序），400-skip 的 1 缺席
        let pq = q.per_query.as_ref().expect("双开 → per_query 在场");
        assert_eq!(pq.len(), q.n, "per_query 长度 = 进链查询数：{pq:?}");
        let idxs: Vec<usize> = pq.iter().map(|e| e.idx).collect();
        assert_eq!(idxs, vec![0, 2, 3], "400-skip 的 idx 缺席：{pq:?}");
        assert_eq!(report.dataset.skipped_queries, 1);
        // 数值与 subset：idx0 判 1 / idx2 parse fail 按 0 / idx3 判 0
        assert_eq!(pq[0].subset, "cat2");
        assert!((pq[0].score - 1.0).abs() < 1e-9, "idx0 满分：{pq:?}");
        assert_eq!(pq[1].subset, "cat1");
        assert_eq!(pq[1].score, 0.0, "parse fail 条目 score=0.0：{pq:?}");
        assert_eq!(q.judge_parse_fail, 1);
        assert_eq!(
            pq[2].subset, SUBSET_DEFAULT,
            "无 subset 哨兵原样记录：{pq:?}"
        );
        assert_eq!(pq[2].score, 0.0);
        // subset 值与 by_subset 键一致（哨兵不进桶但有实键必有桶）
        let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
        for e in pq {
            if e.subset != SUBSET_DEFAULT {
                assert!(by.contains_key(&e.subset), "{} 应有桶：{by:?}", e.subset);
            }
        }
        assert!(!by.contains_key(SUBSET_DEFAULT), "哨兵不进桶：{by:?}");
        // JSON 形状：per_query 数组，元素恰 idx/subset/score 三字段
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"per_query\""), "per_query 键在：{json}");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let arr = v["qa_judge"]["per_query"].as_array().expect("数组形态");
        assert_eq!(arr.len(), 3);
        for e in arr {
            let mut keys: Vec<&str> = e
                .as_object()
                .expect("对象元素")
                .keys()
                .map(|k| k.as_str())
                .collect();
            keys.sort_unstable();
            assert_eq!(keys, vec!["idx", "score", "subset"], "字段形状：{e}");
            assert!(e["idx"].is_u64(), "idx 数值型：{e}");
            assert!(e["subset"].is_string(), "subset 字符串：{e}");
            assert!(e["score"].is_number(), "score 数值型：{e}");
        }
    });
}

/// 测②（M38 opt-in 锁）：仅 --qa-judge（--qa-per-query 缺省关）→
/// 报告含 qa_judge 块但 **无 per_query 键**（收集链恒收集，构造门置
/// None + skip_serializing_if——体积面收窄的目的态，报告回到 M37 前
/// 形态）；其余 qa_judge 读数（score/n/by_subset）不受影响。
#[test]
fn qa_per_query_opt_in_off_report_json_has_no_key() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)), // 仅 --qa-judge（per_query 旋钮缺省关）
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert!(
            q.per_query.is_none(),
            "仅 --qa-judge → per_query None：{q:?}"
        );
        assert_eq!(q.n, ds.cases.len(), "其余 QA 读数不受影响");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"qa_judge\""), "qa_judge 块在：{json}");
        assert!(
            !json.contains("\"per_query\""),
            "仅 --qa-judge 无 per_query 键：{json}"
        );
    });
}

/// 测③（M38 R-M38-2 旗标依赖锁）：仅 --qa-per-query（无 --qa-judge）
/// → execute 明确报错（per_query 语义依赖 QA 链——错误文案带旗标与
/// 原因指引，与 --embedding-* 成对校验同族）；execute 顶层校验早
/// 失败——不解析数据集、不起 serve、不读 env。
#[test]
fn qa_per_query_without_qa_judge_errors() {
    let err = execute(EvalArgs {
        judge_form: crate::cli::args::JudgeForm::Strict,
        suite: "synth-zh-100".to_string(),
        dataset_file: None,
        dataset_format: EvalDatasetFormat::Auto,
        k: vec![5, 20],
        embedding_url: None,
        embedding_model: None,
        json: false,
        seed: 42,
        adopt: 0,
        data_dir: None,
        warmup_secs: 0,
        pg_dsn: None,    // --pg-dsn 未给（sqlite 形态）
        qa_judge: false, // --qa-judge 关
        qa_context_date: false,
        qa_bootstrap_context: false,
        qa_per_query: true,             // 仅 --qa-per-query
        qa_context_top: None,           // --qa-context-top 未给
        qa_context_sweep: None,         // --qa-context-sweep 未给
        bisect: None,                   // --bisect 未给
        qa_transcript_ctx_budget: None, // --qa-transcript-ctx-budget 未给
        sow: SowMode::Memory,
        encode_quality: false,
        adjudicate_replay: false,
        replay_floor: 0.8,
        replay_min: 20,
        encode_gold_file: None,
        draft_gold: None,
    })
    .unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("--qa-per-query 需要 --qa-judge"),
        "旗标依赖文案：{msg}"
    );
    assert!(
        msg.contains("per_query 是 QA 链逐查询分数"),
        "带原因指引：{msg}"
    );
}

/// QA 计量 mock（M58）：mount_chat_qa 的 usage 携带形态——生成与 judge
/// 响应各带固定 usage；judge 响应带 usage 但判分调用沿 complete 不读
/// （反证「judge 不计量」：若误计会污染累计值）。
pub(super) async fn mount_chat_qa_with_usage(
    server: &MockServer,
    gen_out: &str,
    judge_out: &str,
    gen_usage: (u64, u64),
    judge_usage: (u64, u64),
) {
    let gen_out = gen_out.to_string();
    let judge_out = judge_out.to_string();
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |req: &MockRequest| {
            let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("");
            let (out, usage) = if system == QA_SYSTEM_PROMPT {
                (gen_out.clone(), gen_usage)
            } else if system == JUDGE_SYSTEM_PROMPT {
                (judge_out.clone(), judge_usage)
            } else {
                return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
            };
            let (pt, ct) = usage;
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": out}}],
                "usage": {"prompt_tokens": pt, "completion_tokens": ct}
            }))
        })
        .mount(server)
        .await;
}

/// 断言 5（--qa-judge 半）+ 断言 6：--qa-judge → token_usage 在场且与
/// mock 记的 usage 累计一致（2 查询 × 生成 usage (11,4) = (22,8)；judge
/// 响应虽带 (2,1) 但判分不计量——若误计会得 (26,10)）；judge_form 恒
/// "strict_0_1"。
#[test]
fn qa_judge_token_usage_accumulates_and_judge_form_constant() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa_with_usage(&server, "ans", "1", (11, 4), (2, 1)).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 2, "两查询都进 QA 链");
        assert_eq!(
            q.token_usage.as_ref(),
            Some(&TokenUsage {
                prompt_tokens: 22,
                completion_tokens: 8
            }),
            "生成 usage 逐题累计（2 × (11,4)）；judge 的 (2,1) 不计：{q:?}"
        );
        assert_eq!(q.judge_form, Some("strict_0_1"));
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"token_usage\""), "token_usage 键在：{json}");
        // M91 T8：memory 臂报告零新键（pipeline 溯源块缺席——零漂移）
        assert!(
            !json.contains("\"pipeline\""),
            "memory 臂无 pipeline 键：{json}"
        );
        assert!(
            json.contains("\"judge_form\":\"strict_0_1\""),
            "judge_form 键恒 strict_0_1：{json}"
        );
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let tu = &v["qa_judge"]["token_usage"];
        assert_eq!(tu["prompt_tokens"], serde_json::json!(22));
        assert_eq!(tu["completion_tokens"], serde_json::json!(8));
    });
}
