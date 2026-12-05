//! 预热库复用与播种面（复用判定 / warmup 收敛 / 并发播种 / 复用守卫）。
use super::*;

/// PG 空库守卫（--pg-dsn，2026-11-25）：pg_dsn 给出且库非空
/// （/api/stats memories.total > 0）→ 明确报错（多臂每库独立语义），
/// 不播种不异质化零 POST——与 sqlite --data-dir 的空库守卫同族。
#[test]

fn pg_dsn_nonempty_store_rejected() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 3).await; // stats 非零 = 非空库
        let err = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            Some("postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval"),
            None,
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("PG 评测库非空") && msg.contains("3 条记忆"),
            "空库守卫文案：{msg}"
        );
    });
}

/// 测①（M28 --data-dir）：临时目录首跑 = 全量播种（POST 数 = 语料数），
/// 并写 eval-seed-map.json；同目录二跑 = 零新增 POST/PATCH（复用跳过
/// 播种/adopt/异质化三段）、GET /api/search 照常到达（打分不受影响），
/// 且二跑使用的 ids 与 seed-map 逐位一致（hits=echo ids 下 recall@5
/// = 1.0——gold 用 map ids 打分，错位即 0）。
#[test]
fn data_dir_reuse_skips_seeding() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(6);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let backend = mock_backend(&server);
        let dir = TempSubdir::new("reuse");

        // 首跑：POST = 语料数；seed-map 落盘且内容 = 请求序 ids
        eval_body(
            &backend,
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            Some(dir.path()),
            0,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs = server.received_requests().await.unwrap();
        let posts1 = count_requests(&reqs, "POST", "/api/memories");
        let patch1 = reqs.iter().filter(|r| r.method.as_str() == "PATCH").count();
        assert_eq!(posts1, ds.memories.len(), "首跑全量播种");
        assert_eq!(patch1, ds.memories.len(), "异质化 PATCH 每条一次（复用前）");
        let map_path = dir.path().join("eval-seed-map.json");
        let map: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&map_path).unwrap()).unwrap();
        assert_eq!(map["memories"], ds.memories.len(), "指纹位 = 语料数");
        let ids = map["ids"].as_array().unwrap();
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                id,
                &serde_json::json!(echo_id(&ds.memories[i].body)),
                "map.ids[{i}] ↔ memories[{i}]"
            );
        }

        // 二跑：零新增 POST/PATCH（复用），search 照常（每跑 = 查询 2 + 探针 1）；
        // adopt=2 顺带覆盖 M-1 接线：复用路跳过注入只打提示（gold GET 不发）
        let report = eval_body(
            &backend,
            &ds,
            "synth",
            &[5],
            "bm25",
            2,
            Some(dir.path()),
            0,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs2 = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs2, "POST", "/api/memories"),
            posts1,
            "复用零播种"
        );
        assert_eq!(
            reqs2
                .iter()
                .filter(|r| r.method.as_str() == "PATCH")
                .count(),
            patch1,
            "复用跳过异质化"
        );
        assert_eq!(
            count_requests(&reqs2, "GET", "/api/search"),
            2 * (ds.cases.len() + 1),
            "两跑各 = 查询数 + scope 探针 1（打分照常）"
        );
        // ids 与 seed-map 逐位一致：hits = 数据集 echo ids，gold 走 map ids
        // ——错位则 top-k 命中为空、recall 0（此处锁 1.0）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        assert_eq!(report.dataset.skipped_queries, 0);
    });
}

/// 测②（M28）：--data-dir 新路径（目录不存在——先建）跑完 →
/// `<PATH>/eval-seed-map.json` 在，wire 形态 `{"memories": N, "ids":
/// [...]}`（指纹 + 请求序 ids，M28 T2 修复格式）。
#[test]
fn seed_map_written_after_fresh_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let dir = TempSubdir::new("seedmap");
        assert!(!dir.path().exists(), "新路径：目录由 eval 先建");

        eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            Some(dir.path()),
            0,
            None,
            None,
        )
        .await
        .unwrap();

        let map_path = dir.path().join("eval-seed-map.json");
        let map: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&map_path).unwrap()).unwrap();
        assert_eq!(map["memories"], ds.memories.len(), "指纹位 = 语料数");
        let ids = map["ids"].as_array().unwrap();
        assert_eq!(ids.len(), ds.memories.len());
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                id,
                &serde_json::json!(echo_id(&ds.memories[i].body)),
                "ids 保序落盘"
            );
        }
    });
}

/// 测③（M28 --warmup-secs）：graph 前两轮 10 边、第三轮起 12 → 首查询
/// 在 12 稳定两个间隔后开始（5 轮 × 8 样本 = 40 GET，10/10/12/12/12——
/// 若首两轮 10==10 即收敛则只有 16 GET，锁死「防首读伪稳定」语义）；
/// 边数每轮变化的 mock + 小 budget → timeout 后打分照常。时钟暂停
/// （start_paused）让 5s 间隔在测试墙钟内瞬时推进。
#[test]
fn warmup_converges_on_stable_edges() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let ds = dataset_n(16);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();

        // 收敛路径：10,10,12,12,12 → 第 5 轮（第二个持平间隔）收敛
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits.clone(), 0).await;
        mount_graph_rounds(&server, 8, |round| if round < 2 { 10 } else { 12 }).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            30,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "GET", "/api/graph"),
            5 * 8,
            "5 轮 × 8 样本（r3 首 12，r4/r5 持平两间隔才收敛）"
        );
        let first_search = reqs
            .iter()
            .position(|r| r.method.as_str() == "GET" && r.url.path() == "/api/search")
            .unwrap();
        let last_graph = reqs
            .iter()
            .rposition(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
            .unwrap();
        assert!(last_graph < first_search, "warmup 全部轮询在首查询前");
        // 打分不受 warmup 影响（hits = echo ids → 1.0）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        // stderr 摘要行格式（eprintln 走 libtest 捕获——构造函数锁文本）
        assert_eq!(
            warmup_summary_line(96, 20, true),
            "warmup: edges=96 waited=20 (converged)"
        );
        assert_eq!(
            warmup_summary_line(96, 10, false),
            "warmup: edges=96 waited=10 (timeout)"
        );

        // 超时路径：边数每轮 +1 永不稳定，budget 11 → r1/r2/r3（0/5/10s）
        // 后下一轮越界即 timeout，查询照常开跑
        let server2 = MockServer::start().await;
        mount_eval_surface(&server2, hits, 0).await;
        mount_graph_rounds(&server2, 8, |round| 10 + round).await;
        let report2 = eval_body(
            &mock_backend(&server2),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            11,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs2 = server2.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs2, "GET", "/api/graph"),
            3 * 8,
            "budget 11：r1(0s)/r2(5s)/r3(10s) 后 10+5>11 → timeout"
        );
        let first_search2 = reqs2
            .iter()
            .position(|r| r.method.as_str() == "GET" && r.url.path() == "/api/search")
            .unwrap();
        let last_graph2 = reqs2
            .iter()
            .rposition(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
            .unwrap();
        assert!(last_graph2 < first_search2, "timeout 后查询才开跑");
        assert_eq!(report2.dataset.skipped_queries, 0, "timeout 不中断评测");
    });
}

/// 图路实验教训（2026-11-21）：0 边是「产边未开始」不是「稳定」——
/// LLM 确认大 payload 可达分钟级，若 0 被判 converged 会假收敛跳过
/// 等待（打分跑在无边库上）。恒 0 + budget 12 → 走满 timeout 路径。
#[test]
fn warmup_zero_edges_never_converges() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let ds = dataset_n(16);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_graph_rounds(&server, 8, |_round| 0).await; // 恒 0 边
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            12, // budget：r0/r1 各睡 5s 后 r2 判 10+5>12 → timeout
            None,
            None,
        )
        .await
        .unwrap();
        assert!(report.queries > 0, "timeout 路径照常评测");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "GET", "/api/graph"),
            3 * 8,
            "恒 0 不收敛：3 轮 × 8 样本后 budget 到顶走 timeout"
        );
    });
}

/// 测④（M28 并发播种）：add 端点按请求体回可区分 id（echo hash）且
/// 响应延迟随 body 编号交错（350/450/550/650ms——完成序 ≠ 请求序）→
/// 并发跑后 ids[i] = echo(memories[i].body) 逐位对应（乱序归位锁）。
/// 「并发真的发生」用**到达时间戳**证明（墙钟断言在并行测试负载下
/// 抖动，实测翻车）：所有响应延迟 ≥ 350ms ⇒ 串行客户端下一请求必在
/// 上一响应完成后才发出（相邻到达间隔 ≥ 350ms——硬下界），首请求
/// 350ms 窗口内的到达数恒为 1；8 窗口并发下前 8 个到达在 ms 级挤进
/// 该窗口。断言 ≥ 5：两侧各留数量级余量，负载不敏感。
#[test]
fn concurrent_seeding_preserves_order() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        let arrivals = Arc::new(std::sync::Mutex::new(Vec::<std::time::Instant>::new()));
        let seen = Arc::clone(&arrivals);
        Mock::given(method("POST"))
            .and(path("/api/memories"))
            .respond_with(move |req: &MockRequest| {
                let body = body_of(req);
                seen.lock().unwrap().push(std::time::Instant::now());
                // body 首段 "m28-body-<idx>：…" → idx → 交错大延迟
                let idx: u64 = body
                    .split('：')
                    .next()
                    .and_then(|seg| seg.rsplit('-').next().and_then(|s| s.parse().ok()))
                    .unwrap_or(0);
                ResponseTemplate::new(200)
                    .set_body_json(dto_json(&echo_id(&body)))
                    .set_delay(Duration::from_millis(350 + (idx % 4) * 100))
            })
            .mount(&server)
            .await;
        let ds = dataset_n(16);
        let backend = mock_backend(&server);

        let ids = seed_store(&backend, &ds).await.unwrap();

        assert_eq!(ids.len(), ds.memories.len());
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                id,
                &echo_id(&ds.memories[i].body),
                "ids[{i}] ↔ memories[{i}]（乱序归位锁）"
            );
        }
        // 并发实据：首请求到达后 350ms（最小响应延迟）内的到达数。
        // 串行恒 1（下一请求须等上一响应 ≥350ms）；8 窗口应接近 8。
        let arrivals = arrivals.lock().unwrap();
        let t0 = arrivals[0];
        let within: Vec<_> = arrivals
            .iter()
            .filter(|t| t.duration_since(t0) < Duration::from_millis(350))
            .collect();
        assert!(
            within.len() >= 5,
            "首响应完成前应有 ≥5 请求在飞（实际 {}：串行回归恒 1）",
            within.len()
        );
    });
}

/// 测⑤（M28 T2 修复：warmup scope 对齐）：graph_edge_total 的每个样本
/// 请求带 `scope` 参数且与该样本的播种槽位对齐（播种 scope =
/// `SCOPES[idx % 4]`——缺省无参查询回退 personal:default，四槽语料恒
/// 空读数）。16 ids → step 2 → 样本位 0,2,…,14 → 期望 scope 逐位核对，
/// 另锁 hops=1 在参。
#[test]
fn warmup_graph_queries_carry_seeded_scope() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/graph"))
            .respond_with(|_: &MockRequest| {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "nodes": [],
                    "edges": [serde_json::json!({}), serde_json::json!({})]
                }))
            })
            .mount(&server)
            .await;
        let ids: Vec<String> = (0..16).map(|i| format!("seed-id-{i:02}")).collect();
        let total = graph_edge_total(&mock_backend(&server), &ids)
            .await
            .unwrap();
        assert_eq!(total, 2 * 8, "8 样本 × 2 边");

        let reqs = server.received_requests().await.unwrap();
        let graph_reqs: Vec<_> = reqs
            .iter()
            .filter(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
            .collect();
        assert_eq!(graph_reqs.len(), 8, "16 ids 均匀 8 样本（step 2）");
        let seed_at = |s: &str| -> usize {
            s.strip_prefix("seed-id-")
                .and_then(|n| n.parse().ok())
                .expect("seed 形态 seed-id-<idx>")
        };
        for r in &graph_reqs {
            let pairs: Vec<(String, String)> = r
                .url
                .query_pairs()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let get = |k: &str| pairs.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
            let seed = get("seed").expect("seed 参数在");
            let scope = get("scope").expect("scope 参数在（槽位对齐）");
            assert_eq!(get("hops").as_deref(), Some("1"));
            let idx = seed_at(&seed);
            assert_eq!(
                scope,
                SCOPES[idx % SCOPES.len()],
                "样本（ids[{idx}]）的 scope 须与其播种槽位一致"
            );
        }
    });
}

/// 复用守卫错误路径表驱动（批 14 T5 表驱动化：旧三测断言并集逐行迁移
/// ——复用判定三面：seed-map 指纹 / 空库守卫 / 库实况校验）。共同
/// 形态：数据集 + mock 面（stats 计数可控）+ 可选预置 seed-map →
/// eval_body 必失败 → 错误链必含指引子串 + 对应计数器须零（不播种 /
/// 不开跑打分——防语料叠加与空库全零报告）。
#[test]
fn warmup_reuse_guards_table_driven() {
    /// 行参数：map 预置 = (id 前缀, 条数)——map 自身内部一致
    /// （memories == ids.len()）；alt_pair = 指引二选一（OR 语义）；
    /// zero_counter = 该 (method, path) 请求数必须为 0。
    struct GuardCase {
        label: &'static str,
        dir_tag: &'static str,
        n: usize,
        stats_total: u64,
        map: Option<(&'static str, usize)>,
        needles: &'static [&'static str],
        alt_pair: Option<(&'static str, &'static str)>,
        zero_counter: (&'static str, &'static str),
    }
    let cases = [
        // 测⑥（指纹）：map 的 memories 指纹与当前数据集语料数不符 →
        // 明确报错（文案含两数字与重建指引），不播种不覆盖
        GuardCase {
            label: "指纹不符",
            dir_tag: "fingerprint",
            n: 6,
            stats_total: 0,
            map: Some(("foreign", 16)),
            needles: &["16", "6", "同数据集", "删目录重建"],
            alt_pair: None,
            zero_counter: ("POST", "/api/memories"),
        },
        // 测⑦（空库守卫）：复用判定未命中而库非空（首跑崩溃残留 /
        // map 格式不符）→ 明确报错退出，零播种
        GuardCase {
            label: "非空目录守卫",
            dir_tag: "guard",
            n: 4,
            stats_total: 13,
            map: None,
            needles: &["13 条记忆"],
            alt_pair: Some(("删目录重建", "换空目录")),
            zero_counter: ("POST", "/api/memories"),
        },
        // 测⑧（库实况校验）：指纹通过而库实况不符（删库留 map / 库
        // 损坏——stats ≠ map.memories）→ 报错不进打分（防空库全零报告）
        GuardCase {
            label: "库实况不符",
            dir_tag: "count-mismatch",
            n: 6,
            stats_total: 2,
            map: Some(("residual", 6)),
            needles: &["2 条记忆", "6 条", "库文件缺失/损坏", "删目录重建"],
            alt_pair: None,
            zero_counter: ("GET", "/api/search"),
        },
    ];
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for case in &cases {
            let ds = dataset_n(case.n);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, case.stats_total).await;
            let dir = TempSubdir::new(case.dir_tag);
            if let Some((prefix, count)) = case.map {
                std::fs::create_dir_all(dir.path()).unwrap();
                std::fs::write(
                    dir.path().join("eval-seed-map.json"),
                    serde_json::to_string_pretty(&serde_json::json!({
                        "memories": count,
                        "ids": (0..count).map(|i| format!("{prefix}-{i}")).collect::<Vec<_>>(),
                    }))
                    .unwrap(),
                )
                .unwrap();
            }
            let err = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            for n in case.needles {
                assert!(msg.contains(n), "{}：错误链应含 {n:?}：{msg}", case.label);
            }
            if let Some((a, b)) = case.alt_pair {
                assert!(
                    msg.contains(a) || msg.contains(b),
                    "{}：指引二选一缺失：{msg}",
                    case.label
                );
            }
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, case.zero_counter.0, case.zero_counter.1),
                0,
                "{}：{} {} 计数须为零",
                case.label,
                case.zero_counter.0,
                case.zero_counter.1
            );
        }
    });
}

/// M-1（复用路 --adopt 跳过提示）：格式锁（eprintln 走 libtest 捕获，
/// 纯函数断言——warmup_summary_line 同款先例）。
#[test]
fn adopt_skip_note_format() {
    assert_eq!(
        adopt_skip_note(3),
        "note: --adopt 3 skipped on prebuilt store (adoption needs fresh run)"
    );
}
