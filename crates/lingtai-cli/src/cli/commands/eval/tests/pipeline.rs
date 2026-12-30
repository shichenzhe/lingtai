//! 管线化播种面（--sow pipeline：段↔轮 gold / 段直写 / transcript 通道）。
use std::collections::HashMap;

use super::qa::{dataset_with_answers, mount_chat_qa, qa_chat};
use super::*;

// ---- M91 T7：管线化播种（--sow pipeline；段↔轮 gold + 三臂 EXTRA_TOML） ----

/// brief Step 1（段↔轮覆盖与 gold 判定纯逻辑）：covers 映射段 → 覆盖的
/// 语料轮下标集；gold 判定 = covers[seg] ∩ case.gold 非空（生产消费面
/// 同逻辑见 [`pipeline_gold_segments`]）。
#[test]
fn pipeline_covers_map_and_segment_gold() {
    // 三轮语料切段为两段（窗口参数在测试里用小值——segment_session 常量不可注入时
    // 由 PipelineSeed 构造方暴露 covers 计算辅助：flush 段时记录窗口内下标）
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    let hit = |seg: &str, gold: &[usize]| {
        ps.covers
            .get(seg)
            .map(|c| c.iter().any(|g| gold.contains(g)))
            .unwrap_or(false)
    };
    assert!(hit("k-w001", &[1])); // gold 轮 1 被段 1 覆盖
    assert!(!hit("k-w002", &[1]));
}

/// M91 T7 纯函数面锁：`parse_eval_ts` 四态 + 垃圾串；`turn_session_key`
/// 的 convert id 契约/非契约两态；encode 收敛与通道命中两汇总行；
/// `qa_context_transcripts` 窗口截取；`pipeline_gold_segments` 相交。
#[test]
fn pipeline_pure_helpers_locks() {
    // parse_eval_ts 四态：RFC3339 带 offset / 无时区日期时间 / date-only
    let with_tz = parse_eval_ts("2026-06-01T08:00:00+08:00").unwrap();
    assert_eq!(with_tz.to_rfc3339(), "2026-06-01T00:00:00+00:00");
    let naive = parse_eval_ts("2024-04-20T00:12:00").unwrap();
    assert_eq!(naive.to_rfc3339(), "2024-04-20T00:12:00+00:00");
    let with_frac = parse_eval_ts("2023-09-21T00:00:00.000123").unwrap();
    assert_eq!(with_frac.to_rfc3339(), "2023-09-21T00:00:00.000123+00:00");
    let date_only = parse_eval_ts("2024-01-02").unwrap();
    assert_eq!(date_only.to_rfc3339(), "2024-01-02T00:00:00+00:00");
    assert!(parse_eval_ts("not-a-timestamp").is_none());
    assert!(parse_eval_ts("").is_none());
    // LME 斜杠形态（T8e 第四态，d-prod 跑数实测形态）：括号星期
    //（缩写/全称/小写——内容不校验）、无星期段、单数字月日、裸星期
    // 词、无时刻 date-only 同口径、括号未闭合 fail-closed
    let lme = parse_eval_ts("2023/04/10 (Mon) 17:50").unwrap();
    assert_eq!(lme.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_full_wd = parse_eval_ts("2023/04/10 (monday) 17:50").unwrap();
    assert_eq!(lme_full_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_no_wd = parse_eval_ts("2023/04/10 17:50").unwrap();
    assert_eq!(lme_no_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_1dig = parse_eval_ts("2023/4/2 (Tue) 9:05").unwrap();
    assert_eq!(lme_1dig.to_rfc3339(), "2023-04-02T09:05:00+00:00");
    let lme_bare_wd = parse_eval_ts("2023/04/10 monday 17:50").unwrap();
    assert_eq!(lme_bare_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_date = parse_eval_ts("2023/04/10").unwrap();
    assert_eq!(lme_date.to_rfc3339(), "2023-04-10T00:00:00+00:00");
    assert!(
        parse_eval_ts("2023/04/10 (Mon 17:50").is_none(),
        "括号未闭合不匹配"
    );
    assert!(
        parse_eval_ts("2023/04/10 foo 17:50").is_none(),
        "裸星期词位是非星期词不匹配（fail-closed）"
    );
    // 播种轮 at 直通：实测形态切段归一 RFC3339（d-prod 崩点的
    // 端到端最小面——pipeline_turn_ts 不再报「不可解析」）
    let (_, raw_lme) = pipeline_turn_ts(0, Some("2023/04/10 (Mon) 17:50")).unwrap();
    assert_eq!(raw_lme, "2023-04-10T17:50:00+00:00");
    // turn_session_key：convert id 契约剥两段后缀；非契约兜底 "eval"
    assert_eq!(turn_session_key("conv-42-s1-t1"), "conv-42");
    assert_eq!(turn_session_key("conv-42-s10-t12"), "conv-42");
    assert_eq!(turn_session_key("q_1-s3-t1"), "q_1");
    assert_eq!(turn_session_key("m1"), "eval");
    assert_eq!(turn_session_key("m28-body-003"), "eval");
    assert_eq!(
        turn_session_key("got-t2"),
        "eval",
        "只有 -t 无 -s 两段不齐 → 兜底"
    );
    // 合成基点 + 递增分钟（缺 at 的确定性时序——20 条窗切段的输入面）
    let (ts0, raw0) = pipeline_turn_ts(0, None).unwrap();
    assert_eq!(raw0, "2026-01-01T00:00:00+00:00");
    let (ts20, raw20) = pipeline_turn_ts(20, None).unwrap();
    assert_eq!(raw20, "2026-01-01T00:20:00+00:00");
    assert_eq!((ts20 - ts0).num_minutes(), 20);
    // 缺 at 时 20 轮内不开时间窗（<30min）——条数窗切段的语义前提
    assert!((ts20 - ts0).num_minutes() < 30);
    // 在场 at：归一 RFC3339（瞬间保真，串形态归一）
    let (_, raw_naive) = pipeline_turn_ts(7, Some("2024-04-20T00:12:00")).unwrap();
    assert_eq!(raw_naive, "2024-04-20T00:12:00+00:00");
    // 垃圾 at → 确定性报错（fail-closed，带轮下标）
    let err = pipeline_turn_ts(3, Some("garbage"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("轮[3]"), "{err}");
    // 两汇总行格式
    assert_eq!(
        warmup_encode_summary_line(21, 21, 30, true),
        "warmup: encode-scanned=21/21 waited=30 (converged)"
    );
    assert_eq!(
        warmup_encode_summary_line(13, 21, 25, false),
        "warmup: encode-scanned=13/21 waited=25 (timeout)"
    );
    assert_eq!(
        pipeline_hits_line(12, 30),
        "pipeline: transcript channel 12 hits over 30 queries"
    );
    // fix-1 Minor-2：pipeline 语境的 adopt 跳过文案（fresh run 无效——
    // 播种形态不兼容，非复用库路的数据时序问题）
    assert_eq!(
        adopt_pipeline_note(2),
        "note: --adopt 2 skipped on --sow pipeline (adoption is memory-sow only)"
    );
    // qa_context_transcripts：top 截取 + --- 拼接（seed 缺席 = 回退
    // serve snippet 原样中继——memory 臂路径形态，R-M91-17 零漂移面）
    let mk_thit = |s: &str| TranscriptHitDto {
        id: format!("01J{s}"),
        session_id: format!("k-w00{s}"),
        score: 1.0,
        at: "2026-06-01T08:00:00Z".to_string(),
        agent: "eval".to_string(),
        project: "synth".to_string(),
        snippet: format!(
            "<past_conversation index=\"{s}\">[1 June 2026] 段{s}</past_conversation>"
        ),
        adjacent: Vec::new(),
    };
    let anchor = chrono::DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let thits = vec![mk_thit("1"), mk_thit("2"), mk_thit("3")];
    let ctx = qa_context_transcripts(&thits, 2, None, TranscriptRender::Full, anchor, 16_000);
    assert!(
        ctx.contains("段1") && ctx.contains("段2") && !ctx.contains("段3"),
        "{ctx}"
    );
    assert_eq!(ctx.matches("\n---\n").count(), 1);
    assert!(
        qa_context_transcripts(&[], 5, None, TranscriptRender::Full, anchor, 16_000).is_empty()
    );
    // M91 AML 契约臂（--qa-transcript-ctx-budget）：预算行为锁——
    // 三段各 ~17 token（chars/4 div_ceil，mk_thit 字面量），预算 20 →
    // 首段后尾裁（matches=0）、预算 40 → 两段（matches=1）、1 段保底
    // （预算再小首段不丢）；宽预算值本身走 CLI 透传（qa_chat_opts
    // 构造面缺省 16k 零漂移 + args 断言 None）
    let one = qa_context_transcripts(&thits, 3, None, TranscriptRender::Full, anchor, 20);
    assert_eq!(one.matches("\n---\n").count(), 0, "{one}");
    assert!(!one.is_empty(), "首段保底——超预算也保首段");
    let two = qa_context_transcripts(&thits, 3, None, TranscriptRender::Full, anchor, 40);
    assert_eq!(two.matches("\n---\n").count(), 1, "{two}");
    assert!(!two.contains("段3"), "预算 40 恰两段：{two}");
    // pipeline_gold_segments：相交判定 + 不相交段不进 gold
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    // gold 段集 = 相交段全体（HashMap 迭代序不定——集合语义断言；
    // 顺序对 subset_metrics 无意义：命中判定是成员测试）
    let mut both = pipeline_gold_segments(&ps, &[1, 2]);
    both.sort();
    assert_eq!(both, vec!["k-w001", "k-w002"]);
    let only2: Vec<String> = pipeline_gold_segments(&ps, &[2]);
    assert_eq!(only2, vec!["k-w002"]);
    assert!(
        pipeline_gold_segments(&ps, &[9]).is_empty(),
        "无覆盖轮 → 空 gold（数据集守卫保证不出现）"
    );
}

/// M91 T7：n 轮管线数据集（turns 空表 = synth 形态——合成时序 +
/// "eval" 单会话兜底键；两查询 gold 首尾轮）。
fn pipeline_dataset(n: usize) -> Dataset {
    Dataset {
        memories: (0..n)
            .map(|i| MemSeed {
                type_: "episodic",
                title: None,
                body: format!("pipeline-body-{i:03} 唯一正文编号 {i:03}。"),
                tags: vec![],
            })
            .collect(),
        cases: vec![
            CaseSeed {
                query: "pipeline-body".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![0],
                answer: None,
            },
            CaseSeed {
                query: "唯一正文编号".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![n - 1],
                answer: None,
            },
        ],
        turns: Vec::new(),
    }
}

/// transcript_hits 的 wire 形状（`TranscriptHitDto` 反序列化所需——
/// snippet 即 serve 渲染产物原样中继）。
fn thit_json(session_id: &str, snippet: &str) -> serde_json::Value {
    serde_json::json!({
        "id": format!("01J{session_id}"),
        "session_id": session_id,
        "score": 1.0,
        "at": "2026-06-01T08:00:00Z",
        "agent": "eval",
        "project": "synth",
        "snippet": snippet,
    })
}

/// M91 T7：pipeline 臂假 serve——POST /api/transcripts（200 回执）+
/// /api/search（hits 空 + transcript_hits 固定序）+ /api/stats。
async fn mount_pipeline_surface(server: &MockServer, transcript_hits: Vec<serde_json::Value>) {
    Mock::given(method("POST"))
        .and(path("/api/transcripts"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "exact", "id": "01JX", "owner": "default",
            "machine": "eval", "project": "synth", "session_id": "x",
            "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
            "content": "c", "truncated": false
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": [],
            "transcript_hits": transcript_hits
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/stats"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "vectors": 0, "memories": { "total": 0 } })),
        )
        .mount(server)
        .await;
}

/// M91 T7：PG 空库守卫的 pipeline 面——memories.total 恒 0（段直写
/// 不打 memory 行）但 transcripts 段残留 > 0 → 拒（换数据集重播的
/// 旧段污染面；memory 面守卫对 pipeline 静默空转的补门）。
#[test]
fn pg_dsn_pipeline_rejects_nonempty_transcripts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = pipeline_dataset(4);
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "vectors": 0,
                "memories": { "total": 0 },
                "transcripts": 3
            })))
            .mount(&server)
            .await;
        let err = eval_body_sow(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            Some("postgres://x/y"),
            None,
            SowMode::Pipeline,
            false, // D 形态（守卫先于打分，值无关——通道未配）
            &[],
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("3 条 transcripts 段"), "{err}");
        assert!(err.contains("--sow pipeline"), "{err}");
        // 零 POST（守卫先于播种拦截）
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(count_requests(&reqs, "POST", "/api/transcripts"), 0);
    });
}

/// M91 T8（R-M91-5 小样本实测发现）：warmup encode 收敛判据换
/// **累计目标制**——T7 的「/api/stats 读数两间隔持平」在真 LLM 轮下
/// 伪收敛：stats 的 `dream.encode.transcripts_scanned` 是**最近一轮**
/// 的扫描数（latest_event_payloads 语义，轮结束才落事件），LLM 轮
/// 耗时秒~分钟级时在飞轮期间读数恒为上一轮值 → 持平即伪收敛（实测
/// 21 段语料在 13/5 两处伪收敛，打分面对空蒸馏库）。新判据：GET
/// /api/dream/runs 全量累计 `transcripts_scanned` ≥ 播种段数——每段
/// 恰扫一次（dup 跳过也计入），事件轮末落盘 ⇒ 轮在飞时累计 < 目标，
/// 确定性不伪收敛。状态 mock：累计 0,0,13,21 → 第 4 轮询收敛。
#[test]
fn warmup_encode_converge_reaches_target() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        let counter = Arc::new(AtomicUsize::new(0));
        Mock::given(method("GET"))
            .and(path("/api/dream/runs"))
            .respond_with(move |_: &MockRequest| {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let cumulative = [0u64, 0, 13, 21][n.min(3)];
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "run_id": "r1",
                    "started_at": "2026-01-01T00:00:00Z",
                    "ended_at": "2026-01-01T00:00:05Z",
                    "pass_count": 1,
                    "passes": [
                        {"kind": "dream.encode", "at": "2026-01-01T00:00:05Z",
                         "payload": {"transcripts_scanned": cumulative}}
                    ]
                }]))
            })
            .mount(&server)
            .await;
        warmup_encode_converge(&mock_backend(&server), 30, 21)
            .await
            .expect("累计 0,0,13,21 → 第 4 轮询达目标收敛");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "GET", "/api/dream/runs"),
            4,
            "累计 0,0,13（在飞轮，旧判据此处伪收敛）、21 达标"
        );
    });
}

/// M91 T8：累计读数面容错——空 runs（encode 从未落事件，T 臂形态）
/// → 累计 0 不炸；多 run 多 pass（含非 encode kind 与缺键 payload）
/// 只累计 dream.encode 的 transcripts_scanned；budget 0 → 首轮询即
/// timeout 继续评测（等待是收敛性优化不是正确性前提）。
#[test]
fn warmup_encode_converge_empty_runs_and_timeout_continue() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/dream/runs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        warmup_encode_converge(&mock_backend(&server), 0, 21)
            .await
            .expect("空 runs → 累计 0 < 21，timeout 是继续语义（非错误）");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(count_requests(&reqs, "GET", "/api/dream/runs"), 1);
    });
}

/// M91 T8：读数面真失败（非 2xx）仍硬中断（健康检查口径沿 T7 fix-1
/// 不放宽）——累计制只换判据不换失败语义。
#[test]
fn warmup_encode_converge_http_failure_still_hard_fails() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/dream/runs"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let err = warmup_encode_converge(&mock_backend(&server), 30, 21)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("dream/runs"), "{err}");
    });
}

/// M91 T7 主闭环：管线化播种（25 轮 → 20 条窗切两段：w001=轮 0-19 /
/// w002=轮 20-24）→ 逐段 POST /api/transcripts（machine/agent="eval"、
/// project=source、显式 at=归一窗锚）→ 打分走 transcript_hits（ranked
/// 段 session_id，gold=covers 相交段集）→ recall/MRR 精确断言；
/// memory 通道（POST /api/memories / PATCH）零调用（seed_store 跳过）。
#[test]
fn pipeline_sow_posts_segments_and_scores_via_transcript_hits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = pipeline_dataset(25);
        // ranked = [w001, w002]：q1（gold 轮 0 → w001）首位命中；
        // q2（gold 轮 24 → w002）第二位命中 → MRR = (1.0 + 0.5) / 2
        let server = MockServer::start().await;
        mount_pipeline_surface(
            &server,
            vec![
                thit_json(
                    "eval-w001",
                    "<past_conversation index=\"1\">[1 June 2026] 段一</past_conversation>",
                ),
                thit_json(
                    "eval-w002",
                    "<past_conversation index=\"2\">[1 June 2026] 段二</past_conversation>",
                ),
            ],
        )
        .await;
        let report = eval_body_sow(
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
            SowMode::Pipeline,
            true, // T 形态：mock 回 transcript_hits = 通道开（段打分轨）
            &[],
            None,
        )
        .await
        .unwrap();
        // 播种面：恰两段直写，键域/归一 at 逐项锁（合成时序基点 +
        // 窗锚：w001 锚 = 轮 0、w002 锚 = 轮 20）
        let reqs = server.received_requests().await.unwrap();
        let posts: Vec<&MockRequest> = reqs
            .iter()
            .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/api/transcripts")
            .collect();
        assert_eq!(posts.len(), 2, "25 轮 → 20 条窗切两段");
        let body_of_post = |i: usize| posts[i].body_json::<serde_json::Value>().unwrap();
        let b0 = body_of_post(0);
        assert_eq!(b0["session_id"], "eval-w001");
        assert_eq!(b0["machine"], "eval");
        assert_eq!(b0["agent"], "eval");
        assert_eq!(b0["project"], "synth");
        assert_eq!(b0["at"], "2026-01-01T00:00:00+00:00");
        assert!(
            b0["content"]
                .as_str()
                .unwrap()
                .starts_with("[A] pipeline-body-000"),
            "段 content = 轮正文逐条 [A] 前缀拼接：{}",
            b0["content"]
        );
        let b1 = body_of_post(1);
        assert_eq!(b1["session_id"], "eval-w002");
        assert_eq!(
            b1["at"], "2026-01-01T00:20:00+00:00",
            "w002 窗锚 = 轮 20 ts"
        );
        // memory 播种面零调用（--adopt / seed_store / 异质化全跳过）
        assert_eq!(count_requests(&reqs, "POST", "/api/memories"), 0);
        assert!(
            reqs.iter()
                .all(|r| r.method.as_str() != "PATCH"
                    || !r.url.path().starts_with("/api/memories")),
            "异质化 PATCH 零调用"
        );
        // 打分面：ranked = transcript_hits 段 session_id；gold = covers 相交
        assert_eq!(report.queries, 2);
        assert_eq!(report.corpus, 25);
        let all = &report.subsets.all;
        assert_eq!(all.n, 2);
        assert!((all.recall_by_k[0].recall - 1.0).abs() < 1e-9, "{all:?}");
        assert!(
            (all.mrr - 0.75).abs() < 1e-9,
            "MRR = (1.0 + 0.5)/2：{all:?}"
        );
        // M91 T8：通道开 → 段打分轨溯源块（segments + 回溯计数恒 0/0）
        let p = report.pipeline.as_ref().expect("pipeline 溯源块应在");
        assert_eq!(p.scoring, "segments");
        assert_eq!(p.segments, 2);
        assert_eq!(p.pointer_resolved, 0);
        assert_eq!(p.pointer_unresolved, 0);
        // M91 AML 契约臂：缺省预算（16k）→ 键缺席（报告形态零漂移）
        assert_eq!(p.transcript_ctx_budget, None);
        // 探针 n/a（pipeline 无 memory 语料——空命中 ≠ 越界）
        assert!(report.scope_prefix_ok);
        assert_eq!(report.probe_hits, 0);
    });
}

/// M91 T7/T8d：QA 上下文在 hits 后并入 transcript 段全文（R-M91-17：
/// 按 hit 的 session_id 从 PipelineSeed::content_of join——serve
/// snippet 的 200 字符截断面退役）——生成 prompt 里 memory 块在前、
/// 段全文块在后（eval 侧 Full 渲染：框架标签 + hit `at` 的自然日期
/// 前缀）；判分链照常（judge 1 → score 1.0）。
#[test]
fn pipeline_qa_context_appends_transcript_fulltext_after_hits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询（answer 齐）
        let server = MockServer::start().await;
        // search：hits + transcript_hits 并出（自挂面——mount_eval_surface
        // 的 search 无 transcript_hits 键，本用例需要双通道并出形态）。
        // snippet 是 serve 200 截断面的替身——R-M91-17 后不再进上下文
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "hits": [dto_json("mem-hit-1"), dto_json("mem-hit-2")],
                "transcript_hits": [
                    thit_json("eval-w001", "<past_conversation index=\"1\">[1 June 2026] 原文证据段</past_conversation>")
                ]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/transcripts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "exact", "id": "01JX", "owner": "default",
                "machine": "eval", "project": "synth", "session_id": "x",
                "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
                "content": "c", "truncated": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({ "vectors": 0, "memories": { "total": 0 } }),
            ))
            .mount(&server)
            .await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body_sow(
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
            SowMode::Pipeline,
            true,  // H 形态：hits + transcript_hits 并出（通道开）
            &[],
            None,
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 2);
        assert!((q.score - 1.0).abs() < 1e-9);
        // 生成 prompt：memory 块在前、transcript 段全文块在后
        //（4 轮语料单窗一段 → eval-w001 全文 = 轮正文拼接）
        let users = gen_users(&server).await;
        assert_eq!(users.len(), 2);
        for u in &users {
            let mem_pos = u.find("mock body").expect("memory 命中块在前");
            let tr_pos = u
                .find("m28-body-000")
                .expect("transcript 段全文块并入（播种段首轮正文）");
            assert!(mem_pos < tr_pos, "hits 后接段全文：{u}");
            assert!(
                u.contains("m28-body-003"),
                "段全文完整（末轮正文在场——非 serve 200 截断面）：{u}"
            );
            assert!(
                u.contains("<past_conversation index=\"1\">[1 June 2026 (Monday)]"),
                "eval 侧 Full 渲染（框架标签 + hit at 自然日期前缀）：{u}"
            );
            assert!(
                !u.contains("原文证据段"),
                "serve snippet 不再中继（R-M91-17 退役）：{u}"
            );
        }
    });
}

// ---- M91 T8d（R-M91-17）：QA 上下文段全文 join + eval 侧渲染 + 预算尾裁 ----

/// T8d 纯函数面锁：①content_of 命中 → 段全文进上下文（>200 字符
/// 不截断——serve snippet 退役）②render full/plain 两态（full =
/// 框架标签 + 自然日期前缀 + 相对标注——core 同一函数；plain = 裸
/// 全文三剥）③预算尾裁（chars/4 累计超限从尾裁段、首段保底）
/// ④段不在 content_of / seed 缺席 → serve snippet 回退原样中继
/// （memory 臂零漂移面）⑤`eval_extra_transcript_render` 解析态。
#[test]
fn pipeline_qa_context_fulltext_join_locks() {
    let anchor = chrono::DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    // 段全文 > 200 字符（段是 20 轮拼接长文——R-M91-17 的病理面）
    let long_tail = "z".repeat(260);
    let full_seg = format!("we discussed this yesterday. {long_tail}");
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::from([
            ("k-w001".into(), full_seg.clone()),
            ("k-w002".into(), "second turn body".to_string()),
        ]),
    };
    let mk = |seg: &str| TranscriptHitDto {
        id: format!("01J{seg}"),
        session_id: seg.to_string(),
        score: 1.0,
        at: "2026-06-01T08:00:00Z".to_string(),
        agent: "eval".to_string(),
        project: "synth".to_string(),
        snippet: format!(
            "<past_conversation index=\"1\">[1 June 2026] {seg} serve 截断面</past_conversation>"
        ),
        adjacent: Vec::new(),
    };
    let hits = vec![mk("k-w001"), mk("k-w002")];
    // ①②full 态：全文（260 字符尾巴在场）+ 框架标签 + hit at 的
    // 自然日期前缀 + 相对标注（yesterday → [i.e. 28 November 2026]，
    // anchor 同款语义）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Full, anchor, 16_000);
    assert!(ctx.contains(&long_tail), "段全文不截断：{ctx}");
    assert!(!ctx.contains("serve 截断面"), "serve snippet 退役：{ctx}");
    assert!(
        ctx.starts_with(
            "<past_conversation index=\"1\">[1 June 2026 (Monday)] we discussed this \
                 yesterday [i.e. 28 November 2026]."
        ),
        "full 渲染 = core 三件套同串：{ctx}"
    );
    assert!(
        ctx.contains("<past_conversation index=\"2\">"),
        "序号 1 起递增：{ctx}"
    );
    // ②plain 态：裸全文三剥（无标签/无日期前缀/无相对标注）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 16_000);
    assert!(ctx.starts_with(&full_seg), "plain = 裸段全文：{ctx}");
    assert!(!ctx.contains("<past_conversation"), "无框架标签：{ctx}");
    assert!(!ctx.contains("[i.e."), "无相对标注：{ctx}");
    assert!(ctx.contains("\n---\n") && ctx.contains("second turn body"));
    // ③预算尾裁：首段 288 chars = 72 token、次段 16 chars = 4 token
    //——预算 20 下首段已超 → 首段保底，尾段出局（serve 同口径）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 20);
    assert!(
        ctx.contains(&long_tail) && !ctx.contains("second turn body"),
        "{ctx}"
    );
    // 预算 90：首段 68 + 次段 17/4=5 → 两段全容（不误裁）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 90);
    assert!(ctx.contains("second turn body"), "预算内不裁：{ctx}");
    // ④回退面：段不在 content_of（他库/预热库残留）→ serve snippet
    // 原样中继（证据不静默丢）；seed 缺席（memory 臂）→ 全回退
    let stray = vec![mk("other-w001"), mk("k-w001")];
    let ctx = qa_context_transcripts(&stray, 5, Some(&ps), TranscriptRender::Full, anchor, 16_000);
    assert!(
        ctx.contains("other-w001 serve 截断面"),
        "未知段回退 snippet：{ctx}"
    );
    assert!(ctx.contains(&long_tail), "已知段仍走全文：{ctx}");
    let ctx = qa_context_transcripts(&hits, 5, None, TranscriptRender::Full, anchor, 16_000);
    assert!(
        ctx.contains("k-w001 serve 截断面") && ctx.contains("k-w002 serve 截断面"),
        "seed 缺席 = snippet 原样中继（memory 臂零漂移）：{ctx}"
    );
    // ⑤render 解析：缺席 → full 缺省；plain 键；坏 TOML → full
    //（容忍口径同通道视图）；他节共存
    assert_eq!(
        eval_extra_transcript_render("[search]\ntranscript_enabled = true\n"),
        TranscriptRender::Full
    );
    assert_eq!(
        eval_extra_transcript_render("[search]\ntranscript_render = \"plain\"\n"),
        TranscriptRender::Plain
    );
    assert_eq!(
        eval_extra_transcript_render("[search]\ntranscript_render = \"bogus\"\n"),
        TranscriptRender::Full,
        "未知值容忍回缺省（serve 侧同串会硬拒绝）"
    );
    assert_eq!(
        eval_extra_transcript_render("not toml {{{"),
        TranscriptRender::Full
    );
    assert_eq!(
        eval_extra_transcript_render(
            "[search]\ntranscript_render = \"plain\"\n\n[llm.chat]\nmodel = \"q\"\n"
        ),
        TranscriptRender::Plain,
        "他节共存容忍"
    );
}

// ---- M91 T8（R-M91-11）：D 臂 hits 指针回溯 gold + 打分轨自动选择 ----

/// 测试用蒸馏 hit（sources 可空/带指针——指针回溯面的断言锚）。
fn distilled_hit(id: &str, sources: &[&str]) -> MemoryDto {
    MemoryDto {
        id: id.to_string(),
        type_: "episodic".to_string(),
        scope: "personal:default".to_string(),
        title: None,
        body: "蒸馏正文".to_string(),
        confidence: 0.5,
        status: "active".to_string(),
        tags: vec![],
        sources: sources.iter().map(|s| s.to_string()).collect(),
        modified_at: "2026-01-01T00:00:00Z".to_string(),
        created_at: "2026-01-01T00:00:00Z".into(),
        occurred_at: "2026-01-01T00:00:00Z".to_string(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        proposal_kind: None,
        proposal_target: None,
        proposal_target_pinned: None,
        viewer_role: None,
        proposal_applied: None,
        extracted_ids: None,
        pinned: false,
    }
}

/// M91 T8（R-M91-11）纯函数面：指针回溯四态（covers 命中 / 指针缺席 /
/// 多指针首指针胜 / 旧格式与他库段按未命中占位）+ 通道开关 EXTRA_TOML
/// 解析三态 + 回溯汇总行格式。
#[test]
fn pipeline_pointer_backtrack_locks() {
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    // covers 命中：新格式三段直取 session_id，名次保序
    let ranked = pipeline_pointer_ranked(
        &ps,
        &[
            distilled_hit("01JA", &["lt:t:eval:k-w002:0123456789abcdef"]),
            distilled_hit("01JB", &["lt:t:eval:k-w001:ffffffffffffffff"]),
        ],
    );
    assert_eq!(ranked, vec!["k-w002".to_string(), "k-w001".to_string()]);
    // 指针缺席：无 lt:t: → memory id 占位（占名次不进 gold）
    let ranked = pipeline_pointer_ranked(
        &ps,
        &[
            distilled_hit("01JC", &[]),
            distilled_hit("01JD", &["lt:t:eval:k-w001:0123456789abcdef"]),
        ],
    );
    assert_eq!(ranked, vec!["01JC".to_string(), "k-w001".to_string()]);
    // 多指针：首个 lt:t: 胜（单指针语义——tpointer first_lt_t 同源，
    // encode 恒单指针；后位指针不参与判定）
    let ranked = pipeline_pointer_ranked(
        &ps,
        &[distilled_hit(
            "01JE",
            &[
                "lt:t:eval:k-w002:0123456789abcdef",
                "lt:t:eval:k-w001:ffffffffffffffff",
            ],
        )],
    );
    assert_eq!(ranked, vec!["k-w002".to_string()]);
    // 旧格式（末段 26 位 ULID 非 hash16）→ 指针串原样占位
    let old = "lt:t:eval:2026-11-01:01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let ranked = pipeline_pointer_ranked(&ps, &[distilled_hit("01JF", &[old])]);
    assert_eq!(ranked, vec![old.to_string()]);
    // 段不在 covers（他库/轮换段指针）→ 指针串占位
    let unknown = "lt:t:eval:k-w999:0123456789abcdef";
    let ranked = pipeline_pointer_ranked(&ps, &[distilled_hit("01JG", &[unknown])]);
    assert_eq!(ranked, vec![unknown.to_string()]);
    // 通道开关解析：EXTRA 缺席 / 无 [search] / 键 false / 键 true /
    // 他键共存容忍（与 [llm.chat] 同串）
    assert!(!eval_extra_transcript_channel(""));
    assert!(!eval_extra_transcript_channel(
        "[llm.chat]\nbase_url = \"http://x/v1\"\nmodel = \"q\"\n"
    ));
    assert!(!eval_extra_transcript_channel(
        "[search]\ntranscript_enabled = false\n"
    ));
    assert!(eval_extra_transcript_channel(
        "[search]\ntranscript_enabled = true\n"
    ));
    assert!(!eval_extra_transcript_channel(
        "[search]\nrecency_weight = 0\n"
    ));
    assert!(eval_extra_transcript_channel(
        "[search]\ntranscript_enabled = true\ntranscript_top_k = 30\n\n[llm.chat]\nmodel = \"q\"\n"
    ));
    // 回溯汇总行格式
    assert_eq!(
        pipeline_pointer_line(4, 2, 2),
        "pipeline: pointer backtrack 4 resolved, 2 unresolved over 2 queries"
    );
}

/// M91 T8（R-M91-11）主链：D 形态（pipeline + 通道关——EXTRA 无
/// `[search]` 段）打分换指针回溯——蒸馏 hits 的 `lt:t:` 指针 → 段
/// session_id，gold 仍 covers 相交段集；无指针 hit 占名次（MRR 如实
/// 压低：q2 gold 段第 3 位 → MRR = (1.0 + 1/3)/2）；报告 pipeline
/// 溯源块 scoring="pointers" + 回溯计数；QA 上下文纯 hits 块（D 臂
/// 形态——无 transcript snippet）。
#[test]
fn pipeline_channel_off_scores_via_pointer_backtrack() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询（answer 齐——QA 链同步锁 D 形态）
        let server = MockServer::start().await;
        // search：hits（两指针命中 + 一无指针占位）+ 无 transcript_hits 键
        //（通道关 = serve 不返回该键——D 臂真形态）
        let ptr_hit = |id: &str, seg: &str| {
            let mut v = dto_json(id);
            v["sources"] = serde_json::json!([format!("lt:t:eval:{seg}:0123456789abcdef")]);
            v
        };
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "hits": [
                    ptr_hit("m1", "eval-w001"),
                    dto_json("m2"),
                    ptr_hit("m3", "eval-w002")
                ]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/transcripts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "exact", "id": "01JX", "owner": "default",
                "machine": "eval", "project": "synth", "session_id": "x",
                "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
                "content": "c", "truncated": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "vectors": 0, "memories": { "total": 0 } })),
            )
            .mount(&server)
            .await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body_sow(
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
            SowMode::Pipeline,
            false,
            &[],
            None,
        )
        .await
        .unwrap();
        // 打分面：ranked = [w001, m2 占位, w002]；4 轮单段全覆盖 →
        // 两查询 gold 段均为 w001，首位命中 MRR 1.0、占位不影响 top-5
        // 召回（recall 1.0）
        let all = &report.subsets.all;
        assert_eq!(all.n, 2);
        assert!((all.recall_by_k[0].recall - 1.0).abs() < 1e-9, "{all:?}");
        assert!((all.mrr - 1.0).abs() < 1e-9, "{all:?}");
        // 报告溯源块：pointers 轨 + 段数 + 逐查询回溯计数（4 轮单段
        // w001 → m1 指针命中；m2 无指针、m3 指向不在 covers 的 w002
        // 均占位——2 查询 × 1 命中 / 2 占位）
        let p = report.pipeline.as_ref().expect("pipeline 溯源块应在");
        assert_eq!(p.scoring, "pointers");
        assert_eq!(p.segments, 1, "4 轮语料（< 20 条窗）→ 单段");
        assert_eq!(p.pointer_resolved, 2);
        assert_eq!(p.pointer_unresolved, 4);
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"scoring\":\"pointers\""), "{json}");
        // QA 上下文 D 形态：纯 hits 块（无 transcript snippet 块）
        let users = gen_users(&server).await;
        assert_eq!(users.len(), 2);
        for u in &users {
            assert!(u.contains("mock body"), "蒸馏 hits 进上下文：{u}");
            assert!(
                !u.contains("<past_conversation"),
                "通道关 → 无 transcript 渲染块：{u}"
            );
        }
    });
}
