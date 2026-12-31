//! hybrid 检索面门面行为测试（M2-9 起累积；批 13b T5 自
//! core 时代 lib.rs `hybrid_tests` 整段平移，P-1 落 memory——
//! 播种/底账/调参全走门面写路径，断言零改，仅路径按切换表换）。

// ---- M2-9：向量召回 + RRF 融合 + 条件 rerank（门面行为测试） ----

use lingtai_llm::{ChatCfg, ChatClient, EmbedCfg, RerankerCfg};
use lingtai_memory::{AutoReviewPolicy, Lingtai};
use lingtai_search::engine::BackfillReport;
use lingtai_search::engine::{SearchEngine, SearchTuning};
use lingtai_search::index::{HitExplain, MemFilter};
use lingtai_search::vector::{Embedder, Reranker};
use lingtai_store::backend::VersionRow;
use lingtai_types::model::{
    Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript, ProposalPatch,
    TranscriptRecord,
};
use serde_json::json;
use std::collections::HashMap;
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sem(title: Option<&str>, body: &str, scope: &str) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: title.map(str::to_string),
        body: body.into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

fn embedder_for(base: &str) -> Embedder {
    Embedder::new(&EmbedCfg {
        base_url: base.to_string(),
        model: "test-embed-model".to_string(),
        api_key: None,
        dims: None,
        query_prefix: None,
        timeout_secs: None,
    })
    .unwrap()
}

/// 中文语义近邻验收语料（brief M2-9 指定）：A「数据库连接池要用
/// pgbouncer」vec≈[0.99,0.1]，B「前端构建用 vite」vec≈[0.1,0.99]；
/// 查询「连接经常耗尽」的假嵌入 [0.95,0.15]（近 A）。
const QUERY: &str = "连接经常耗尽";
const A_BODY: &str = "数据库连接池要用 pgbouncer";
const B_BODY: &str = "前端构建用 vite 构建";

async fn seed_semantic_neighbors(lt: &Lingtai) -> (String, String) {
    let a = lt.add(sem(None, A_BODY, "personal:hjx")).await.unwrap();
    let b = lt.add(sem(None, B_BODY, "personal:hjx")).await.unwrap();
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.1, 0.99])
        .await
        .unwrap();
    (a.id, b.id)
}

/// 假 embeddings：只应答查询「连接经常耗尽」的单条嵌入（返回近 A 的 [0.95,0.15]）。
async fn query_embedding_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(json!({
            "model": "test-embed-model",
            "input": [QUERY],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [0.95, 0.15]}]
        })))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn hybrid_finds_semantic_neighbor_without_bm25_overlap() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let (a_id, _b_id) = seed_semantic_neighbors(&lt).await;

    // 前置（铁证的反面）：查询词与 A 零 BM25 词重叠 → 无 embedder 时 A 不在结果
    assert!(
        lt.search(QUERY, &MemFilter::default(), 10)
            .unwrap()
            .is_empty(),
        "前置失败：查询与 A 存在 BM25 词重叠，语料需换词"
    );

    // 挂 embedder + 假查询嵌入 → 向量路把 A 带进结果
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == a_id),
        "向量路贡献的铁证：A 应在 hybrid 结果中：{hits:?}"
    );
    // 查询嵌入恰好一次（BM25 零命中时不得重复嵌入）
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
}

/// A2（M86 T6）：检索命中带回 sources 溯源指针——纯 BM25 降级路
/// （embedder 缺席 = 缺省零注入形态，最常见部署面）：播种带双指针行，
/// hybrid_search 命中后 `hit.sources` 逐指针回带（消费方免二次
/// `source_view`）。
#[tokio::test]
async fn search_hit_sources_pure_bm25_path() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut nm = sem(None, "A2溯源锚 带指针的正文", "personal:hjx");
    nm.sources = vec!["lt:t:m1/sess/0001".into(), "lt:e:8f2c".into()];
    let added = lt.add(nm).await.unwrap();

    let hits = lt
        .hybrid_search("A2溯源锚", &MemFilter::default(), 10)
        .await
        .unwrap();
    let h = hits.iter().find(|h| h.id == added.id).expect("应命中");
    assert_eq!(
        h.sources,
        vec!["lt:t:m1/sess/0001".to_string(), "lt:e:8f2c".to_string()],
        "纯 BM25 路 hit.sources 回指针列表"
    );
}

/// A2（M86 T6）：融合路（embedder 在场）同口径——组装点自候选元数据
/// （by_id，load_candidates 已在场零额外查询）回填；向量路带进的
/// 命中（与 BM25 零词重叠）同样回指针，锁回填不挑路。
#[tokio::test]
async fn search_hit_sources_hybrid_fusion_path() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut nm = sem(None, A_BODY, "personal:hjx");
    nm.sources = vec!["lt:t:m1/sess/0002".into()];
    let a = lt.add(nm).await.unwrap();
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    let h = hits
        .iter()
        .find(|h| h.id == a.id)
        .expect("向量路应带进命中（前置同 hybrid 铁证测试）");
    assert_eq!(
        h.sources,
        vec!["lt:t:m1/sess/0002".to_string()],
        "融合路 hit.sources 回指针列表"
    );
}

/// 时间过滤换轴走引擎：since / until 按业务发生时间过滤（缺值行回落
/// created_at）——创建在今日、发生在 2024-03 的行被 2024-03 窗命中、被今日窗
/// 剔除；纯 BM25 降级路（无 embedder）与融合路（embedder 在场）两形态同判。
#[tokio::test]
async fn hybrid_time_filter_uses_occurred_at() {
    use lingtai_store::backend::TimeRange;

    fn range(since: &str, until: &str) -> TimeRange {
        TimeRange::parse_opt(Some(since), Some(until))
            .unwrap()
            .unwrap()
    }
    async fn ids(lt: &Lingtai, r: &TimeRange) -> Vec<String> {
        let mut v: Vec<String> = lt
            .hybrid_search(
                "网关限流",
                &MemFilter {
                    time: Some(r.clone()),
                    ..MemFilter::default()
                },
                10,
            )
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        v.sort();
        v
    }

    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut early = sem(None, "时间轴甲：网关限流上线记录", "personal:hjx");
    early.occurred_at = Some("2024-03-01T00:00:00.000000000Z".into());
    let early = lt.add(early).await.unwrap();
    let fresh = lt
        .add(sem(None, "时间轴乙：网关限流复核结论", "personal:hjx"))
        .await
        .unwrap();
    let march = range("2024-03-01T00:00:00Z", "2024-03-01T23:59:59Z");
    let now = chrono::Utc::now();
    let today = range(
        &(now - chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        &(now + chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
    );

    // 纯 BM25 降级路（embedder 缺席）
    assert_eq!(
        ids(&lt, &march).await,
        vec![early.id.clone()],
        "2024-03 窗只命中早发生的行"
    );
    assert_eq!(
        ids(&lt, &today).await,
        vec![fresh.id.clone()],
        "今日窗剔除发生在 2024-03 的行"
    );

    // 融合路（embedder 在场）：查询嵌入走假服务，BM25 分路的内存后过滤同判
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
        )
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    assert_eq!(
        ids(&lt, &march).await,
        vec![early.id.clone()],
        "融合路：2024-03 窗"
    );
    assert_eq!(
        ids(&lt, &today).await,
        vec![fresh.id.clone()],
        "融合路：今日窗"
    );
}

/// G2 历史回看通道（wire 层 as_of 折叠）：`historical=true` 放宽可见
/// 状态集为 active|conflict|archived（pending 不放），行时间上界 =
/// `time.until`（occurred_at ≤ 时点才可见——折叠产物走既有 time 谓词
/// 链）。默认面（historical=false）行为逐字节零漂移（conflict/archived
/// 仍不可见）。生产 supersession 语义模拟：新值写入把旧值置 conflict。
#[tokio::test]
async fn hybrid_historical_as_of_widens_status_with_time_bound() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 旧值行（事件时间 2024-03）→ 新值行（今日）→ 旧值置 conflict
    let mut old = sem(None, "网关限流的旧配置值（第一版）", "personal:hjx");
    old.occurred_at = Some("2024-03-01T00:00:00.000000000Z".into());
    let old = lt.add(old).await.unwrap();
    let fresh = lt
        .add(sem(None, "网关限流的新配置值（第二版）", "personal:hjx"))
        .await
        .unwrap();
    let pending = lt
        .add(sem(None, "网关限流的待审候选（未审）", "personal:hjx"))
        .await
        .unwrap();
    lt.set_status(&pending.id, MemoryStatus::Pending, "t", "test", None)
        .await
        .unwrap();
    lt.set_status(&old.id, MemoryStatus::Conflict, "t", "superseded", None)
        .await
        .unwrap();

    async fn ids(lt: &Lingtai, f: &MemFilter) -> Vec<String> {
        let mut v: Vec<String> = lt
            .hybrid_search("网关限流", f, 10)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        v.sort();
        v
    }

    // 默认面零漂移：conflict/pending 均不可见，只见新值
    assert_eq!(
        ids(&lt, &MemFilter::default()).await,
        vec![fresh.id.clone()],
        "默认面：历史行不放回"
    );
    // historical（无时间上界）：旧值行放回（active fresh + conflict old），
    // pending 仍不放
    let mut got = ids(
        &lt,
        &MemFilter {
            historical: true,
            ..MemFilter::default()
        },
    )
    .await;
    got.retain(|id| id != &pending.id);
    assert_eq!(
        got,
        vec![old.id.clone(), fresh.id.clone()],
        "historical：conflict 行放回、pending 仍不放"
    );
    // historical + 时间上界（as_of=2024-06）：今日写入的新值行不可见
    // （行时间晚于时点），旧值行可见——「当时」语义
    let f = MemFilter {
        historical: true,
        time: lingtai_store::backend::TimeRange::parse_opt(None, Some("2024-06-01T00:00:00Z"))
            .unwrap(),
        ..MemFilter::default()
    };
    assert_eq!(
        ids(&lt, &f).await,
        vec![old.id.clone()],
        "historical + 时间上界：只见 as_of 时点已存在的行"
    );
}

// ---- M91 T3：transcript_search 通道（开关门 / owner 隔离 / 预算尾裁） ----

/// M91 T3 测试 helper：落一段 transcripts 行并进段索引（生产写入联动
/// 在 lingtai-memory `LedgerService::index_transcript` 收口，此处手动
/// 等价——行落账 + t_index.add）。
async fn ingest_one_segment(
    lt: &Lingtai,
    owner: &str,
    session_id: &str,
    content: &str,
) -> TranscriptRecord {
    let rec = lt
        .store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: owner.into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: session_id.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record;
    lt.search.transcript_index_add(&rec).unwrap();
    rec
}

/// M91 T3 行为门：缺省关 = 恒空（零行为零漂移）；开启后 BM25 路
/// （无 embedder 形态——通道内纯 BM25 降级）命中 + owner 隔离 +
/// limit=0 入口钳制（控制器裁定：统一收口 tantivy/PG 的 limit=0
/// 分歧）。
#[tokio::test]
async fn transcript_search_off_when_disabled_and_hits_when_enabled() {
    // ③（2026-12-31 三轮）缺省翻 true——「关」形态改为显式关（false 仍
    // 是合法部署档：通道整体关闭、恒空）。
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    ingest_one_segment(&lt, "o1", "s-w001", "部署采用了蓝绿发布策略").await;
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: false,
        ..lt.search_tuning()
    });
    let off = lt
        .transcript_search("蓝绿发布", "o1", 5, None)
        .await
        .unwrap();
    assert!(off.is_empty(), "显式关 = 通道整体关闭、恒空");
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    let on = lt
        .transcript_search("蓝绿发布", "o1", 5, None)
        .await
        .unwrap();
    assert_eq!(on.len(), 1);
    assert_eq!(on[0].session_id, "s-w001");
    assert!(
        on[0].snippet.contains("蓝绿发布"),
        "snippet 取正文前 200 字"
    );
    // owner 隔离
    assert!(
        lt.transcript_search("蓝绿发布", "o2", 5, None)
            .await
            .unwrap()
            .is_empty()
    );
    // limit=0 入口钳 ≥1：不 panic（命中 0 或 1 均可）
    let clamped = lt
        .transcript_search("蓝绿发布", "o1", 0, None)
        .await
        .unwrap();
    assert!(clamped.len() <= 1);
}

/// 断电残缺探针：弄残缺之前在目录里放一个不受管的哨兵文件，并记下段文件名。
struct DamagedIndex {
    sentinel: std::path::PathBuf,
    index_dir: std::path::PathBuf,
    segments: Vec<String>,
}

/// 按 `shape` 把索引目录弄残缺。
fn damage_index_dir(index_dir: &std::path::Path, shape: &str) -> DamagedIndex {
    let sentinel = index_dir.join("sentinel.not-managed");
    std::fs::write(&sentinel, b"x").unwrap();
    let mut segments: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(index_dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        // 段文件 = 元数据（meta.json、受管清单 .managed.json）、点开头的文件与
        // 哨兵之外的文件
        let is_segment =
            !name.starts_with('.') && name != "meta.json" && name != "sentinel.not-managed";
        if is_segment {
            segments.push(name.clone());
        }
        let truncate = match shape {
            "empty meta.json" => name == "meta.json",
            "empty .managed.json" => name == ".managed.json",
            // 只截段文件：元数据原样保留
            "truncated segment files" => is_segment,
            _ => false,
        };
        if truncate {
            std::fs::write(&path, b"").unwrap();
        }
    }
    assert!(!segments.is_empty(), "{shape}：用例前提，目录里有段文件");
    if matches!(shape, "truncated segment files" | "a stray temp file only") {
        std::fs::write(index_dir.join(".meta.json.7.tmp"), b"half-written").unwrap();
    }
    DamagedIndex {
        sentinel,
        index_dir: index_dir.to_path_buf(),
        segments,
    }
}

impl DamagedIndex {
    /// 重开之后核对实际走的自愈路径：清目录的形态哨兵不在了；不清目录的形态
    /// 哨兵还在——其中段文件截断的形态旧段文件应已被回收，只有残件的形态残件
    /// 原样不动。
    fn assert_self_heal_path(&self, what: &str, shape: &str, wipes_dir: bool) {
        assert_eq!(
            self.sentinel.exists(),
            !wipes_dir,
            "{what} / {shape}：走错自愈路径"
        );
        if shape == "truncated segment files" {
            let now: Vec<String> = std::fs::read_dir(&self.index_dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert!(
                self.segments.iter().all(|n| !now.contains(n)),
                "{what} / {shape}：旧段文件应已被回收，现存 {now:?}"
            );
        }
        if shape == "a stray temp file only" {
            assert_eq!(
                std::fs::read(self.index_dir.join(".meta.json.7.tmp")).unwrap(),
                b"half-written",
                "{what} / {shape}：残件不该被动"
            );
        }
    }
}

/// 记忆索引（`index/`）与段索引（`transcripts-index/`）不做磁盘同步、只是底账
/// 的缓存（docs/architecture.md §2.4），断电后可能残缺。四种形态与各自的自愈
/// 路径，启动都须按底账重建并恢复检索——不读坏段、不硬失败：
///
/// - `meta.json` 空文件、`.managed.json` 空文件：打开即失败 → 清目录重建；
/// - 段文件截断而元数据完好：打开成功，旧段在重建时整体让位并被回收；
/// - 只有改名前残留的临时文件：点开头、不受管，启动不碰它。
///
/// 哨兵文件钉住各形态实际走的路径——否则「段文件截断」这条一旦连元数据也
/// 坏了（首稿就把受管清单的文件名写成了 `.managed_files`），会悄悄退化成清
/// 目录那条，覆盖不到「打开成功、靠重建让位」。
#[tokio::test]
async fn open_rebuilds_both_indexes_left_incomplete_by_a_crash() {
    for (shape, wipes_dir) in [
        ("empty meta.json", true),
        ("empty .managed.json", true),
        ("truncated segment files", false),
        ("a stray temp file only", false),
    ] {
        // 记忆索引
        let dir = tempfile::tempdir().unwrap();
        let m = {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(sem(
                None,
                "断电后索引目录残缺时启动仍须恢复这条记忆",
                "personal:hjx",
            ))
            .await
            .unwrap()
        };
        let probe = damage_index_dir(&dir.path().join("index"), shape);
        let lt = Lingtai::open(dir.path()).unwrap();
        assert!(lt.get(&m.id).await.unwrap().is_some(), "记忆索引 / {shape}");
        let hits = lt.search("残缺", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1, "记忆索引 / {shape}");
        probe.assert_self_heal_path("记忆索引", shape, wipes_dir);

        // 段索引
        let dir = tempfile::tempdir().unwrap();
        {
            let lt = Lingtai::open(dir.path()).unwrap();
            ingest_one_segment(&lt, "o1", "s-w001", "段索引目录残缺时启动仍须恢复这段会话").await;
        }
        let probe = damage_index_dir(&dir.path().join("transcripts-index"), shape);
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        let hits = lt.transcript_search("残缺", "o1", 5, None).await.unwrap();
        assert_eq!(hits.len(), 1, "段索引 / {shape}");
        assert_eq!(hits[0].session_id, "s-w001", "段索引 / {shape}");
        probe.assert_self_heal_path("段索引", shape, wipes_dir);
    }
}

/// M91 T3：token 预算尾裁——snippet chars/4 近似逐段累计，超预算从
/// 尾部裁段（AML textual-v1 尾裁语义）；首段保底（预算过小不至于
/// 空手而归）；缺省 16k 对短段不裁。
#[tokio::test]
async fn transcript_search_budget_cuts_tail_keeps_first() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    ingest_one_segment(&lt, "o1", "a-w001", "蓝绿发布的第一段正文内容甲").await;
    ingest_one_segment(&lt, "o1", "b-w001", "蓝绿发布的第二段正文内容乙").await;
    // 缺省预算 16_000：两段都在
    let both = lt
        .transcript_search("蓝绿发布", "o1", 5, None)
        .await
        .unwrap();
    assert_eq!(both.len(), 2, "缺省预算不裁：{both:?}");
    // 预算 1 token：每段估算 >1 → 尾裁至首段（保底）
    lt.apply_search_tuning(SearchTuning {
        transcript_budget_tokens: 1,
        ..lt.search_tuning()
    });
    let cut = lt
        .transcript_search("蓝绿发布", "o1", 5, None)
        .await
        .unwrap();
    assert_eq!(cut.len(), 1, "超预算从尾部裁段（首段保底）：{cut:?}");
}

/// M91 T5：邻段扩展——±w 相邻段随附（按 w 升序、不含自身）、跨会话
/// 不扩（另一会话键域无相邻段 → adjacent 恒空）；`adjacent_w` 缺省
/// 0 = 不扩（零漂移）；邻段不占 top_k 名额（limit=1 仍随附）。
#[tokio::test]
async fn adjacent_segments_expand_within_same_session_only() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    ingest_one_segment(&lt, "o1", "s-w001", "讨论了蓝绿发布的前置检查清单").await;
    ingest_one_segment(&lt, "o1", "s-w002", "执行切换动作并观察流量").await;
    ingest_one_segment(&lt, "o1", "s-w003", "发布完成后回顾指标").await;
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    // 缺省 adjacent_w = 0：不扩（adjacent 恒空——零漂移）
    let off = lt
        .transcript_search("执行切换", "o1", 5, None)
        .await
        .unwrap();
    assert_eq!(off.len(), 1, "唯一命中 s-w002：{off:?}");
    assert!(
        off[0].adjacent.is_empty(),
        "adjacent_w 缺省 0 = 不扩：{off:?}"
    );
    lt.apply_search_tuning(SearchTuning {
        adjacent_w: 1,
        ..lt.search_tuning()
    });
    let hits = lt
        .transcript_search("执行切换", "o1", 5, None)
        .await
        .unwrap();
    let h = hits
        .iter()
        .find(|h| h.session_id == "s-w002")
        .expect("s-w002 应命中");
    let adj: Vec<&str> = h.adjacent.iter().map(|a| a.session_id.as_str()).collect();
    assert_eq!(adj, &["s-w001", "s-w003"], "±1 邻段按 w 升序：{hits:?}");
    // 邻段形态：snippet 同口径 + score 恒 0（随附上下文不参与排序）
    let a1 = h
        .adjacent
        .iter()
        .find(|a| a.session_id == "s-w001")
        .unwrap();
    assert!(
        a1.snippet.contains("前置检查清单"),
        "邻段 snippet 取正文：{a1:?}"
    );
    assert_eq!(a1.score, 0.0, "邻段非检索命中：score 恒 0");
    // 邻段不占 top_k 名额：limit=1 时主段在场且邻段照常随附
    let solo = lt
        .transcript_search("执行切换", "o1", 1, None)
        .await
        .unwrap();
    assert_eq!(solo.len(), 1);
    assert_eq!(solo[0].session_id, "s-w002");
    let adj: Vec<&str> = solo[0]
        .adjacent
        .iter()
        .map(|a| a.session_id.as_str())
        .collect();
    assert_eq!(adj, &["s-w001", "s-w003"], "邻段随附不占 top_k 名额");
    // 跨会话不扩（入库后复核）：另一会话 t-w001 命中、adjacent 恒空
    ingest_one_segment(&lt, "o1", "t-w001", "另一会话也聊了执行切换的细节").await;
    let hits = lt
        .transcript_search("执行切换", "o1", 5, None)
        .await
        .unwrap();
    let t = hits
        .iter()
        .find(|h| h.session_id == "t-w001")
        .expect("t-w001 应命中");
    assert!(t.adjacent.is_empty(), "跨会话不扩（键域隔离）：{hits:?}");
}

/// M91 T5：预算优先裁邻段——超预算先丢随附邻段保主段命中（与
/// 「截断先丢原文块」同向）；预算余量内邻段按命中序/w 序入场，
/// 尾部邻段先出局。
#[tokio::test]
async fn adjacent_segments_trimmed_before_hits_on_budget() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    ingest_one_segment(&lt, "o1", "s-w001", "讨论了蓝绿发布的前置检查清单").await; // 14 chars → 4 tok
    ingest_one_segment(&lt, "o1", "s-w002", "执行切换动作并观察流量").await; // 11 chars → 3 tok
    ingest_one_segment(&lt, "o1", "s-w003", "发布完成后回顾指标").await; // 9 chars → 3 tok
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    lt.apply_search_tuning(SearchTuning {
        adjacent_w: 1,
        ..lt.search_tuning()
    });
    // 预算 3 = 恰够主段 s-w002（3 tok）：主段在场、邻段全裁
    lt.apply_search_tuning(SearchTuning {
        transcript_budget_tokens: 3,
        ..lt.search_tuning()
    });
    let hits = lt
        .transcript_search("执行切换", "o1", 5, None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "主段命中保住：{hits:?}");
    assert_eq!(hits[0].session_id, "s-w002");
    assert!(hits[0].adjacent.is_empty(), "超预算先裁邻段：{hits:?}");
    // 预算 7 = 主段 3 + 余量 4：s-w001（4 tok）入场、s-w003（3 tok）
    // 超余量出局（尾部邻段先出局）
    lt.apply_search_tuning(SearchTuning {
        transcript_budget_tokens: 7,
        ..lt.search_tuning()
    });
    let hits = lt
        .transcript_search("执行切换", "o1", 5, None)
        .await
        .unwrap();
    let adj: Vec<&str> = hits[0]
        .adjacent
        .iter()
        .map(|a| a.session_id.as_str())
        .collect();
    assert_eq!(adj, &["s-w001"], "余量内邻段按 w 序入场：{hits:?}");
    // 预算 10：两邻段齐
    lt.apply_search_tuning(SearchTuning {
        transcript_budget_tokens: 10,
        ..lt.search_tuning()
    });
    let hits = lt
        .transcript_search("执行切换", "o1", 5, None)
        .await
        .unwrap();
    let adj: Vec<&str> = hits[0]
        .adjacent
        .iter()
        .map(|a| a.session_id.as_str())
        .collect();
    assert_eq!(adj, &["s-w001", "s-w003"], "预算内邻段齐全：{hits:?}");
}

/// M91 T5 fix-1（控制器裁定 R-M91-10）：跨 owner 同 session_id 碰撞下
/// 邻段**只含本 owner 段**——两 owner 各落同名 key 段（同 machine，
/// 碰撞形态；o2 无 w003 制造组形态不对称），各自主场检索断言
/// adjacent 的正文归属（snippet 携 owner 标记——错误组即红）。
/// 泄漏路径：碰撞时锚定若不限定主段 (owner, machine)，字典序首组的
/// 他用户段会随附进 agent 上下文（M76 身份钳制底线）。
#[tokio::test]
async fn adjacent_segments_owner_scoped_under_session_id_collision() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    for (owner, sid, content) in [
        ("o1", "dup-w001", "o1 讨论了前置检查清单"),
        ("o1", "dup-w002", "o1 执行切换动作并观察流量"),
        ("o1", "dup-w003", "o1 发布完成后回顾指标"),
        ("o2", "dup-w001", "o2 讨论了前置检查清单"),
        ("o2", "dup-w002", "o2 执行切换动作并观察流量"),
    ] {
        ingest_one_segment(&lt, owner, sid, content).await;
    }
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    lt.apply_search_tuning(SearchTuning {
        adjacent_w: 1,
        ..lt.search_tuning()
    });
    // o1 主场：命中 o1 的 dup-w002，邻段 = o1 组 w001/w003（o2 的
    // w001 同名在场——混入即泄漏）
    let hits = lt
        .transcript_search("执行切换", "o1", 5, None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "owner 隔离下唯一命中：{hits:?}");
    assert_eq!(hits[0].session_id, "dup-w002");
    assert!(hits[0].snippet.contains("o1 执行"), "主段归属 o1：{hits:?}");
    let adj: Vec<&str> = hits[0]
        .adjacent
        .iter()
        .map(|a| a.session_id.as_str())
        .collect();
    assert_eq!(adj, &["dup-w001", "dup-w003"], "o1 邻段窗口齐全：{hits:?}");
    for a in &hits[0].adjacent {
        assert!(a.snippet.starts_with("o1 "), "邻段只含本 owner 段：{a:?}");
    }
    // o2 主场：命中 o2 的 dup-w002，邻段只 o2 组 w001（o2 无 w003——
    // 若锚定漂到 o1 组则出现三条/o1 正文，双断言皆红）
    let hits = lt
        .transcript_search("执行切换", "o2", 5, None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "owner 隔离下唯一命中：{hits:?}");
    let adj: Vec<&str> = hits[0]
        .adjacent
        .iter()
        .map(|a| a.session_id.as_str())
        .collect();
    assert_eq!(adj, &["dup-w001"], "o2 邻段窗口（无 w003）：{hits:?}");
    for a in &hits[0].adjacent {
        assert!(a.snippet.starts_with("o2 "), "邻段只含本 owner 段：{a:?}");
    }
}

/// M91 T4（控制器裁定：双改写调用收口）：双通道单次 LLM 改写——
/// [`Lingtai::hybrid_search_outcome`] 产出的改写双产物喂
/// `transcript_search` 的 `pre_rewrite` 时**不再二次调改写器**
/// （wiremock `expect(1)` 锁死：两次 POST 即败），且共享产物驱动
/// 段命中（段语料只含改写关键词、与原查询零词重叠——命中即证明
/// transcript BM25 路吃到的是共享产物）。
#[tokio::test]
async fn transcript_search_consumes_shared_rewrite_single_llm_call() {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};

    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    ingest_one_segment(&lt, "o1", "s-w001", "会话里详细聊了 keyword甲 的部署").await;
    // 改写 mock：恰允许一次调用（双通道共享；第二次即败）
    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": "keyword甲 keyword乙"}}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // rewriter_for 在 mod tests（本模块不可达）——同款内联构造
    lt.set_query_rewriter(Some(
        ChatClient::new(&ChatCfg {
            base_url: server.uri(),
            model: "test-model".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));

    // memories 通道取数（无记忆语料——改写仍先行发生，产物照带外）
    let outcome = lt
        .hybrid_search_outcome("生产环境怎么配参数", &MemFilter::default(), None, 5)
        .await
        .unwrap();
    let pre: Option<lingtai_search::engine::RewriteProduct> = outcome
        .rewritten_query
        .clone()
        .map(|kw| (kw, outcome.rewritten_time.clone()));
    assert!(pre.is_some(), "改写器在场：产物应在场（含回落形态）");

    // transcript 通道消费共享产物（不再调 LLM）且被产物驱动命中
    let hits = lt
        .transcript_search("生产环境怎么配参数", "o1", 5, pre.as_ref())
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "共享产物应驱动段命中：{hits:?}");
    assert_eq!(hits[0].session_id, "s-w001");
    // wiremock drop 时校验 expect(1)：任何第二次改写调用都会在此败
}

// ---- M91 T6（R-M91-4）：写路径索引联动——轮换旧行清理（控制器
// 裁定 T1 审查 Important-1 收口） ----

/// 直查底账段向量行数（M91 T6 残留探针——serve 测试 `count()` 同款
/// 只读连接形态）。
fn transcript_vec_rows(dir: &std::path::Path, id: &str) -> i64 {
    let conn = rusqlite::Connection::open_with_flags(
        dir.join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM transcript_vec WHERE transcript_id = ?1",
        rusqlite::params![id],
        |r| r.get(0),
    )
    .unwrap()
}

/// 任意输入恒应答同一条 2 维嵌入的假 embeddings 服务（段内容嵌入用——
/// [`query_embedding_server`] 只应答特定查询，本测试家族需要任意
/// content 可嵌才能让 capture 联动落向量行）。
async fn any_embedding_server() -> wiremock::MockServer {
    let server = wiremock::MockServer::start().await;
    any_embedding_mount(&server).await;
    server
}

/// 「任意文本都回同一向量」的假 embeddings 服务——挂到调用方给的服务上
/// （需要与别的应答规则排在同一台服务上时用）。
async fn any_embedding_mount(server: &wiremock::MockServer) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.9, 0.1]}]
        })))
        .mount(server)
        .await;
}

/// 轮换旧行清理（控制器裁定扩展 1）：capture 路径索引联动——首写
/// 入段索引 + 段向量行；同 (owner, machine, session_id) 再写（Rewrite）
/// = DELETE+INSERT 新 ULID，旧行的 tantivy 段文档与 transcript_vec
/// 向量行**零残留**（sqlite 向量无 FK 不自愈、文档进程内漂移重启才
/// 收敛——孤儿残留会让旧行持续命中检索）；新行双在场；检索面命中集
/// 不含旧 id、新词命中新行。
#[tokio::test]
async fn capture_rotation_deindexes_old_segment_vector_and_doc() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    let server = any_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let nt = |content: &str| NewTranscript {
        owner: "o1".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: "s-w001".into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted: false,
    };
    let up1 = lt
        .capture_transcript(&nt("蓝绿发布的第一版正文"))
        .await
        .unwrap();
    assert!(up1.replaced.is_none(), "首写无旧行");
    // 前置：capture 联动已把首写段送进索引与向量（生产路径本体）
    let hits = lt.search.transcript_index_search("蓝绿", "o1", 5).unwrap();
    assert_eq!(hits.len(), 1, "首写段应入段索引");
    assert_eq!(hits[0].0, up1.record.id);
    assert_eq!(
        transcript_vec_rows(dir.path(), &up1.record.id),
        1,
        "首写段应有向量行"
    );

    // 轮换（Rewrite）：旧行物理删除（DELETE+INSERT 新 ULID）
    let up2 = lt
        .capture_transcript(&nt("完全分叉的另一条回退分支"))
        .await
        .unwrap();
    let (old, kind) = up2.replaced.expect("轮换应携带旧行三态");
    assert_eq!(kind, lingtai_store::backend::ReplaceKind::Rewrite);

    // 旧 id 零残留（双面：段文档 + 段向量行）
    assert!(
        lt.search
            .transcript_index_search("蓝绿", "o1", 5)
            .unwrap()
            .is_empty(),
        "轮换后旧段文档须出索引"
    );
    assert_eq!(
        transcript_vec_rows(dir.path(), &old.id),
        0,
        "轮换后旧段向量行须删除"
    );
    // 新行双在场
    let hits = lt
        .search
        .transcript_index_search("回退分支", "o1", 5)
        .unwrap();
    assert_eq!(hits.len(), 1, "新段应入段索引");
    assert_eq!(hits[0].0, up2.record.id);
    assert_eq!(
        transcript_vec_rows(dir.path(), &up2.record.id),
        1,
        "新段应有向量行"
    );
    // 检索面：命中集不含旧 id（两路残留已由直查探针各自锁死——段索引
    // 空 + 向量行 0；此处整通道复核。常量嵌入 mock 下新段可经向量路
    // 命中任意查询，故断言锚「旧 id 不在命中集」而非空集）
    let hits = lt
        .transcript_search("蓝绿发布", "o1", 5, None)
        .await
        .unwrap();
    assert!(
        hits.iter().all(|h| h.id != old.id),
        "旧段不得再命中检索：{hits:?}"
    );
    let hits = lt
        .transcript_search("回退分支", "o1", 5, None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, up2.record.id);
}

/// 索引守卫的向量面（R-M91-3/7 写入收口在
/// [`lingtai_memory::LedgerService::index_transcript`]）：
/// untrusted 段与 docs 键域段（`-p` 分量）经 capture 落库但**向量行与
/// 段文档双跳过**（隔离的是检索召回——段向量行同样会被
/// `transcript_knn` 召回，不能只挡文档）。
#[tokio::test]
async fn capture_guarded_segments_skip_vector_and_doc() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    let server = any_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    for (sid, untrusted) in [("s-untr", true), ("doc-p001", false)] {
        let up = lt
            .capture_transcript(&NewTranscript {
                owner: "o1".into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: sid.into(),
                agent: "claude-code".into(),
                content: "守卫段的正文内容".into(),
                untrusted,
            })
            .await
            .unwrap();
        assert_eq!(
            transcript_vec_rows(dir.path(), &up.record.id),
            0,
            "{sid}：守卫段不应落向量行"
        );
    }
    assert!(
        lt.search
            .transcript_index_search("守卫段", "o1", 5)
            .unwrap()
            .is_empty(),
        "守卫段不应入段索引"
    );
    // 行照常落库（隔离的是召回不是删除——读面照常）
    let rows = lt
        .store
        .unprocessed_transcripts(None, 10, true)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "行照常落底账");
}

/// RRF 融合常数 k 注入（M12，`[search] rrf_k` 贯通）：缺省 [`RRF_K`]=60，
/// `set_rrf_k` 改写融合分值（语料 BM25 零命中 → a 路空，纯向量路
/// rank1/rank2 → 1/(k+1) / 1/(k+2)，手算锚定）；0 钳 1（退化配置守卫）。
#[tokio::test]
async fn rrf_k_injection_changes_fused_scores() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let (a_id, b_id) = seed_semantic_neighbors(&lt).await;
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    let find = |hits: &Vec<lingtai_search::index::SearchHit>, id: &str| {
        hits.iter().find(|h| h.id == id).unwrap().score
    };
    approx_f32(find(&hits, &a_id), 1.0 / 61.0); // 缺省 k=60
    approx_f32(find(&hits, &b_id), 1.0 / 62.0);

    lt.apply_search_tuning(SearchTuning {
        rrf_k: 600,
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    approx_f32(find(&hits, &a_id), 1.0 / 601.0);
    approx_f32(find(&hits, &b_id), 1.0 / 602.0);

    lt.apply_search_tuning(SearchTuning {
        rrf_k: 1,
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    approx_f32(find(&hits, &a_id), 1.0 / 2.0);
    approx_f32(find(&hits, &b_id), 1.0 / 3.0);

    // 0 钳 1：与 k=1 等价（rank 从 1 起，k=0 虽无除零但属退化配置）
    lt.apply_search_tuning(SearchTuning {
        rrf_k: 0,
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    approx_f32(find(&hits, &a_id), 1.0 / 2.0);
    approx_f32(find(&hits, &b_id), 1.0 / 3.0);
}

/// RRF 两路权重槽位缺省一致性（M27 W2，`[search] bm25/vec_road_weight`
/// 贯通）：缺省槽位 (1.0, 1.0) 下 hybrid 两路融合输出与显式
/// `set_road_weights(1.0, 1.0)` 后逐位一致（id 序 + 分数，铁则：
/// 缺省 = 等权 RRF 现状零漂移）。双路均在场：BM25 路 C（查询词
/// 命中，与 A/B 零词重叠——见 hybrid_finds_semantic_neighbor_-
/// without_bm25_overlap 前置）+ 向量路 A/B（wiremock 假查询嵌入），
/// 融合含同分平手（C/A 各 1/61）——序与分对权重实现漂移均敏感。
#[tokio::test]
async fn road_weights_default_fuse_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let (a_id, b_id) = seed_semantic_neighbors(&lt).await;
    let c = lt
        .add(sem(None, "连接经常耗尽要查监控", "personal:hjx"))
        .await
        .unwrap();
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let snapshot = |hits: &Vec<lingtai_search::index::SearchHit>| {
        hits.iter()
            .map(|h| (h.id.clone(), h.score))
            .collect::<Vec<_>>()
    };
    let before = snapshot(
        &lt.hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap(),
    );
    // 前置：双路均在场（BM25 路 C、向量路 A/B——缺任一路则本测退化为
    // 单路序，失去对两路权重实现的区分力）
    assert!(
        before.iter().any(|(id, _)| *id == c.id),
        "BM25 路 C 应在场：{before:?}"
    );
    assert!(
        before.iter().any(|(id, _)| *id == a_id),
        "向量路 A 应在场：{before:?}"
    );
    assert!(
        before.iter().any(|(id, _)| *id == b_id),
        "向量路 B 应在场（rank2 = 1/62）：{before:?}"
    );

    // 显式注入缺省值 → 融合输出逐位一致（id 序 + 分数）
    lt.apply_search_tuning(SearchTuning {
        road_weights: (1.0, 1.0),
        ..lt.search_tuning()
    });
    let after = snapshot(
        &lt.hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap(),
    );
    assert_eq!(
        before, after,
        "缺省槽位与显式 (1.0, 1.0) 必须逐位一致（零漂移铁则）"
    );
}

// ---- M27：W6/W3/W1 检索校准三键 ----

/// rerank 文本 `meta=false` 恒等 [`Lingtai::embed_text`]（有/无 title
/// 两形态逐字节——W6 缺省零漂移锁；M35 起第三参事件日期在 meta=false
/// 下不参与）。
#[test]
fn rerank_text_plain_is_embed_text() {
    let mem = |title: Option<&str>| Memory {
        id: "m-plain".into(),
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: title.map(str::to_string),
        body: "统一使用 pnpm 安装依赖".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec!["fe".into()],
        sources: vec![],
        created_at: "2026-11-21T08:00:00Z".into(),
        modified_at: "2026-11-21T08:00:00Z".into(),
        last_accessed_at: None,
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: "2026-11-21T08:00:00Z".into(),
        pinned: false,
    };
    for m in [mem(Some("构建约定")), mem(None)] {
        assert_eq!(
            SearchEngine::rerank_text(&m, false, Some("2026-03-15")),
            Lingtai::embed_text(&m),
            "meta=false 必须逐字节恒等 embed_text（{:.12}… 形态）",
            m.title.as_deref().unwrap_or("<无标题>")
        );
    }
}

/// rerank 文本 `meta=true`（M35 事件时间口径）：事件日期 Some → 追加
/// `\n[YYYY-MM-DD] tags: a,b`（日期**只**来自 transcript `at` 回溯——
/// created_at 行时间不参与）；事件日期 None → **无日期段**（整行不
/// 追加，tags 也不挂——回溯失败不回落行时间字段，语义诚实：M33
/// temporal 实验判负根因即两层时间错位）。
#[test]
fn rerank_text_meta_appends_event_date_and_tags() {
    let mem = |tags: Vec<&str>, created_at: &str| Memory {
        id: "m-meta".into(),
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("T".into()),
        body: "B".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: tags.into_iter().map(str::to_string).collect(),
        sources: vec![],
        created_at: created_at.into(),
        modified_at: created_at.into(),
        last_accessed_at: None,
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: created_at.into(),
        pinned: false,
    };
    assert_eq!(
        SearchEngine::rerank_text(
            &mem(vec!["a", "b"], "2026-11-21T08:00:00Z"),
            true,
            Some("2026-03-15")
        ),
        "T\n\nB\n[2026-03-15] tags: a,b",
        "日期段 = 事件日期（transcript at），非 created_at"
    );
    // tags 空：止于 `]`，无 " tags:" 尾巴
    assert_eq!(
        SearchEngine::rerank_text(
            &mem(vec![], "2026-11-21T08:00:00Z"),
            true,
            Some("2026-03-15")
        ),
        "T\n\nB\n[2026-03-15]"
    );
    // 事件日期 None：无日期段——created_at（2026-11-21）不得回落顶替
    //（M35 行为变化锁：现状 M27 是 created_at 恒在前缀）
    assert_eq!(
        SearchEngine::rerank_text(&mem(vec!["a"], "2026-11-21T08:00:00Z"), true, None),
        "T\n\nB",
        "无事件日期 = 无日期段，不回落行时间"
    );
}

/// rerank 精排文本上下文开关贯通（M27 W6，[`Lingtai::set_rerank_meta`]；
/// M35 Task 1 事件时间口径更新）：缺省 false = 精排请求 texts 为嵌入
/// 文本形态（无 `\n[` 上下文行——缺省零漂移锁）；true 后每条 text 追加
/// `\n[YYYY-MM-DD] tags: …`——日期取记忆 `lt:t:` 指针回溯的 transcript
/// `at`（mock 数据补 transcript 行使回溯可达），与
/// [`Lingtai::rerank_text`] 产出逐字节一致。
#[tokio::test]
async fn rerank_meta_sends_context() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // (记忆, 回溯可得的事件日期面) 成对收集——精确断言用
    let mut mems: Vec<Memory> = Vec::with_capacity(3);
    let mut event_dates: Vec<String> = Vec::with_capacity(3);
    for i in 0..3 {
        // M35：语料带 lt:t: 指针 + transcript 行在库（回溯可达）
        let row = lt
            .store
            .upsert_transcript_tristate_timed(
                &NewTranscript {
                    owner: "hjx".into(),
                    machine: "mac-1".into(),
                    project: "p".into(),
                    session_id: format!("s-{i}"),
                    agent: "claude-code".into(),
                    content: format!("会话原文 {i}"),
                    untrusted: false,
                },
                None,
            )
            .await
            .unwrap()
            .record;
        let pointer = format!(
            "lt:t:mac-1:s-{i}:{}",
            lingtai_types::pointer::content_hash16(&row.content)
        );
        event_dates.push(
            lingtai_types::pointer::rfc3339_date_face(&row.at)
                .unwrap()
                .to_string(),
        );
        let mut m = sem(
            Some(&format!("精排上下文语料{i}")),
            &format!("rerank 上下文正文编号 {i}，内容互异"),
            "personal:hjx",
        );
        m.sources = vec![pointer];
        mems.push(lt.add(m).await.unwrap());
    }
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
        )
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"index": 0, "score": 0.0}
        ])))
        .expect(2)
        .mount(&server)
        .await;
    lt.set_reranker(Some(
        Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            ..Default::default()
        })
        .unwrap(),
    ));

    // 第一次：缺省 false（嵌入文本形态）；第二次：true（追加上下文）
    let _ = lt
        .hybrid_search("rerank", &MemFilter::default(), 10)
        .await
        .unwrap();
    lt.apply_search_tuning(SearchTuning {
        rerank_meta: true,
        ..lt.search_tuning()
    });
    let _ = lt
        .hybrid_search("rerank", &MemFilter::default(), 10)
        .await
        .unwrap();

    let reqs = server.received_requests().await.unwrap();
    let rr: Vec<&wiremock::Request> = reqs
        .iter()
        .filter(|r| r.url.path().ends_with("/rerank"))
        .collect();
    assert_eq!(rr.len(), 2, "两次检索各恰一次精排调用");
    let texts_of = |i: usize| -> Vec<String> {
        rr[i].body_json::<serde_json::Value>().unwrap()["texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    // 缺省 false：无 "\n[" 上下文行，逐条等于 embed_text 产出
    let plain = texts_of(0);
    assert!(
        !plain.iter().any(|t| t.contains("\n[")),
        "缺省精排文本不得带上下文行：{plain:?}"
    );
    for t in &plain {
        assert!(
            mems.iter().any(|m| &Lingtai::embed_text(m) == t),
            "缺省精排文本应逐字节等于 embed_text：{t}"
        );
    }
    // true：每条含 "[2026-" 日期前缀（transcript at 的日期面），逐条等于
    // rerank_text(m, true, Some(事件日期面)) 产出
    let meta = texts_of(1);
    assert_eq!(meta.len(), mems.len(), "精排窗含全部语料：{meta:?}");
    assert!(
        meta.iter().all(|t| t.contains("[2026-")),
        "meta 精排文本应含事件日期前缀：{meta:?}"
    );
    for t in &meta {
        assert!(
            mems.iter()
                .zip(&event_dates)
                .any(|(m, d)| &SearchEngine::rerank_text(m, true, Some(d)) == t),
            "meta 精排文本应逐字节等于 rerank_text(m, true, Some(at 日期面))：{t}"
        );
    }
}

// ---- M35 Task 1：rerank 精排日期源事件时间化（回溯三态） ----

/// M35 Task 1 测试基建：嵌入/精排全套 mock 的 Lingtai（rerank_meta
/// 已开）+ 单条语料（sources/scope 由调用方给）。返回 (lt, 语料行,
/// mock server)——各测从 server 回读 /rerank 请求 texts 断言。
async fn rerank_scaffold(
    sources: Vec<String>,
    scope: &str,
) -> (Lingtai, Memory, MockServer, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut m = sem(Some("m35 语料"), "m35 rerank 事件时间正文", scope);
    m.sources = sources;
    let mem = lt.add(m).await.unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"index": 0, "score": 0.0}
        ])))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    lt.set_reranker(Some(
        Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            ..Default::default()
        })
        .unwrap(),
    ));
    lt.apply_search_tuning(SearchTuning {
        rerank_meta: true,
        ..lt.search_tuning()
    });
    (lt, mem, server, dir)
}

/// scaffold 检索后的 /rerank 请求 texts。
async fn rerank_texts_of(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().ends_with("/rerank"))
        .flat_map(|r| {
            r.body_json::<serde_json::Value>().unwrap()["texts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// 测①（M35 回溯成功 → 事件时间）：语料带新格式 `lt:t:` 指针、库内有
/// 对应 transcript 行 → 精排文本日期段 = 该行 `at` 的日期面（逐字节
/// 等于 rerank_text(m, true, Some(at 面))——非记忆行时间字段）。
#[tokio::test]
async fn rerank_meta_traces_event_date_from_transcript() {
    let content = "m35 会话原文：统一用 pnpm。";
    let pointer = format!(
        "lt:t:mac-1:s-1:{}",
        lingtai_types::pointer::content_hash16(content)
    );
    let (lt, mem, server, _dir) = rerank_scaffold(vec![pointer], "personal:hjx").await;
    let row = lt
        .store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "hjx".into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record;
    let at_face = lingtai_types::pointer::rfc3339_date_face(&row.at)
        .unwrap()
        .to_string();
    let _ = lt
        .hybrid_search("m35 rerank", &MemFilter::default(), 10)
        .await
        .unwrap();
    let texts = rerank_texts_of(&server).await;
    assert_eq!(texts.len(), 1, "精排恰一次调用一条文本：{texts:?}");
    assert_eq!(
        texts[0],
        SearchEngine::rerank_text(&mem, true, Some(&at_face)),
        "日期段 = transcript at 的日期面（事件时间）"
    );
    assert!(texts[0].contains(&format!("\n[{at_face}]")), "{}", texts[0]);
}

/// 测②（M35 无指针 → 无日期段）：sources 无 `lt:t:` 指针（另有
/// `lt:file:`）→ 精排文本 = 嵌入文本形态（无 `\n[` 日期段，tags 也不
/// 挂——不回落行时间字段；M27 现状是 created_at 恒在前缀，行为变化锁）。
#[tokio::test]
async fn rerank_meta_without_pointer_omits_date_segment() {
    let (lt, mem, server, _dir) =
        rerank_scaffold(vec!["lt:file:x.md".into()], "personal:hjx").await;
    let _ = lt
        .hybrid_search("m35 rerank", &MemFilter::default(), 10)
        .await
        .unwrap();
    let texts = rerank_texts_of(&server).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(
        texts[0],
        Lingtai::embed_text(&mem),
        "无指针 = 无日期段 = 纯嵌入文本形态"
    );
}

/// 测③（M35 回溯 missing → 无日期段）：指针指向不存在的会话（库内
/// 无行）→ 无日期段（不猜日期、不回落行时间）。team scope（owner
/// 反解失败）同形——scope 无 personal 前缀即无 owner 可定位会话行，
/// R-M31-5 递延口径在检索面的等价物。
#[tokio::test]
async fn rerank_meta_missing_pointer_omits_date_segment() {
    // missing：会话无行
    let pointer = format!(
        "lt:t:mac-1:s-none:{}",
        lingtai_types::pointer::content_hash16("任意")
    );
    let (lt, mem, server, _dir) = rerank_scaffold(vec![pointer], "personal:hjx").await;
    let _ = lt
        .hybrid_search("m35 rerank", &MemFilter::default(), 10)
        .await
        .unwrap();
    let texts = rerank_texts_of(&server).await;
    assert_eq!(texts.len(), 1);
    assert_eq!(
        texts[0],
        Lingtai::embed_text(&mem),
        "missing 指针 = 无日期段"
    );
}

/// 改写双路分派贯通（M27 W3，[`Lingtai::set_rewrite_both`]）：chat
/// 改写 mock 恒回固定产物 R；缺省 both=false 时查询嵌入入参 = 原查询
/// （M17「向量路不吃改写产物」现状零漂移锁）；both=true 后入参 = R。
#[tokio::test]
async fn rewrite_both_feeds_rewriter_output_to_embed() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    lt.add(sem(
        Some("部署笔记"),
        "部署需要 keyword甲 与 keyword乙 两项前置工作",
        "personal:hjx",
    ))
    .await
    .unwrap();
    let server = MockServer::start().await;
    // chat 改写：恒回固定产物 R
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "keyword甲 keyword乙"}}]
        })))
        .mount(&server)
        .await;
    // 查询嵌入：任意入参应答（入参形态由 received_requests 断言）
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
        )
        .mount(&server)
        .await;
    lt.set_query_rewriter(Some(
        ChatClient::new(&ChatCfg {
            base_url: server.uri(),
            model: "test-model".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let q = "生产环境怎么配参数";
    let _ = lt.hybrid_search(q, &MemFilter::default(), 5).await.unwrap();
    lt.apply_search_tuning(SearchTuning {
        rewrite_both: true,
        ..lt.search_tuning()
    });
    let _ = lt.hybrid_search(q, &MemFilter::default(), 5).await.unwrap();

    let reqs = server.received_requests().await.unwrap();
    let embeds: Vec<&wiremock::Request> = reqs
        .iter()
        .filter(|r| r.url.path().ends_with("/embeddings"))
        .collect();
    assert_eq!(embeds.len(), 2, "两次检索各恰一次查询嵌入");
    let input_of = |i: usize| -> String {
        embeds[i].body_json::<serde_json::Value>().unwrap()["input"][0]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        input_of(0),
        q,
        "缺省 both=false：向量路吃原查询（M17 现状零漂移锁）"
    );
    assert_eq!(
        input_of(1),
        "keyword甲 keyword乙",
        "both=true：向量路嵌入输入改吃改写产物 R"
    );
    // 改写恰两次（一次改写两处 BM25 执行共用——与 M17 口径一致）
    let chats = reqs
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .count();
    assert_eq!(chats, 2);
}

/// 召回窗槽位贯通（M27 W1，[`Lingtai::set_hybrid_recall`]）：
/// - 融合路无过滤：两路 over-fetch 条数直读槽位——45 条 BM25 命中
///   语料 + 向量路空（库内无向量）、超大 limit 下返回条数即窗（沿
///   BM25_WEIGHT_WINDOW_CAP 既有测试形态）：缺省 30 与改前逐位一致
///   （零漂移锁）；set 40 → 40；0 钳 1。
/// - 融合路过滤在场：窗 = `min(CAP, max(槽位, 3×limit))`——knn 下推
///   的 k 即窗宽（TouchFail 记录面；空库零命中不碍断言）：缺省
///   `min(200, max(30, 3×10)) = 30`；set 40 → `min(200, max(40, 30))
///   = 40`；set 250 → CAP=200 钳制保留。
/// - 纯 BM25 降级路：候选窗 `min(CAP, max(limit, 槽位))` 同读槽位
///   ——窗只放大候选面，加权（reweight）才能把窗外条目推入截断内：
///   两词条语料（40 条双命中 + 1 条单命中高置信），单命中条 BM25
///   严格居尾（少一词条的正贡献）；limit=40 时缺省窗 max(40,30)=40
///   恰把它关在窗外（与改前逐位一致），set 41 后入窗经 confidence
///   加权上位浮现。
#[tokio::test]
async fn hybrid_recall_slot_widens_window() {
    // 融合路（embedder 在场，无过滤）：recall = 槽位
    {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        for i in 0..45u32 {
            lt.add(sem(
                None,
                &format!("窗位语料编号{i:03}，内容互异"),
                "personal:hjx",
            ))
            .await
            .unwrap();
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let hits = lt
            .hybrid_search("窗位", &MemFilter::default(), 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 30, "缺省槽位 30：与改前逐位一致（零漂移锁）");
        lt.apply_search_tuning(SearchTuning {
            hybrid_recall: 40,
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search("窗位", &MemFilter::default(), 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 40, "槽位 40：BM25 路 over-fetch 随槽位扩窗");
        lt.apply_search_tuning(SearchTuning {
            hybrid_recall: 0,
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search("窗位", &MemFilter::default(), 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "0 钳 1（退化配置守卫）");
    }
    // 融合路（过滤在场）：窗 = min(CAP, max(槽位, 3×limit))，knn 的
    // k 即窗宽（TouchFail 的 knn_ranged 记录面）
    {
        let dir = tempfile::tempdir().unwrap();
        let inner =
            lingtai_store::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
                .unwrap();
        let inject = std::sync::Arc::new(TouchFail {
            inner: std::sync::Arc::new(inner),
            fail_list: std::sync::atomic::AtomicBool::new(false),
            knn_ks: Default::default(),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
            touch_forward: std::sync::atomic::AtomicBool::new(false),
            touch_gate: tokio::sync::watch::channel(false).1,
        });
        let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
            .await
            .unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        let view =
            lingtai_store::backend::ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());

        let _ = lt
            .hybrid_search_visible("窗位", &MemFilter::default(), &view, 10)
            .await
            .unwrap();
        assert_eq!(
            inject.knn_ks.lock().unwrap().last(),
            Some(&30),
            "缺省窗 min(200, max(30, 3×10)) = 30：与改前逐位一致"
        );
        lt.apply_search_tuning(SearchTuning {
            hybrid_recall: 40,
            ..lt.search_tuning()
        });
        let _ = lt
            .hybrid_search_visible("窗位", &MemFilter::default(), &view, 10)
            .await
            .unwrap();
        assert_eq!(
            inject.knn_ks.lock().unwrap().last(),
            Some(&40),
            "槽位 40：窗 min(200, max(40, 3×10)) = 40"
        );
        lt.apply_search_tuning(SearchTuning {
            hybrid_recall: 250,
            ..lt.search_tuning()
        });
        let _ = lt
            .hybrid_search_visible("窗位", &MemFilter::default(), &view, 10)
            .await
            .unwrap();
        assert_eq!(
            inject.knn_ks.lock().unwrap().last(),
            Some(&lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP),
            "CAP = 200 钳制保留（防无界召回）"
        );
    }
    // 纯 BM25 降级路（embedder None）：窗 = min(CAP, max(limit, 槽位))，
    // 窗外条目经加权上位 = 窗宽的可观察面
    {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        // 40 条双词条命中（连接 + 耗尽，confidence 0）+ 1 条单词条命中
        // （只含连接，confidence 1.0）——单词条条 BM25 分严格居尾
        // （少「耗尽」一词的正贡献）
        for i in 0..40u32 {
            let mut m = sem(
                None,
                &format!("连接 耗尽 编号{i:02}语料互异"),
                "personal:hjx",
            );
            m.confidence = 0.0;
            lt.add(m).await.unwrap();
        }
        let mut target = sem(None, "连接 备注长尾文字若干占位", "personal:hjx");
        target.confidence = 1.0;
        let target = lt.add(target).await.unwrap();
        lt.apply_search_tuning(SearchTuning {
            search_weights: lingtai_search::vector::SearchWeights {
                recency_weight: 0.0,
                confidence_weight: 10.0,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });

        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 40)
            .await
            .unwrap();
        assert_eq!(hits.len(), 40, "缺省窗 max(40, 30) = 40：与改前逐位一致");
        assert!(
            !hits.iter().any(|h| h.id == target.id),
            "缺省窗 40 恰把 BM25 第 41 名（单词条高置信）关在窗外（零漂移锁）"
        );
        lt.apply_search_tuning(SearchTuning {
            hybrid_recall: 41,
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 40)
            .await
            .unwrap();
        assert_eq!(hits.len(), 40);
        assert!(
            hits.iter().any(|h| h.id == target.id),
            "槽位 41：窗 max(40, 41) = 41 入窗，confidence 加权上位浮现"
        );
    }
}

#[tokio::test]
async fn embedder_none_hybrid_equals_bm25() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let a = lt
        .add(sem(
            Some("包管理"),
            "统一使用 pnpm 安装依赖，禁止混用 npm",
            "personal:hjx",
        ))
        .await
        .unwrap();
    let b = lt
        .add(sem(
            Some("包管理乙"),
            "统一使用 pnpm 执行脚本，禁止混用 yarn",
            "team:eng",
        ))
        .await
        .unwrap();
    let _ = b;

    let sync = lt.search("pnpm 依赖", &MemFilter::default(), 10).unwrap();
    assert!(sync.iter().any(|h| h.id == a.id));
    let hybrid = lt
        .hybrid_search("pnpm 依赖", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        sync.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        hybrid.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        "embedder None → hybrid 等价纯 BM25"
    );
}

#[tokio::test]
async fn query_embed_failure_degrades_to_pure_bm25() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let a = lt
        .add(sem(
            None,
            "统一使用 pgbouncer 缓解连接耗尽的问题",
            "personal:hjx",
        ))
        .await
        .unwrap();
    lt.store.upsert_vector(&a.id, 2, &[0.9, 0.1]).await.unwrap();

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let hits = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == a.id),
        "查询嵌入失败 → warn 降级为纯 BM25，命中不丢：{hits:?}"
    );
}

#[tokio::test]
async fn vector_path_respects_mem_filter() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let (a_id, _b_id) = seed_semantic_neighbors(&lt).await;
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // scope 过滤：A 在 personal:hjx，filter scope=team:eng → 向量路不得浮现 A
    let f = MemFilter {
        scope: Some(vec!["team:eng".into()]),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
    assert!(
        !hits.iter().any(|h| h.id == a_id),
        "向量路须遵守 scope 过滤"
    );

    // type 过滤：A 是 semantic，filter type=episodic → 不浮现
    let f = MemFilter {
        type_: Some(vec![MemoryType::Episodic]),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
    assert!(!hits.iter().any(|h| h.id == a_id), "向量路须遵守 type 过滤");

    // conflict 状态：A 置 conflict 后对任何查询不可见（向量路同样遵守）
    lt.set_status(&a_id, MemoryStatus::Conflict, "dream", "audit: 矛盾", None)
        .await
        .unwrap();
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert!(
        !hits.iter().any(|h| h.id == a_id),
        "conflict 不得经向量路浮现"
    );
}

/// R-M4-1（hybrid 层验收，sqlite 后端）：被过滤项占满向量路 top-30
/// 窗口时，窗口外的合格项仍须经向量路召回。35 条 scope=team:eng 的
/// 近邻填充项 + 1 条 scope=personal:hjx 的远邻合格项（查询向量贴近
/// 填充、远离合格）；MemFilter scope=personal:hjx 下 BM25 路零命中
/// （填充项被 scope 过滤、合格项与查询零词重叠）→ 命中只能来自
/// 向量路的 pre-filter 召回（knn 过滤后取 top-30，而非过滤前）。
#[tokio::test]
async fn hybrid_vector_path_recalls_beyond_filtered_top30() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    for i in 0..35 {
        let m = lt
            .add(sem(
                None,
                &format!("前端构建填充正文编号 {i:02}，内容互不相同"),
                "team:eng",
            ))
            .await
            .unwrap();
        lt.store
            .upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
            .await
            .unwrap();
    }
    let qualified = lt.add(sem(None, A_BODY, "personal:hjx")).await.unwrap();
    lt.store
        .upsert_vector(&qualified.id, 2, &[0.1, 0.99])
        .await
        .unwrap();

    let f = MemFilter {
        scope: Some(vec!["personal:hjx".into()]),
        ..MemFilter::default()
    };
    // 前置：BM25 路（scope 过滤后）对查询零命中——命中只能来自向量路
    assert!(
        lt.search(QUERY, &f, 10).unwrap().is_empty(),
        "前置失败：BM25 路应零命中（语料需换词）"
    );
    let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
    assert!(
        hits.iter().any(|h| h.id == qualified.id),
        "过滤项占满 top-30 窗口时窗口外合格项必须召回（R-M4-1）：{hits:?}"
    );
}

#[tokio::test]
async fn rerank_top_window_configurable() {
    // [search] rerank_top（M26+）：缺省 20 = 现状；扩窗后送精排的
    // 条数随窗口走（mock 请求 texts 长度断言），窗外条目仍融合序
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    for i in 0..22 {
        let m = lt
            .add(sem(None, &format!("窗口语料条目 {i} 各异"), "personal:hjx"))
            .await
            .unwrap();
        lt.store
            .upsert_vector(&m.id, 2, &[0.9 - (i % 5) as f32 * 0.1, 0.1])
            .await
            .unwrap();
    }
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
        )
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    // 缺省窗 20：mock 按实际到达条数回序（score 全 0 = 融合序保持，
    // 请求体长度即断言面——wiremock body_partial_json 不便数组长，
    // 改用回调式响应按请求回填 + 长度断言走期望计数）
    let hit20 = Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"index": 0, "score": 0.0}
        ])))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    lt.set_reranker(Some(
        Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            ..Default::default()
        })
        .unwrap(),
    ));
    let _ = lt
        .hybrid_search("窗口", &MemFilter::default(), 22)
        .await
        .unwrap();
    drop(hit20);
    // mock 请求体里 texts 数量：经 server 收到的请求核对
    let reqs: Vec<_> = server.received_requests().await.unwrap();
    let rr: Vec<&wiremock::Request> = reqs
        .iter()
        .filter(|r| r.url.path().ends_with("/rerank"))
        .collect();
    assert_eq!(rr.len(), 1);
    let texts = rr[0].body_json::<serde_json::Value>().unwrap()["texts"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(texts, 20, "缺省精排窗 = 20");
    // 扩窗 22：再跑一次，请求 texts = 22
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"index": 0, "score": 0.0}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    lt.apply_search_tuning(SearchTuning {
        rerank_top: 22,
        ..lt.search_tuning()
    });
    let _ = lt
        .hybrid_search("窗口", &MemFilter::default(), 22)
        .await
        .unwrap();
    let reqs2: Vec<_> = server.received_requests().await.unwrap();
    let rr2: Vec<&wiremock::Request> = reqs2
        .iter()
        .filter(|r| r.url.path().ends_with("/rerank"))
        .collect();
    assert_eq!(rr2.len(), 2);
    let texts2 = rr2[1].body_json::<serde_json::Value>().unwrap()["texts"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(texts2, 22, "扩窗后精排窗随 rerank_top");
}

#[tokio::test]
async fn rerank_rewrites_fused_order_and_failure_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 3 条 BM25 均命中「rerank」的记忆 + 各自向量（两路均有候选）
    let mut mems: Vec<Memory> = Vec::with_capacity(3);
    for i in 0..3 {
        mems.push(
            lt.add(sem(
                Some(&format!("排序标题{i}")),
                &format!("rerank 关键词正文编号 {i}，内容各不相同"),
                "personal:hjx",
            ))
            .await
            .unwrap(),
        );
    }
    for (i, m) in mems.iter().enumerate() {
        lt.store
            .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.1, 0.1])
            .await
            .unwrap();
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
        )
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // 先取无 reranker 的融合序（顺序的期望基准）
    let order0: Vec<String> = lt
        .hybrid_search("rerank", &MemFilter::default(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(order0.len(), 3);

    // rerank mock：请求体 = {query, texts=[order0 的 title\n\nbody 顺序]}，反序返回
    let mut texts0: Vec<String> = Vec::with_capacity(order0.len());
    for id in &order0 {
        let m = lt.get(id).await.unwrap().unwrap();
        texts0.push(match &m.title {
            Some(t) => format!("{t}\n\n{}", m.body),
            None => m.body,
        });
    }
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .and(body_json(json!({"query": "rerank", "texts": texts0})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"index": 2, "score": 0.9},
            {"index": 1, "score": 0.5},
            {"index": 0, "score": 0.1},
        ])))
        .expect(1)
        .mount(&server)
        .await;
    lt.set_reranker(Some(
        Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            ..Default::default()
        })
        .unwrap(),
    ));

    let hits = lt
        .hybrid_search("rerank", &MemFilter::default(), 10)
        .await
        .unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![order0[2].as_str(), order0[1].as_str(), order0[0].as_str()],
        "reranker 应把融合序改写为精排序"
    );

    // rerank 500 → warn，融合序保持
    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(500).set_body_string("rerank boom"))
        .mount(&server2)
        .await;
    lt.set_reranker(Some(
        Reranker::new(&RerankerCfg {
            base_url: server2.uri(),
            ..Default::default()
        })
        .unwrap(),
    ));
    let hits = lt
        .hybrid_search("rerank", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        order0,
        "rerank 失败 → 融合序保持"
    );
}

#[tokio::test]
async fn embed_memory_upserts_text_shape_and_degrades() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 3).unwrap();
    let m = lt
        .add(sem(
            Some("嵌入标题"),
            "嵌入正文内容至少十个字符",
            "personal:hjx",
        ))
        .await
        .unwrap();

    // embedder None → Ok 空转，无向量行
    lt.embed_memory(&m.id).await.unwrap();
    assert!(lt.store.get_all_vectors().await.unwrap().is_empty());

    // 正常：请求体 = title + "\n\n" + body；向量行按返回维度落库
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(json!({
            "model": "test-embed-model",
            "input": ["嵌入标题\n\n嵌入正文内容至少十个字符"],
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.1, 0.2, 0.3]}]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    lt.embed_memory(&m.id).await.unwrap();
    let all = lt.store.get_all_vectors().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].0, m.id);
    assert_eq!(all[0].1, 3);
    assert_eq!(all[0].2, vec![0.1, 0.2, 0.3]);
    server.verify().await;

    // LLM 失败 → Err（调用方 warn，不阻断主路径）
    let server500 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server500)
        .await;
    lt.set_embedder(Some(embedder_for(&server500.uri())));
    assert!(lt.embed_memory(&m.id).await.is_err());

    // 不存在的 id → Err
    assert!(lt.embed_memory("01NOPE").await.is_err());
}

#[tokio::test]
async fn backfill_embeds_missing_in_batches_and_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    for i in 0..3 {
        lt.add(sem(
            Some(&format!("回填标题{i}")),
            &format!("回填正文内容编号 {i}，各不相同"),
            "personal:hjx",
        ))
        .await
        .unwrap();
    }

    // 无 embedder → 0/0 空转（能力关闭不报错）
    let rep = lt.backfill_embeddings(32).await.unwrap();
    assert_eq!(
        rep,
        BackfillReport {
            embedded: 0,
            errors: 0,
            stale: 0,
            skipped: 0,
            ..Default::default()
        }
    );

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.1, 0.2]}]})),
        )
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let rep = lt.backfill_embeddings(2).await.unwrap(); // batch=2 → 分两批
    assert_eq!(rep.embedded, 3);
    assert_eq!(rep.errors, 0);
    assert_eq!(lt.store.get_all_vectors().await.unwrap().len(), 3);

    // 幂等：再跑 → embedded=0
    let rep2 = lt.backfill_embeddings(32).await.unwrap();
    assert_eq!(rep2.embedded, 0);
    assert_eq!(rep2.errors, 0);
}

#[tokio::test]
async fn rerank_duplicate_indices_deduped_no_repeated_hits() {
    // T9-M1：rerank 服务端畸形返回重复 index（如 [(0,0.9),(0,0.5),(1,0.3)]）
    // → reordered 收同一 id 两次，补尾循环只补缺失不去重 → 结果重复 +
    // truncate 后净丢尾部候选。修复后：同一 index 只收一次，候选全保留。
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut mems: Vec<Memory> = Vec::with_capacity(3);
    for i in 0..3 {
        mems.push(
            lt.add(sem(
                Some(&format!("去重标题{i}")),
                &format!("rerank 关键词去重正文编号 {i}，内容互不相同"),
                "personal:hjx",
            ))
            .await
            .unwrap(),
        );
    }
    for (i, m) in mems.iter().enumerate() {
        lt.store
            .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.1, 0.1])
            .await
            .unwrap();
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
        )
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let order0: Vec<String> = lt
        .hybrid_search("rerank", &MemFilter::default(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(order0.len(), 3);

    // rerank mock：畸形返回重复 index 0 两次
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"index": 0, "score": 0.9},
            {"index": 0, "score": 0.5},
            {"index": 1, "score": 0.3},
        ])))
        .expect(1)
        .mount(&server)
        .await;
    lt.set_reranker(Some(
        Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            ..Default::default()
        })
        .unwrap(),
    ));

    let hits = lt
        .hybrid_search("rerank", &MemFilter::default(), 10)
        .await
        .unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    let mut uniq = ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), ids.len(), "结果不得出现重复 id：{ids:?}");
    assert_eq!(ids.len(), 3, "3 条候选全部保留（不净丢尾部）：{ids:?}");
    server.verify().await;
}

#[tokio::test]
async fn query_embed_failure_degrade_keeps_full_limit_beyond_recall() {
    // T9-M2：查询嵌入失败降级为纯 BM25 时须与 embedder-None 路径一致，
    // 尊重全量 limit——不得复用按 HYBRID_RECALL=30 截断的 bm25 结果。
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    // 40 条均命中「降级」的记忆：BM25 命中数 > 30（HYBRID_RECALL）
    for i in 0..40 {
        lt.add(sem(
            Some(&format!("降级标题{i:02}")),
            &format!("降级正文包含回填关键词，编号 {i:02} 各不相同"),
            "personal:hjx",
        ))
        .await
        .unwrap();
    }
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let hits = lt
        .hybrid_search("降级", &MemFilter::default(), 50)
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        40,
        "嵌入失败降级路径须尊重全量 limit（不得封顶 30）"
    );
}

#[tokio::test]
async fn backfill_counts_errors_without_looping() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    for i in 0..3 {
        lt.add(sem(
            Some(&format!("失败回填标题{i}")),
            &format!("失败回填正文编号 {i}，各不相同"),
            "personal:hjx",
        ))
        .await
        .unwrap();
    }
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // 失败行保持缺失：本调用内不重复拾取（否则死循环），计数后终止
    let rep = lt.backfill_embeddings(2).await.unwrap();
    assert_eq!(rep.embedded, 0);
    assert_eq!(rep.errors, 3);
    assert!(lt.store.get_all_vectors().await.unwrap().is_empty());
}

// ---- 段向量回填 + 强制重嵌（embedding 回填的两个缺口） ----

/// 段向量回填：采集时没有 embedder 的段只有 BM25 文档、没有向量——此前
/// `backfill_embeddings` 只覆盖记忆，这类段永远进不了向量召回。补上
/// embedder 后一次回填：可入索引的活段有向量行；不可信段与 PDF 分块键段
/// 不补（补了等于进向量召回）；只写向量不写段文档（文档采集时已入索引，
/// 再写一遍出重复文档——原始命中列表前后逐项相同）。
#[tokio::test]
async fn backfill_embeds_missing_transcript_vectors_without_duplicating_docs() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let nt = |session_id: &str, content: &str, untrusted: bool| NewTranscript {
        owner: "o1".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: session_id.into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted,
    };
    let live = lt
        .capture_transcript(&nt("s-live", "回填前的活段正文，关键词松果", false))
        .await
        .unwrap()
        .record;
    let untrusted = lt
        .capture_transcript(&nt("s-untrusted", "不可信段正文，关键词松果", true))
        .await
        .unwrap()
        .record;
    let pdf = lt
        .capture_transcript(&nt(
            "doc-a-p001-w001",
            "PDF 分块键段正文，关键词松果",
            false,
        ))
        .await
        .unwrap()
        .record;

    let before = lt.search.transcript_index_search("松果", "o1", 10).unwrap();
    assert_eq!(
        before.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![live.id.as_str()],
        "采集时无 embedder：BM25 文档已在"
    );

    let server = any_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    let rep = lt.backfill_embeddings(32).await.unwrap();
    assert_eq!(
        (
            rep.embedded,
            rep.errors,
            rep.segments_embedded,
            rep.segment_errors
        ),
        (0, 0, 1, 0)
    );
    assert_eq!(transcript_vec_rows(dir.path(), &live.id), 1, "活段补上向量");
    assert_eq!(
        transcript_vec_rows(dir.path(), &untrusted.id),
        0,
        "不可信段不补"
    );
    assert_eq!(
        transcript_vec_rows(dir.path(), &pdf.id),
        0,
        "PDF 分块键段不补"
    );

    let after = lt.search.transcript_index_search("松果", "o1", 10).unwrap();
    assert_eq!(before, after, "只写向量不写段文档——原始命中列表逐项不变");

    // 幂等：再跑零嵌入
    let again = lt.backfill_embeddings(32).await.unwrap();
    assert_eq!((again.embedded, again.segments_embedded), (0, 0));
}

/// 段行已清理（正文清空）而索引里还留着它的文档或向量时——摘索引失败、
/// 升级前孤儿清理留下的存量——段检索通道不出命中：出了就是片段为空的
/// 命中，还占名额。在场段照常命中。
#[tokio::test]
async fn transcript_search_never_returns_purged_segments() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let server = any_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    let nt = |session_id: &str, content: &str| NewTranscript {
        owner: "o1".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: session_id.into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted: false,
    };
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..SearchTuning::default()
    });
    let gone = lt
        .capture_transcript(&nt("s-gone", "已清理段正文，关键词松果"))
        .await
        .unwrap()
        .record;
    let live = lt
        .capture_transcript(&nt("s-live", "在场段正文，关键词松果"))
        .await
        .unwrap()
        .record;
    // 只 tombstone、不摘索引（直调存储——模拟摘索引失败 / 升级前的存量）
    lt.store
        .tombstone_transcript_sessions(
            "o1",
            "mac1",
            &["s-gone".to_string()],
            "2026-12-13T00:00:00.000000000Z",
        )
        .await
        .unwrap();
    assert!(
        lt.search
            .transcript_index_search("松果", "o1", 10)
            .unwrap()
            .iter()
            .any(|(id, _)| *id == gone.id),
        "前提：段索引文档还在"
    );

    let hits = lt.transcript_search("松果", "o1", 10, None).await.unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert!(ids.contains(&live.id.as_str()), "在场段照常命中：{ids:?}");
    assert!(
        !ids.contains(&gone.id.as_str()),
        "已清理段不出命中：{ids:?}"
    );
}

/// 段行在嵌入期间被重采删除（DELETE+INSERT 换 id）后，回填手里还攥着扫描
/// 时读到的旧记录：按旧 id 写向量不得凭空造出占位行（machine/session_id
/// NULL）——占位行会让底账整批解码失败，SQLite 形态重新开门面直接起不来。
/// 段行不在场就不写；在场的活段照常写入。
#[tokio::test]
async fn stale_segment_record_never_creates_placeholder_row() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let nt = |content: &str| NewTranscript {
        owner: "o1".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: "s-stale".into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted: false,
    };
    let first = lt
        .capture_transcript(&nt("旧段正文，关键词松果"))
        .await
        .unwrap()
        .record;
    // 同键重采：旧行物理删除，换新 id
    let second = lt
        .capture_transcript(&nt("新段正文，关键词松果"))
        .await
        .unwrap()
        .record;
    assert_ne!(first.id, second.id);

    let server = any_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // 旧记录：扫描时读到、写入前段行已不在场
    let written = lt.search.embed_transcript_vec(&first).await.unwrap();
    assert!(!written, "段行已不在场：不写");
    let conn = rusqlite::Connection::open_with_flags(
        dir.path().join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM transcripts WHERE id = ?1",
            [first.id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0, "段行已不在场：不得造出占位行");
    assert_eq!(
        transcript_vec_rows(dir.path(), &first.id),
        0,
        "不得留下孤儿向量"
    );

    // 在场的活段照常写入
    let written = lt.search.embed_transcript_vec(&second).await.unwrap();
    assert!(written, "活段：写入");
    assert_eq!(
        transcript_vec_rows(dir.path(), &second.id),
        1,
        "活段写入向量"
    );

    // 底账仍可整批解码——重新开门面不报错（先放手里的实例：段索引目录锁
    // 独占，不放手是因为锁而不是因为底账）
    drop(lt);
    drop(conn);
    Lingtai::open_with_dims(dir.path(), 2).unwrap();
}

/// 段回填按页取、按 id 游标推进：一页至多 `batch` 行完整行（不整批进内存）；
/// 失败的段保持缺失，靠游标越过它而不是靠「退出缺行集」——所以不会卡在
/// 失败行上打转。两个缺向量的段、每页一行、第一页的嵌入失败：恰一次失败、
/// 一次成功，调用有界返回。桩答的是 500——端点失败、不是内容被拒，不进退避
/// （只有 4xx 里与内容有关的那几类才记账），所以紧接着的一回就重试成功。
#[tokio::test]
async fn segment_backfill_pages_past_failed_rows_without_looping() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut ids = Vec::new();
    for s in ["s-page-b", "s-page-a"] {
        ids.push(
            lt.capture_transcript(&NewTranscript {
                owner: "o1".into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: s.into(),
                agent: "claude-code".into(),
                content: format!("分页回填段正文 {s}"),
                untrusted: false,
            })
            .await
            .unwrap()
            .record
            .id,
        );
    }
    ids.sort();

    // 第一次嵌入调用失败（id 最小的那一页），其后成功
    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    any_embedding_mount(&server).await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let rep = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        lt.backfill_embeddings(1),
    )
    .await
    .expect("回填卡在失败行上——游标没有越过它")
    .unwrap();
    assert_eq!(
        (
            rep.embedded,
            rep.errors,
            rep.segments_embedded,
            rep.segment_errors
        ),
        (0, 0, 1, 1)
    );
    assert_eq!(
        transcript_vec_rows(dir.path(), &ids[0]),
        0,
        "失败的一页保持缺失"
    );
    assert_eq!(
        transcript_vec_rows(dir.path(), &ids[1]),
        1,
        "后一页照常补上"
    );

    // 再跑一次：只剩失败的那一页，这次成功（端点类失败不记账——不在退避里坐着）
    let rep = lt.backfill_embeddings(1).await.unwrap();
    assert_eq!(
        (rep.segments_embedded, rep.segment_errors, rep.backoff),
        (1, 0, 0)
    );
    assert_eq!(transcript_vec_rows(dir.path(), &ids[0]), 1);
}

/// 强制重嵌：换嵌入模型后带指纹的记忆向量由缺行回填按指纹掉队重算，会话段向量
/// （没有哈希）管不到——那是 `reembed_step` 的事。它一步至多 `batch` 条、先记忆后会话段、
/// 各按 id 升序，拿返回的游标续跑到 `None` 恰好全库不重不漏（每个可入索引
/// 的行恰好嵌一次），向量被现行 embedder 的结果覆盖；坏游标报错；无
/// embedder 空转且游标为 `None`。
#[tokio::test]
async fn reembed_step_walks_all_rows_with_cursor_and_overwrites() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 计数型假 embeddings 服务：第 n 次调用返回 `[n / 100, 0.5]`——库内
    /// 向量值即「新模型的第几次调用」，可据此断言覆盖与调用次数。
    #[derive(Clone, Debug)]
    struct CountingEmbeddings(Arc<AtomicUsize>);
    impl wiremock::Respond for CountingEmbeddings {
        fn respond(&self, _request: &wiremock::Request) -> ResponseTemplate {
            let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [n as f32 / 100.0, 0.5]}]
            }))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 旧模型：恒 [0.9, 0.1]
    let old = any_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&old.uri())));

    let mut mem_ids: Vec<String> = Vec::new();
    for i in 0..3 {
        mem_ids.push(
            lt.add(sem(
                Some(&format!("重嵌标题{i}")),
                &format!("重嵌正文编号 {i}，各不相同"),
                "personal:hjx",
            ))
            .await
            .unwrap()
            .id,
        );
    }
    mem_ids.sort();
    let nt = |session_id: &str, untrusted: bool| NewTranscript {
        owner: "o1".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: session_id.into(),
        agent: "claude-code".into(),
        content: format!("重嵌段正文 {session_id}"),
        untrusted,
    };
    let mut all_seg_ids: Vec<String> = Vec::new();
    for s in ["s-b", "s-a", "s-c"] {
        all_seg_ids.push(
            lt.capture_transcript(&nt(s, false))
                .await
                .unwrap()
                .record
                .id,
        );
    }
    let skipped = [
        lt.capture_transcript(&nt("s-untrusted", true))
            .await
            .unwrap()
            .record
            .id,
        lt.capture_transcript(&nt("doc-a-p001-w001", false))
            .await
            .unwrap()
            .record
            .id,
    ];
    all_seg_ids.extend(skipped.iter().cloned());
    all_seg_ids.sort();
    let live_seg_ids: Vec<String> = all_seg_ids
        .iter()
        .filter(|id| !skipped.contains(id))
        .cloned()
        .collect();
    assert_eq!(live_seg_ids.len(), 3);
    // 记忆向量不由写路径产生（add 只入 BM25 索引），一律来自回填——先用旧
    // 模型回填，让全库都带旧向量；会话段在采集时已带旧向量
    let rep = lt.backfill_embeddings(32).await.unwrap();
    assert_eq!((rep.embedded, rep.segments_embedded), (3, 0));
    for (_, _, v) in lt.store.get_all_vectors().await.unwrap() {
        assert_eq!(v, vec![0.9, 0.1], "记忆的旧向量");
    }

    // 新模型
    let server = wiremock::MockServer::start().await;
    let calls = CountingEmbeddings(Arc::new(AtomicUsize::new(0)));
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(calls.clone())
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // 换模型：带指纹的三条记忆向量按指纹掉队、缺行回填重算；会话段没有哈希，不在其中。
    // 同一模型再跑：零条目
    let rep = lt.backfill_embeddings(32).await.unwrap();
    assert_eq!(
        (rep.embedded, rep.stale, rep.segments_embedded),
        (3, 3, 0),
        "换模型：带指纹的记忆向量全部重算（实得 {:?}）",
        rep
    );
    assert_eq!(calls.0.load(Ordering::SeqCst), 3, "三条记忆各恰一次");
    assert_eq!(
        lt.backfill_embeddings(32).await.unwrap(),
        BackfillReport::default(),
        "同一模型再跑：零条目"
    );
    assert_eq!(calls.0.load(Ordering::SeqCst), 3, "没再打端点");

    // 游标续跑（batch=2）：记忆两页（2 + 1），会话段三页（2 + 2 + 1）
    let mut cursor: Option<String> = None;
    let mut steps: Vec<(usize, usize, Option<String>)> = Vec::new();
    let mut guard = 0;
    loop {
        guard += 1;
        assert!(guard <= 20, "游标不前进——续跑死循环");
        let step = lt.reembed_step(2, cursor.as_deref()).await.unwrap();
        let next = step.cursor.clone();
        steps.push((
            step.report.embedded,
            step.report.segments_embedded,
            next.clone(),
        ));
        match next {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    // 期望值从排序后的 id 推出（不依赖 ULID 同毫秒内的字典序）
    let mut expect: Vec<(usize, usize, Option<String>)> = Vec::new();
    expect.push((2, 0, Some(format!("m:{}", mem_ids[1]))));
    expect.push((1, 0, Some(format!("m:{}", mem_ids[2]))));
    for page in all_seg_ids.chunks(2) {
        let embedded = page.iter().filter(|id| live_seg_ids.contains(id)).count();
        let cur = (page.len() == 2).then(|| format!("t:{}", page[1]));
        expect.push((0, embedded, cur));
    }
    assert_eq!(steps, expect, "每页的计数与游标");
    assert_eq!(
        calls.0.load(Ordering::SeqCst),
        9,
        "强制重嵌：3 条记忆 + 3 个可入索引的段各嵌一次，不重不漏（前三次是上面那次自愈）"
    );

    // 覆盖：记忆向量与新模型一致
    let mem_vecs = lt.store.get_all_vectors().await.unwrap();
    assert_eq!(mem_vecs.len(), 3);
    for (_, _, v) in &mem_vecs {
        assert_eq!(v[1], 0.5, "记忆向量已被新模型覆盖：{v:?}");
    }
    // 覆盖：段向量与新模型一致，且仅可入索引的活段有
    let conn = rusqlite::Connection::open_with_flags(
        dir.path().join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut stmt = conn
        .prepare("SELECT transcript_id, embedding FROM transcript_vec")
        .unwrap();
    let mut rows: Vec<(String, Vec<f32>)> = stmt
        .query_map([], |r| {
            let blob: Vec<u8> = r.get(1)?;
            Ok((
                r.get(0)?,
                blob.chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        rows.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
        live_seg_ids,
        "仅可入索引的活段有向量"
    );
    for (id, v) in &rows {
        assert_eq!(v[1], 0.5, "段 {id} 的向量已被新模型覆盖：{v:?}");
    }

    // 坏游标报错
    let err = lt
        .reembed_step(2, Some("x:1"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("cursor"), "{err}");
    // 无 embedder：空转且游标 None
    lt.set_embedder(None);
    let idle = lt.reembed_step(2, None).await.unwrap();
    assert_eq!(
        (
            idle.report.embedded,
            idle.report.segments_embedded,
            idle.cursor.is_none()
        ),
        (0, 0, true)
    );
}

// ---- M5-T1：检索 recency/confidence 加权 + 命中回写 ----

fn approx_f32(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-4, "{a} vs {b}");
}

/// 把一行的写入时间（`created_at` / `modified_at`）回拨到 `days_ago` 天前。
/// recency 锚点 = 最近访问 / 创建 / 修改的最晚者——「落库后从未被访问的
/// 旧行」要三个时间都老，才有别于刚落库或刚被访问的行（τ = 30 天下回拨
/// 3650 天的加成在 f32 下恰为 0.0）。经第二个连接写：库是 WAL，门面的
/// 后续读（候选元数据每次检索从底账拉）看得到。
fn age_write_times(dir: &std::path::Path, id: &str, days_ago: i64) {
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    let old = (chrono::Utc::now() - chrono::Duration::days(days_ago))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let n = conn
        .execute(
            // 三列一起拨：recency 锚点 = occurred_at 单键（① #59/#73，
            // 2026-12-31 三轮）——拨锚列本身；created/modified 随拨保持
            // 行时间面貌一致（访问/改写时间不进锚，拨不拨皆不影响排序）
            "UPDATE memories SET created_at = ?1, modified_at = ?1, occurred_at = ?1 \
             WHERE id = ?2",
            rusqlite::params![old, id],
        )
        .unwrap();
    assert_eq!(n, 1, "恰回拨这一行");
}

/// 把库里**全部**行的业务时间回拨 3650 天（recency 加成在 f32 下恰为 0.0）。
/// 跨实例逐位比分的用例用：recency 锚点读 occurred_at（① 单键——两实例
/// 各在自己的墙钟时刻落库，加成在末位上不等——回拨后因子逐位相同
///（不回拨约七分之一偶红））。
fn age_all_write_times(dir: &std::path::Path) {
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    let old = (chrono::Utc::now() - chrono::Duration::days(3650))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let n = conn
        .execute(
            "UPDATE memories SET created_at = ?1, modified_at = ?1, occurred_at = ?1",
            rusqlite::params![old],
        )
        .unwrap();
    assert!(n >= 2, "语料至少两行，实际回拨 {n} 行");
}

/// 同 RRF 分平手语料（hybrid 融合路）：A 仅 BM25 路 rank1（正文含查询
/// 短语、无向量行 → 向量路不可见），B 仅向量路 rank1（零 BM25 词重叠、
/// 向量近查询）→ 各 1/61 精确平手，融合序 a 路（BM25）在前。conf 双参。
///
/// 查询嵌入走进程内假 embeddings 端点（非 wiremock）：wiremock 在本机
/// 高并发测试负载下存在同请求重复投递的计数竞态（环境态系统代理 +
/// 连接churn，实测 reqs 翻倍，M5-T1 排查记录），本用例只需"有一个
/// 可用的 /embeddings 应答"，确定性端点足够且零竞态面。
async fn tie_seed_fused(conf_a: f64, conf_b: f64) -> (Lingtai, tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut ma = sem(None, "连接经常耗尽的问题排查汇总", "personal:hjx");
    ma.confidence = conf_a;
    let mut mb = sem(None, B_BODY, "personal:hjx");
    mb.confidence = conf_b;
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    let base = spawn_fake_embeddings([0.95, 0.15]);
    lt.set_embedder(Some(embedder_for(&base)));
    (lt, dir, a.id, b.id)
}

/// 进程内假 embeddings 端点：任意 POST 恒答固定二维向量
/// （`Connection: close`，逐连接应答；监听线程随测试进程结束）。
fn spawn_fake_embeddings(vec2: [f32; 2]) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let body = format!(
            "{{\"data\":[{{\"index\":0,\"embedding\":[{},{}]}}]}}",
            vec2[0], vec2[1]
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\
             content-length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        // 至多应答 8 个连接即收工（单测试内嵌入调用 ≤2 次，冗余上限）
        for conn in listener.incoming().take(8) {
            let Ok(mut conn) = conn else { return };
            let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            // 最简读取：读到 headers 末尾且正文长度齐备即认为请求完整
            let mut buf = [0u8; 8192];
            let mut got = Vec::new();
            loop {
                match conn.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => got.extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
                if let Some(hdr_end) = find_header_end(&got) {
                    let cl = content_length_of(&got[..hdr_end]).unwrap_or(0);
                    if got.len() >= hdr_end + cl {
                        break;
                    }
                }
                if got.len() > 65_536 {
                    break;
                }
            }
            let _ = conn.write_all(resp.as_bytes());
        }
    });
    format!("http://{addr}/v1")
}

fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn content_length_of(headers: &[u8]) -> Option<usize> {
    let s = String::from_utf8_lossy(headers).to_lowercase();
    s.lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
}

/// 同分 BM25 平手语料（无 embedder 的纯 BM25 路）：两正文等长同构、
/// 对查询「连接 耗尽」词频一致 → BM25 分精确相等。平手次序随索引段
/// 合并时序而定、**非写入序**（M6-B6 清理过期口径：断言只锚定两态
/// 一致/被加权翻序，不锚定平手的具体次序）。conf 双参（confidence
/// 因子可造差）。
async fn bm25_tie_seed(conf: f64) -> (Lingtai, tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let mut ma = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
    ma.confidence = conf;
    let mut mb = sem(None, "连接耗尽排查记录乙篇", "personal:hjx");
    mb.confidence = conf;
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();
    (lt, dir, a.id, b.id)
}

/// 读 last_accessed_at 不经 get（get 自带单条刷新，会污染观察）。
async fn accessed_map(lt: &Lingtai, ids: &[String]) -> Vec<bool> {
    let mems = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    ids.iter()
        .map(|id| {
            mems.iter()
                .find(|m| &m.id == id)
                .unwrap()
                .last_accessed_at
                .is_some()
        })
        .collect()
}

/// 权重全 0（门面缺省与显式注入两态）→ hybrid 与同步 search 的 id 序
/// **逐位一致**、分值原样（等价旧行为，M2-9 语义零漂移）。在无
/// embedder 的纯 BM25 路断言（两态同源同序，断言不依赖平手次序内部）。
#[tokio::test]
async fn weights_off_keeps_raw_order_and_scores() {
    let (lt, _dir, _a_id, _b_id) = bm25_tie_seed(0.9).await;
    let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
    assert_eq!(sync.len(), 2);
    let sync_scores: Vec<f32> = sync.iter().map(|h| h.score).collect();
    let hybrid = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    // 门面缺省（未注入）→ 逐位一致
    assert_eq!(
        hybrid.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        "缺省（全 0）：hybrid 序 = 纯 BM25 序（旧行为）"
    );
    for (h, s) in hybrid.iter().zip(sync_scores.iter()) {
        approx_f32(h.score, *s);
    }

    // 显式全 0（τ=30 但 w_r=0、w_c=0）→ 同样逐位一致
    let (lt, _dir, _a, _b) = bm25_tie_seed(0.9).await;
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.0,
            confidence_weight: 0.0,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
    let hybrid = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hybrid.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        "显式全 0：hybrid 序 = 纯 BM25 序（旧行为）"
    );
    for (h, s) in hybrid.iter().zip(sync.iter().map(|h| h.score)) {
        approx_f32(h.score, s);
    }

    // 融合路（同 RRF 分精确平手）缺省权重下：序 = 融合序（BM25 路
    // 在前）、分值 = 原始 RRF 分（1/61，不加因子）
    let (lt, _dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![a_id.as_str(), b_id.as_str()],
        "缺省（全 0）：同分平手按融合序（BM25 路在前）"
    );
    approx_f32(hits[0].score, 1.0 / 61.0);
    approx_f32(hits[1].score, 1.0 / 61.0);
}

#[tokio::test]
async fn hybrid_recency_boost_ranks_recently_accessed_first_on_equal_rrf() {
    // 同 RRF 分（各路各一条 rank1，精确平手）：B 被 get 刷新
    // last_accessed_at、A 是落库后从未被访问的旧行（写入时间回拨十年）
    // → 显式注入权重（0.2/0.2/30）下 B 反超；分值 = rrf * (1 +
    // w_r·exp(-days/τ) + w_c·conf)。注入与缺省无关：core 门面缺省保持
    // 全 0（自 M5 未变）；serve 侧缺省见 SearchCfg::default（M12 校准
    // 0.1/0/τ30 + rrf_k 60）。
    let (lt, dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
    age_write_times(dir.path(), &a_id, 3650);
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    // 只触 B：get 单条刷新 last_accessed_at（A 的访问时刻保持 NULL，锚点
    // 停在十年前的写入时间 → 加成衰减到 0）
    let _ = lt.get(&b_id).await.unwrap();
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![b_id.as_str(), a_id.as_str()],
        "同 RRF 分下，最近访问过的 B 应排到落库后从未被访问的旧行 A 前"
    );
    approx_f32(hits[0].score, (1.0 / 61.0) * (1.0 + 0.2 + 0.2 * 0.9));
    approx_f32(hits[1].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.9));
}

#[tokio::test]
async fn hybrid_tau_zero_disables_recency_factor_only() {
    // 单键关闭（τ=0 → recency 因子关；w_r>0 仍关）：conf 同 0.9 →
    // 因子全同乘（1+0.18），精确平手不被打破，融合序保持。
    let (lt, _dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2, // w_r>0 但 τ=0：recency 仍关（键 0=关）
            confidence_weight: 0.2,
            recency_tau_days: 0.0,
        },
        ..lt.search_tuning()
    });
    let _ = lt.get(&b_id).await.unwrap();
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![a_id.as_str(), b_id.as_str()],
        "τ=0 → recency 因子关闭，精确平手保持融合序"
    );
    approx_f32(hits[0].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.9));
    approx_f32(hits[1].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.9));
}

#[tokio::test]
async fn hybrid_confidence_weight_ranks_high_confidence_first_on_equal_rrf() {
    // confidence 加权：A（BM25 路）conf 0.1、B（向量路）conf 1.0，
    // 两行写入时间都回拨十年（recency 对两行同为 0，只剩 w_c）→
    // 同 RRF 分精确平手被 w_c 因子打破，B 前（全 0 时不参与的对照见
    // weights_off 用例的融合路段）。
    let (lt, dir, a_id, b_id) = tie_seed_fused(0.1, 1.0).await;
    age_write_times(dir.path(), &a_id, 3650);
    age_write_times(dir.path(), &b_id, 3650);
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![b_id.as_str(), a_id.as_str()],
        "同 RRF 分下，高 confidence 应排前"
    );
    approx_f32(hits[0].score, (1.0 / 61.0) * (1.0 + 0.2 * 1.0));
    approx_f32(hits[1].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.1));
}

// ---- M36（spec §A3）：[search.type_weights] type 路由第三因子 ----

/// type 路由语料：A = episodic **双路强命中**（正文含查询短语 →
/// BM25 路 rank1 + 向量近查询 → 向量路 rank1 → rrf 2/61），B =
/// semantic 单路弱命中（零 BM25 词重叠、向量路 rank2 → rrf 1/62）→
/// 缺省（identity）A 严格在前。conf 双参（confidence 因子可造差）；
/// 不带访问时刻。core 门面缺省 search_weights 全 0——recency 项
/// 不参与。
async fn type_seed(conf_a: f64, conf_b: f64) -> (Lingtai, tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 正文含完整查询短语（同 tie_seed_fused 的 A 语料——BM25 路
    // rank1 的确定性来源）
    let mut ma = sem(None, "连接经常耗尽的问题排查汇总", "personal:hjx");
    ma.type_ = MemoryType::Episodic;
    ma.confidence = conf_a;
    let mut mb = sem(None, B_BODY, "personal:hjx");
    mb.confidence = conf_b;
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();
    // A 近查询嵌入 [0.95, 0.15]（向量路 rank1），B 次近（rank2）
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store.upsert_vector(&b.id, 2, &[0.9, 0.3]).await.unwrap();
    let base = spawn_fake_embeddings([0.95, 0.15]);
    lt.set_embedder(Some(embedder_for(&base)));
    (lt, dir, a.id, b.id)
}

/// ① type_weights 提权：semantic ×2.5 后单路弱命中 B（1/62）反超
/// 双路强命中 A（2/61）——type 因子独立于 search_weights 生效
///（本用例 search_weights 全 0：b/cw 均 0，final = rrf × w_type）；
/// 分值 = rrf × 2.5。缺省（未注入）：A 前，分值 = 原始 RRF 分。
#[tokio::test]
async fn hybrid_type_weights_promote_target_type_rows() {
    // 缺省（未注入 = identity）：episodic 强命中在前，原始 RRF 分
    let (lt, _dir, a_id, b_id) = type_seed(0.9, 0.9).await;
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![a_id.as_str(), b_id.as_str()],
        "缺省 identity：双路强命中 A 严格在前（现状序）"
    );
    approx_f32(hits[0].score, 2.0 / 61.0);
    approx_f32(hits[1].score, 1.0 / 62.0);

    // semantic ×2.5：弱命中 B 反超（1/62 × 2.5 > 2/61），A 分值不动
    let (lt, _dir, a_id, b_id) = type_seed(0.9, 0.9).await;
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![b_id.as_str(), a_id.as_str()],
        "semantic ×2.5：单路弱命中 B 反超双路强命中 A"
    );
    approx_f32(hits[0].score, (1.0 / 62.0) * 2.5);
    approx_f32(hits[1].score, 2.0 / 61.0);
}

/// ①' 组合分支直测（F-1，评审轮）：search_weights 开（0.2/0.2/τ30）
/// **且** type_weights 非 identity（semantic ×2.5）同开——recency /
/// confidence / type 三因子同时生效，断言完整恒等式
/// `final = fused × (1 + recency_boost? + w_c·conf) × w_type`：
/// A（episodic 双路强命中，conf 0.1，落库后从未被访问、写入时间回拨
/// 十年 → b≈0）= (2/61) × (1 + 0.2×0.1) × 1；B（semantic 单路弱命中，conf 0.9，
/// get 刷新 → b≈w_r·exp(0/τ)=0.2）= (1/62) × (1 + 0.2 + 0.2×0.9)
/// × 2.5。①②只分因子锁（weights 全 0 / type identity），本用例锁
/// 组合分支（同乘链完整不串扰）。
#[tokio::test]
async fn hybrid_type_weights_combined_with_search_weights_full_identity() {
    let (lt, dir, a_id, b_id) = type_seed(0.1, 0.9).await;
    age_write_times(dir.path(), &a_id, 3650);
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
        },
        ..lt.search_tuning()
    });
    // 只触 B：get 单条刷新 last_accessed_at（A 的访问时刻保持 NULL，锚点
    // 停在十年前的写入时间 → 加成衰减到 0）
    let _ = lt.get(&b_id).await.unwrap();
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![b_id.as_str(), a_id.as_str()],
        "组合分支：三因子同开下 semantic ×2.5 的弱命中 B 反超"
    );
    // A：b≈0（旧行，加成衰减到 0）、cw=0.2×0.1、w_type=1
    approx_f32(hits[1].score, (2.0 / 61.0) * (1.0 + 0.2 * 0.1));
    // B：b=0.2（刚访问 exp(0/τ)=1）、cw=0.2×0.9、w_type=2.5
    approx_f32(hits[0].score, (1.0 / 62.0) * (1.0 + 0.2 + 0.2 * 0.9) * 2.5);
}

/// ② identity 零漂移（硬门）：显式全 1 = 缺省逐字节一致（含 explain
/// 诊断面）——分数用位级相等（×1.0 IEEE 精确）；explain 各字段
/// （rrf 快照 / 因子分解 / final_score）全同。search_weights 关
///（core 缺省）与开（serve 缺省 0.1/0/τ30）两态都验：循环内乘 1
/// 不漂移；「循环内乘 1」进块路径（weights 关 + type identity 时
/// 整块短路，与 M36 前路径相同）。开权重的那一半跨实例逐位比分，
/// 两库的写入时间先回拨十年——recency 锚点读写入时刻，加成须恰为
/// 0.0 两实例的因子才逐位相同（`age_all_write_times`）。
#[tokio::test]
async fn hybrid_type_weights_identity_is_byte_identical() {
    // 同实例两跑（search_weights 全 0：recency 因子关，touch 回写
    // 不影响第二跑读数）：缺省 vs 显式全 1
    let (lt, _dir, _, _) = type_seed(0.9, 0.9).await;
    let before = lt
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap();
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights::default(),
        ..lt.search_tuning()
    });
    let after = lt
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap();
    assert_eq!(before.hits.len(), after.hits.len());
    for (b, a) in before.hits.iter().zip(after.hits.iter()) {
        assert_eq!(b.id, a.id);
        assert_eq!(
            b.score.to_bits(),
            a.score.to_bits(),
            "identity ×1.0 位级零漂移（weights 全 0 态）"
        );
        assert_eq!(format!("{:?}", b.explain), format!("{:?}", a.explain));
    }

    // search_weights 开 + type identity：与只开 search_weights 的
    // 对照实例逐位一致（两实例语料同构——同位次同行，位级比分）
    let w = lingtai_search::vector::SearchWeights {
        recency_weight: 0.1,
        confidence_weight: 0.0,
        recency_tau_days: 30.0,
    };
    // 两库的写入时间都回拨十年：recency 锚点读写入时刻，不回拨的话
    // 加成随「落库到检索隔了几秒」在末位上变、逐位比对偶红；回拨后
    // 加成恰为 0.0，位级比分的对象仍只是「进块 ×1」本身
    let (lt_plain, d1, _, _) = type_seed(0.9, 0.9).await;
    age_all_write_times(d1.path());
    lt_plain.apply_search_tuning(SearchTuning {
        search_weights: w,
        ..lt_plain.search_tuning()
    });
    let plain = lt_plain
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap();
    let (lt_id, d2, _, _) = type_seed(0.9, 0.9).await;
    age_all_write_times(d2.path());
    lt_id.apply_search_tuning(SearchTuning {
        search_weights: w,
        ..lt_id.search_tuning()
    });
    lt_id.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights::default(),
        ..lt_id.search_tuning()
    });
    let ident = lt_id
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap();
    assert_eq!(plain.hits.len(), ident.hits.len());
    for (p, i) in plain.hits.iter().zip(ident.hits.iter()) {
        assert_eq!(
            p.score.to_bits(),
            i.score.to_bits(),
            "identity 进块 ×1 精确"
        );
        assert_eq!(format!("{:?}", p.explain), format!("{:?}", i.explain));
    }
}

// ---- M37（M36 终审 L-1）：纯 BM25 降级路 type 因子贯通 ----

/// 纯 BM25 type 语料正文（同 pure_bm25_window_lifts_out_of_page_
/// candidate 的严格序语料）：A「连接耗尽」×3 = BM25 强命中、B ×1 =
/// 弱命中——词频/长度差出严格 A > B（分比 ~1.6），semantic ×2.5 足以
/// 反超。
const TYPE_TF3_BODY: &str =
    "连接耗尽连接耗尽连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位";
const TYPE_TF1_BODY: &str =
    "连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位";

/// 纯 BM25 type 语料（embedder 缺席——降级态之一）：A = episodic
/// BM25 强命中、B = semantic 弱命中 → 缺省（identity）A 严格在前；
/// semantic 提权后 B 反超。conf 同 0.9、不带访问时刻；core 门面缺省
/// search_weights 全 0——本组用例的 type 因子独立于 search_weights
/// （recency 项不参与）。
async fn pure_bm25_type_seed() -> (Lingtai, tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut ma = sem(None, TYPE_TF3_BODY, "personal:hjx");
    ma.type_ = MemoryType::Episodic;
    let mb = sem(None, TYPE_TF1_BODY, "personal:hjx");
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();
    (lt, dir, a.id, b.id)
}

/// ① 纯 BM25 路 type 提权（embedder 缺席态）：semantic ×2.5 后弱命中
/// B 反超强命中 A——type 因子贯通降级路（search_weights 全 0 下
/// final = bm25 × w_type）；A（episodic，w=1）分值位级不动。
/// 缺省（未注入）：A 前，分值 = 原始 BM25 分（现状序）。
#[tokio::test]
async fn pure_bm25_type_weights_promote_target_type_rows() {
    // 语料前提：BM25 严格 A > B（非平手——type 因子的观察窗）
    let (lt, _dir, a_id, b_id) = pure_bm25_type_seed().await;
    assert_eq!(
        lt.search("连接", &MemFilter::default(), 10)
            .unwrap()
            .iter()
            .map(|h| h.id.as_str())
            .collect::<Vec<_>>(),
        vec![a_id.as_str(), b_id.as_str()],
        "前置：BM25 严格 A > B"
    );
    // 缺省（未注入 = identity）：强命中 A 在前，原始 BM25 分
    let hits = lt
        .hybrid_search("连接", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![a_id.as_str(), b_id.as_str()],
        "缺省 identity：强命中 A 严格在前（现状序）"
    );
    let (raw_a, raw_b) = (hits[0].score, hits[1].score);

    // 同实例第二跑（search_weights 全 0 → touch 回写不影响读数；索引
    // 不变 → BM25 分逐位同）：semantic ×2.5 → B 反超，A 位级不动
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search("连接", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![b_id.as_str(), a_id.as_str()],
        "semantic ×2.5：弱命中 B 反超强命中 A（降级路 type routing 生效）"
    );
    approx_f32(hits[0].score, raw_b * 2.5);
    assert_eq!(
        hits[1].score.to_bits(),
        raw_a.to_bits(),
        "episodic w=1：×1.0 位级不动（零漂移）"
    );
}

/// ② identity 零漂移（硬门，纯 BM25 路）：显式全 1 = 缺省逐字节一致
/// （含 explain 诊断面与 all_disabled 早退路径——早退门补
/// `tw.is_identity()` 后 identity 态原样短路）；search_weights 开
/// （0.1/0/τ30）+ type identity 时「循环内乘 1」位级精确，与只开
/// search_weights 的对照实例逐位一致。
#[tokio::test]
async fn pure_bm25_type_weights_identity_is_byte_identical() {
    // 同实例两跑（search_weights 全 0：recency 因子关，touch 回写
    // 不影响第二跑读数）：缺省 vs 显式全 1——两态都走 all_disabled
    // 早退门
    let (lt, _dir, _, _) = pure_bm25_type_seed().await;
    let before = lt
        .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
        .await
        .unwrap();
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights::default(),
        ..lt.search_tuning()
    });
    let after = lt
        .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
        .await
        .unwrap();
    assert_eq!(before.hits.len(), after.hits.len());
    for (b, a) in before.hits.iter().zip(after.hits.iter()) {
        assert_eq!(b.id, a.id);
        assert_eq!(
            b.score.to_bits(),
            a.score.to_bits(),
            "identity 早退门原样短路（weights 全 0 态，零漂移硬门）"
        );
        assert_eq!(format!("{:?}", b.explain), format!("{:?}", a.explain));
    }

    // search_weights 开 + type identity：与只开 search_weights 的
    // 对照实例逐位一致（两实例语料同构——同位次同行，位级比分）
    let w = lingtai_search::vector::SearchWeights {
        recency_weight: 0.1,
        confidence_weight: 0.0,
        recency_tau_days: 30.0,
    };
    // 两库的写入时间都回拨十年（同上：recency 锚点读写入时刻，跨实例
    // 逐位比对要先让加成恰为 0.0）
    let (lt_plain, d1, _, _) = pure_bm25_type_seed().await;
    age_all_write_times(d1.path());
    lt_plain.apply_search_tuning(SearchTuning {
        search_weights: w,
        ..lt_plain.search_tuning()
    });
    let plain = lt_plain
        .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
        .await
        .unwrap();
    let (lt_id, d2, _, _) = pure_bm25_type_seed().await;
    age_all_write_times(d2.path());
    lt_id.apply_search_tuning(SearchTuning {
        search_weights: w,
        ..lt_id.search_tuning()
    });
    lt_id.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights::default(),
        ..lt_id.search_tuning()
    });
    let ident = lt_id
        .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
        .await
        .unwrap();
    assert_eq!(plain.hits.len(), ident.hits.len());
    for (p, i) in plain.hits.iter().zip(ident.hits.iter()) {
        assert_eq!(
            p.score.to_bits(),
            i.score.to_bits(),
            "identity 进加权分支 ×1 精确"
        );
        assert_eq!(format!("{:?}", p.explain), format!("{:?}", i.explain));
    }
}

/// ③ 早退门扩展（嵌入失败降级态）：search_weights 全 disabled +
/// type_weights 非 identity → 不早退、仍走加权分支——semantic 提权
/// 生效（修复前门只看 search_weights：配置了 type_weights 的部署在
/// 降级态静默失去 type routing）。
#[tokio::test]
async fn pure_bm25_embed_failure_type_weights_no_early_exit() {
    let (lt, _dir, a_id, b_id) = pure_bm25_type_seed().await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    // search_weights 保持门面缺省全 0——只有 type 因子在场
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search("连接", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![b_id.as_str(), a_id.as_str()],
        "嵌入失败降级 + search_weights 全 0 + type 非 identity：不早退，semantic 提权生效"
    );
}

/// ④ Err 分支（load_candidates 失败）：by_id 整体不可得 → type 因子
/// 一并降级（recency 同口径）——序回原始 BM25 序、检索 Ok 不 panic。
/// 对照组（fail_list 关）：同配置下 semantic 提权翻序，证明降级确因
/// 元数据不可用而非配置未生效。
#[tokio::test]
async fn reweight_metadata_failure_degrades_type_factor_with_recency() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let inner =
        lingtai_store::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
            .unwrap();
    let inject = std::sync::Arc::new(TouchFail {
        inner: std::sync::Arc::new(inner),
        fail_list: AtomicBool::new(false),
        knn_ks: Default::default(),
        fail_aliases: std::sync::atomic::AtomicBool::new(false),
        touch_forward: std::sync::atomic::AtomicBool::new(false),
        touch_gate: tokio::sync::watch::channel(false).1,
    });
    let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
        .await
        .unwrap();
    let mut ma = sem(None, TYPE_TF3_BODY, "personal:hjx");
    ma.type_ = MemoryType::Episodic;
    let mb = sem(None, TYPE_TF1_BODY, "personal:hjx");
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();
    // 只有 type 因子在场（search_weights 门面缺省全 0）
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
        },
        ..lt.search_tuning()
    });

    // 对照：元数据可用 → type 提权翻序，B 排前
    let weighted = lt
        .hybrid_search("连接", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(weighted[0].id, b.id, "对照组：type 提权应把 B 排前");

    // 注入：list_memories 恒 Err → type 因子随元数据一并降级，
    // 序 = 原始 BM25 序（与同步 search 两态一致），检索 Ok 不 panic
    inject.fail_list.store(true, Ordering::Relaxed);
    let degraded = lt
        .hybrid_search("连接", &MemFilter::default(), 10)
        .await
        .expect("元数据加载失败不得让检索失败");
    let sync = lt.search("连接", &MemFilter::default(), 10).unwrap();
    assert_eq!(
        degraded.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        "降级序 = 原始 BM25 序（type 因子不生效——recency 同口径降级）"
    );
    assert_eq!(degraded[0].id, a.id, "A（BM25 第 1 名）回到首位");
}

#[tokio::test]
async fn bm25_pure_path_weighted_consistently() {
    // 无 embedder 的纯 BM25 路（embedder None / 嵌入失败降级）同样加权
    // （一致性）：BM25 精确平手（等长同构正文、同词频）下——
    // ① recency：B 被 get 刷新、A 是落库后从未被访问的旧行（写入时间
    //    回拨十年）→ B 反超；
    // ② confidence：conf 甲 0.1 / 乙 1.0 → 乙反超；
    // ③ 全 0 → 平手保持写入序（A 先，等价旧行为）。
    let (lt, dir, a_id, b_id) = bm25_tie_seed(0.9).await;
    age_write_times(dir.path(), &a_id, 3650);
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let _ = lt.get(&b_id).await.unwrap();
    let hits = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, b_id, "BM25 纯路径：最近访问的 B 反超");

    let (lt, _dir, _a_id, b_id) = bm25_tie_seed_diff_conf().await;
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(hits[0].id, b_id, "BM25 纯路径：高 confidence 反超");

    let (lt, _dir, _a_id, _b_id) = bm25_tie_seed(0.9).await;
    let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
    let hybrid = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        hybrid.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        "权重全 0：hybrid 序 = 纯 BM25 序（旧行为；平手次序随索引段合并\
         时序而定，断言只锚定两态一致，不锚定具体次序）"
    );
}

/// M6-B1 候选窗对称：A 的 BM25 分严格高于 B（词频 3:1、等长正文），
/// 但 conf 0.1 vs 1.0——w_c=5 时 B 的因子足以反超。limit=1 下旧实现
/// 只对"页内第 1 名"（A）加权（窗外 B 永不可见）；新实现先拉足窗
/// （≥ HYBRID_RECALL）再加权截断 → B 上位。全 0 对照：行为与旧一致。
#[tokio::test]
async fn pure_bm25_window_lifts_out_of_page_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let mut ma = sem(
        None,
        "连接耗尽连接耗尽连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位",
        "personal:hjx",
    );
    ma.confidence = 0.1;
    let mut mb = sem(
        None,
        "连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位",
        "personal:hjx",
    );
    mb.confidence = 1.0;
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();

    // 语料前提：原始 BM25 严格 A > B（非平手——旧实现的缺陷窗口可复现）
    let sync: Vec<String> = lt
        .search("连接", &MemFilter::default(), 10)
        .unwrap()
        .into_iter()
        .map(|h| h.id)
        .collect();
    assert_eq!(sync, vec![a.id.clone(), b.id.clone()], "BM25 严格 A > B");

    // 全 0（门面缺省）：limit=1 → A（与旧行为一致，窗内恒等）
    let hits = lt
        .hybrid_search("连接", &MemFilter::default(), 1)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, a.id, "全 0：limit=1 给 BM25 第 1 名 A");

    // w_c=5：加权比 B/A = 6.0/1.5 = 4 > BM25 分比（~1.6）→ 窗外候选
    // B 经加权上位，limit=1 给 B（旧实现此处给 A）
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.0,
            confidence_weight: 5.0,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search("连接", &MemFilter::default(), 1)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, b.id, "加权后窗外候选 B 应反超入选");
    let hits = lt
        .hybrid_search("连接", &MemFilter::default(), 2)
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![b.id.as_str(), a.id.as_str()],
        "limit=2：加权序 [B, A]"
    );
}

/// M6-B1 钳制：命中数超候选窗上限时按窗返回（超大 limit 不全表拉取
/// 元数据重排）；钳制独立于权重（本用例即门面缺省全 0）。对照：同步
/// search 是 M1 契约，不钳、全量返回。
#[tokio::test]
async fn bm25_weight_window_clamped_cap() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    for i in 0..(lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP + 50) {
        lt.add(sem(
            Some(&format!("钳制语料{i:04}")),
            &format!("钳制命中正文编号 {i:04}，内容互异"),
            "personal:hjx",
        ))
        .await
        .unwrap();
    }
    let sync = lt
        .search("钳制", &MemFilter::default(), u32::MAX as usize)
        .unwrap();
    assert_eq!(
        sync.len(),
        lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP + 50,
        "同步 search（M1 契约）不钳制"
    );
    let hybrid = lt
        .hybrid_search("钳制", &MemFilter::default(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        hybrid.len(),
        lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP,
        "纯 BM25 降级路候选窗钳上限（防全表）"
    );
}

/// M6-B1 失败注入：reweight 的元数据加载（list_memories）Err → warn
/// 降级为不加权（序 = 原始 BM25 序，不 panic 不报错）；touch_accessed
/// 恒 Err（TouchFail 包装）下回写亦仅 warn。对照组先证明同权重元数据
/// 可用时会翻序，失败注入后序回到 BM25 原序。
#[tokio::test]
async fn reweight_metadata_failure_keeps_bm25_order_no_panic() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let inner =
        lingtai_store::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
            .unwrap();
    let inject = std::sync::Arc::new(TouchFail {
        inner: std::sync::Arc::new(inner),
        fail_list: AtomicBool::new(false),
        knn_ks: Default::default(),
        fail_aliases: std::sync::atomic::AtomicBool::new(false),
        touch_forward: std::sync::atomic::AtomicBool::new(false),
        touch_gate: tokio::sync::watch::channel(false).1,
    });
    let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
        .await
        .unwrap();
    // 同分平手语料（等长同构正文）+ 温和权重 + 只触 B：B 有 recency 信号；
    // A 的写入时间回拨十年（落库后从未被访问的旧行 → 加成衰减到 0）
    let mut ma = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
    ma.confidence = 0.9;
    let mut mb = sem(None, "连接耗尽排查记录乙篇", "personal:hjx");
    mb.confidence = 0.9;
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();
    age_write_times(dir.path(), &a.id, 3650);
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let _ = lt.get(&b.id).await.unwrap();

    // 对照：元数据可用 → 加权翻序，刚访问的 B 排前
    let weighted = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(weighted[0].id, b.id, "对照组：加权应把 B 排前");

    // 注入：list_memories 恒 Err → reweight 降级为不加权，序 = 原始
    // BM25 序（与同步 search 两态一致），检索 Ok 不 panic
    inject.fail_list.store(true, Ordering::Relaxed);
    let degraded = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .expect("元数据加载失败不得让检索失败");
    let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
    assert_eq!(
        degraded.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        "降级序 = 原始 BM25 序（不加权）"
    );
    assert!(degraded.iter().any(|h| h.id == a.id));

    // 回写失败（touch 恒 Err）跑到的机会：再查一次仍 Ok、不 panic
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let again = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(again.len(), 2);
}

/// BM25 平手语料（conf 甲 0.1 / 乙 1.0）。
async fn bm25_tie_seed_diff_conf() -> (Lingtai, tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let mut ma = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
    ma.confidence = 0.1;
    let mut mb = sem(None, "连接耗尽排查记录乙篇", "personal:hjx");
    mb.confidence = 1.0;
    let a = lt.add(ma).await.unwrap();
    let b = lt.add(mb).await.unwrap();
    (lt, dir, a.id, b.id)
}

#[tokio::test]
async fn hybrid_search_touches_hit_last_accessed_asynchronously() {
    // 命中 id 异步回写 last_accessed_at（fire-and-forget）；未命中 id
    // 不回写。轮询等待 spawned UPDATE 落库（经 list_memories 读，
    // 不经 get 以免其自带刷新干扰观察）。
    let (lt, _dir, a_id, b_id) = bm25_tie_seed(0.9).await;
    let outsider = lt
        .add(sem(None, "完全无关的正文内容一条", "personal:hjx"))
        .await
        .unwrap();
    let hits = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);

    let ids = vec![a_id.clone(), b_id.clone(), outsider.id.clone()];
    let mut seen = None;
    for _ in 0..100 {
        let m = accessed_map(&lt, &ids).await;
        if m[..2] == [true, true] {
            seen = Some(m);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let seen = seen.expect("2s 内回写应落库（异步不阻塞但最终生效）");
    assert!(!seen[2], "未命中 id 不得回写");
}

#[tokio::test]
async fn touch_accessed_failure_warns_but_search_succeeds() {
    // 回写失败仅 warn：TouchFailBackend（touch_accessed 恒 Err，其余
    // 委托 sqlite）下 hybrid 照常返回命中——检索永不因回写失败而失败。
    let dir = tempfile::tempdir().unwrap();
    let inner =
        lingtai_store::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
            .unwrap();
    let lt = Lingtai::open_with_backend(
        dir.path(),
        std::sync::Arc::new(TouchFail {
            inner: std::sync::Arc::new(inner),
            fail_list: std::sync::atomic::AtomicBool::new(false),
            knn_ks: Default::default(),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
            touch_forward: std::sync::atomic::AtomicBool::new(false),
            touch_gate: tokio::sync::watch::channel(false).1,
        }),
    )
    .await
    .unwrap();
    let mut m = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
    m.confidence = 0.9;
    lt.add(m).await.unwrap();
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });

    // 加权路径照常（元数据加载成功）；回写失败不影响结果
    let hits = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .expect("回写失败不得阻断检索");
    assert_eq!(hits.len(), 1);
    // 给 spawned 失败回写一个跑到的机会（仅验证不 panic / 不影响结果）
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let hits2 = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(hits2.len(), 1);
}

/// 在途回写的计数与等待（[`SearchEngine::wait_touches`]）：TouchFail 的
/// 转发闸门把回写压在途中——命中返回时 last_accessed_at 还空（前置，闸门
/// 关着即确定）；放行后 `wait_touches` 在远小于时限之内回 true、此时已
/// 写上；闸门关着时 `wait_touches(50 毫秒)` 回 false。serve 退出处的接线
/// （信号流程）没有确定性用例。
#[tokio::test]
async fn wait_touches_waits_for_inflight_touch_writeback() {
    let dir = tempfile::tempdir().unwrap();
    let inner =
        lingtai_store::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
            .unwrap();
    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    let inject = std::sync::Arc::new(TouchFail {
        inner: std::sync::Arc::new(inner),
        fail_list: std::sync::atomic::AtomicBool::new(false),
        knn_ks: Default::default(),
        fail_aliases: std::sync::atomic::AtomicBool::new(false),
        touch_forward: std::sync::atomic::AtomicBool::new(true),
        touch_gate: gate_rx,
    });
    let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
        .await
        .unwrap();
    let m = lt
        .add(sem(None, "连接耗尽排查记录甲篇", "personal:hjx"))
        .await
        .unwrap();

    // 第一臂：闸门关着 → 读到空；放行 → 归零即返回 → 读到已写上
    let hits = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        accessed_map(&lt, std::slice::from_ref(&m.id)).await,
        vec![false],
        "前置：命中已返回而回写被闸门压在途中，last_accessed_at 仍空"
    );
    gate_tx.send(true).unwrap();
    let released_at = std::time::Instant::now();
    assert!(
        lt.search
            .wait_touches(std::time::Duration::from_secs(5))
            .await,
        "放行后在途回写应在 5 秒内归零"
    );
    let waited = released_at.elapsed();
    assert!(
        waited < std::time::Duration::from_secs(2),
        "归零即返回：等了 {waited:?}，应远小于 5 秒时限"
    );
    assert_eq!(
        accessed_map(&lt, std::slice::from_ref(&m.id)).await,
        vec![true],
        "归零即回写已落库"
    );

    // 第二臂：关闸再检索 → 没放行 → 超时回 false → 放行 → 回 true
    gate_tx.send(false).unwrap();
    let hits = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        !lt.search
            .wait_touches(std::time::Duration::from_millis(50))
            .await,
        "闸门关着：应超时回 false"
    );
    gate_tx.send(true).unwrap();
    assert!(
        lt.search
            .wait_touches(std::time::Duration::from_secs(5))
            .await,
        "放行后归零（收尾：不留后台任务出测试）"
    );
}

// ---- M10-TA2：行级可见检索（融合后内存谓词，R-M10-1 与 SQL 版同语义） ----

use lingtai_store::backend::{
    AclRow as ViewAclRow, Role, Role as ViewRole, ScopeView, TeamMemberRow,
};

/// 播种跨库可见性语料：alice 私有×2（其一显式分享给 bob）、bob 本人×1、
/// carol 私有×1、team×1、global×1——全部含查询锚点「甲锚」。
async fn seed_visibility_corpus(lt: &Lingtai) {
    for (i, scope) in [
        "personal:alice",
        "personal:alice",
        "personal:bob",
        "personal:carol",
        "team:eng",
        "team:ops",
    ]
    .into_iter()
    .enumerate()
    {
        lt.add(sem(
            None,
            &format!("甲锚跨库过滤正文编号{i:02}，内容互异"),
            scope,
        ))
        .await
        .unwrap();
    }
    lt.store
        .set_acl("personal:alice", "bob", ViewRole::Reader)
        .await
        .unwrap();
}

fn bob_view(acl: Vec<ViewAclRow>) -> ScopeView {
    ScopeView::new("bob", acl, Vec::new(), Vec::new())
}

/// 纯 BM25 路（embedder None）：bob 视角检索只见 (非 personal) ∪
/// (personal:bob) ∪ (显式行)——alice 分享的两条可见、carol 不可见；
/// 截断 limit 在过滤后的行集上取（limit=2 恰 2 条且全可见）。
#[tokio::test]
async fn hybrid_visible_pure_bm25_filters_by_scope_view() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    seed_visibility_corpus(&lt).await;
    let view = bob_view(lt.store.list_acl().await.unwrap());

    let hits = lt
        .hybrid_search_visible("甲锚", &MemFilter::default(), &view, 20)
        .await
        .unwrap();
    assert_eq!(hits.len(), 5, "可见 = alice×2(行) + bob + team + global");
    let mut scopes: Vec<String> = Vec::new();
    for h in &hits {
        let m = lt.get(&h.id).await.unwrap().unwrap();
        assert!(view.is_visible(&m.scope), "不得外泄不可见行");
        scopes.push(m.scope);
    }
    assert!(
        !scopes.iter().any(|s| s == "personal:carol"),
        "carol 私有不可见"
    );

    // 截断在过滤后生效
    let hits2 = lt
        .hybrid_search_visible("甲锚", &MemFilter::default(), &view, 2)
        .await
        .unwrap();
    assert_eq!(hits2.len(), 2, "limit 在过滤后的行集上截断");

    // 对照：无视图原路径（超管/无鉴权面）不过滤
    let raw = lt
        .hybrid_search("甲锚", &MemFilter::default(), 20)
        .await
        .unwrap();
    assert_eq!(raw.len(), 6, "hybrid_search 原路径行为零漂移");
}

/// over-fetch（M10-TA2）：25 条不可见（carol）+ 5 条可见（bob）全命中
/// ——limit=10 时候选窗 = min(200, max(30, 3×10)) = 30 ≥ 30 条全部入窗
/// → 过滤后 5 条全数返回（若窗口只按 limit 截断再过滤，可见条目会被
/// 不可见条目挤出窗口）。
#[tokio::test]
async fn hybrid_visible_overfetches_then_filters_before_truncate() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    for i in 0..25 {
        lt.add(sem(
            None,
            &format!("乙锚不可见填充编号{i:02}，内容互异"),
            "personal:carol",
        ))
        .await
        .unwrap();
    }
    let mut visible_ids = Vec::new();
    for i in 0..5 {
        let m = lt
            .add(sem(
                None,
                &format!("乙锚可见正文编号{i:02}，内容互异"),
                "personal:bob",
            ))
            .await
            .unwrap();
        visible_ids.push(m.id);
    }
    let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());

    let hits = lt
        .hybrid_search_visible("乙锚", &MemFilter::default(), &view, 10)
        .await
        .unwrap();
    let got: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(hits.len(), 5, "过滤后 5 条可见全数返回（over-fetch 承载）");
    for id in &visible_ids {
        assert!(got.contains(&id.as_str()), "可见条目 {id} 不得被挤出窗口");
    }
}

/// 扩窗缓解（M48 spec §3，R-M48-5 tantivy 组合下推 deferred 的过渡
/// 方案）：private 根在飞时可见性谓词视同"过滤在飞"——两路窗口按
/// 既有倍数/上限加宽（融合路 `min(CAP, max(召回槽位, 3×limit))` /
/// 纯 BM25 路 `min(CAP, max(limit, 召回槽位)×3)`）。40 条
/// team:eng（private 根子树）行在先插入 + 5 条 personal:bob 行命中
/// 同一锚：未加宽的召回槽位窗（30）会被 private 行占满截断（同分
/// 并列按文档序 = 插入序），加宽后纯 BM25 窗 90 ≥ 45 条全入窗 →
/// 过滤后 5 条可见行全数返回（不被 private 行挤占）。空 private 根
/// 快照对照：team 行回 internal 兜底全可见，行为零漂移。
#[tokio::test]
async fn hybrid_widens_windows_when_private_roots_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    for i in 0..40 {
        lt.add(sem(
            None,
            &format!("丙锚私有填充编号{i:02}，内容互异"),
            "team:eng",
        ))
        .await
        .unwrap();
    }
    let mut visible_ids = Vec::new();
    for i in 0..5 {
        let m = lt
            .add(sem(
                None,
                &format!("丙锚可见正文编号{i:02}，内容互异"),
                "personal:bob",
            ))
            .await
            .unwrap();
        visible_ids.push(m.id);
    }
    let private_view = ScopeView::new("bob", Vec::new(), Vec::new(), vec!["team:eng".to_string()]);

    let hits = lt
        .hybrid_search_visible("丙锚", &MemFilter::default(), &private_view, 10)
        .await
        .unwrap();
    let got: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(
        hits.len(),
        5,
        "可见行全集全数返回（不被 private 行挤占截断）"
    );
    for id in &visible_ids {
        assert!(got.contains(&id.as_str()), "可见条目 {id} 不得被挤出窗口");
    }
    for h in &hits {
        let m = lt.get(&h.id).await.unwrap().unwrap();
        assert!(!m.scope.starts_with("team:eng"), "private 根子树行不得外泄");
    }

    // 空快照对照（零漂移）：private 根集合为空 = 档位收紧不在飞
    // ——team 行回 internal 兜底全可见，触发面与 M48 前一致。
    let empty_view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
    assert!(
        empty_view.is_visible("team:eng"),
        "空档位快照 = internal 兜底全可见"
    );
    let all = lt
        .hybrid_search_visible("丙锚", &MemFilter::default(), &empty_view, 50)
        .await
        .unwrap();
    assert_eq!(
        all.len(),
        45,
        "空 private 根快照：45 条语料全可见（零漂移）"
    );
}

/// 融合路 recall CAP（M10-B，沿 M6-B1 纯 BM25 路教义）：行过滤在场时
/// 两路 over-fetch 取 `min(CAP=200, max(30, 3×limit))`——超大 limit
/// 不触发无界召回。250 条全可见（bob 本人）命中同一锚：limit=1000 时
/// 候选窗钳 200、返回条数随窗；正常查询面 limit ≤ CAP 不受影响
/// （上一测试 limit=10 时窗 max(30, 3×10)=30 ≥ 30 条语料全承载）。
#[tokio::test]
async fn hybrid_visible_fused_recall_capped_at_window_cap() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    for i in 0..250 {
        lt.add(sem(
            None,
            &format!("连接经常耗尽的CAP钳制正文编号{i:03}，内容互异"),
            "personal:bob",
        ))
        .await
        .unwrap();
    }
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
    let hits = lt
        .hybrid_search_visible(QUERY, &MemFilter::default(), &view, 1000)
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP,
        "超大 limit 的融合路召回窗须钳 CAP（得 {}）",
        hits.len()
    );
}

/// 融合路（embedder 在场）：行过滤在融合/加权之后、rerank 与截断之前
/// 生效——向量路与 BM25 路的贡献都按可见谓词收口（alice 条目经向量路
/// 召回亦不得对 bob 浮现）。
#[tokio::test]
async fn hybrid_visible_fused_path_filters_vector_hits() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // alice 条目：零 BM25 词重叠 + 向量近查询（只能经向量路浮现）
    let alice_only = lt.add(sem(None, A_BODY, "personal:alice")).await.unwrap();
    lt.store
        .upsert_vector(&alice_only.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    // bob 条目：BM25 命中（无向量行）
    let bob_bm25 = lt
        .add(sem(
            None,
            "连接经常耗尽的排查记录（bob 本人）",
            "personal:bob",
        ))
        .await
        .unwrap();
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // 前置：无视图时 alice 条目经向量路进入结果（融合路工作正常）
    let raw = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert!(
        raw.iter().any(|h| h.id == alice_only.id),
        "前置失败：向量路未把 alice 条目带入（语料需复查）"
    );

    // bob 视角：向量路召回的 alice 条目被行过滤收口；bob 的 BM25 命中保留
    let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
    let hits = lt
        .hybrid_search_visible(QUERY, &MemFilter::default(), &view, 10)
        .await
        .unwrap();
    assert!(
        !hits.iter().any(|h| h.id == alice_only.id),
        "向量路召回的他人 personal 条目不得浮现"
    );
    assert!(
        hits.iter().any(|h| h.id == bob_bm25.id),
        "本人的 BM25 命中不受过滤影响"
    );

    // 显式行授权后：同一 alice 条目对 bob 可见（行覆盖默认——内存版
    // 与 SQL 版同语义的检索面镜像）
    lt.store
        .set_acl("personal:alice", "bob", ViewRole::Reader)
        .await
        .unwrap();
    let view = ScopeView::new(
        "bob",
        lt.store.list_acl().await.unwrap(),
        Vec::new(),
        Vec::new(),
    );
    let hits = lt
        .hybrid_search_visible(QUERY, &MemFilter::default(), &view, 10)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == alice_only.id),
        "显式 ACL 行授权的条目应可见"
    );
}

// ---- M48：成员/档位四通道内存谓词（spec §2.2 判定树，与 SQL 版同语义） ----

fn bob_view_m48(
    acl: Vec<ViewAclRow>,
    memberships: Vec<TeamMemberRow>,
    private_roots: Vec<String>,
) -> ScopeView {
    ScopeView::new("bob", acl, memberships, private_roots)
}

#[tokio::test]
async fn scope_view_m48_member_and_private_channels() {
    let member = |team: &str, role: Role| TeamMemberRow {
        team: team.into(),
        user: "bob".into(),
        role,
        created_at: String::new(),
        modified_at: String::new(),
    };
    // ③ 成员通道：成员根精确与三段子树均可见
    // （brief 笔误修正：原稿第三参为 vec![] 却断言 engops 不可见——与
    // spec §2.2 判定树矛盾〔internal 兜底 = 空档位下可见〕；补 private
    // 根 "team:engops" 后断言才有判别力：成员根不裸前缀误开 + 档位收紧）
    let v = bob_view_m48(
        vec![],
        vec![member("team:eng", Role::Reader)],
        vec!["team:engops".into()],
    );
    assert!(v.is_visible("team:eng"));
    assert!(v.is_visible("team:eng:lingtai"));
    assert!(!v.is_visible("team:engops")); // 前缀 != 子树（冒号分隔）
    // ④ 档位收紧：非成员 private 根及子树不可见
    let v = bob_view_m48(vec![], vec![], vec!["project:x".into()]);
    assert!(!v.is_visible("project:x"));
    assert!(v.is_visible("team:eng:lingtai")); // 非 private 根不受影响
    // ② 行 > 档位：private 根上的显式行仍开缝
    let v = bob_view_m48(
        vec![ViewAclRow {
            scope: "project:x".into(),
            user: "bob".into(),
            role: Role::Reader,
        }],
        vec![],
        vec!["project:x".into()],
    );
    assert!(v.is_visible("project:x"));
    // ⑤ internal 兜底 + personal 通道不受档位影响
    let v = bob_view_m48(vec![], vec![], vec!["team:eng".into()]);
    assert!(v.is_visible("project:other"));
    assert!(!v.is_visible("personal:alice"));
    // personal 三段子树首段判主（M32 不变）：bob 不可见 alice 子树
    assert!(!v.is_visible("personal:alice:lingtai"));
}

// ---- M11（R-M11-2）：scope 尾星前缀——hybrid 检索面（含行级 ACL 组合） ----

/// hybrid 前缀：BM25 与向量两路同语义收口子树；纯星 Invalid；
/// 行级可见版（view）与前缀正交组合——前缀扩候选、逐行照判。
#[tokio::test]
async fn hybrid_scope_prefix_subtree_and_acl_combination() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 语料：team:eng 父 + 子 + 兄弟 + personal:alice（向量近查询、
    // 零 BM25 词重叠——只能经向量路浮现）
    let mut ids = Vec::new();
    for (i, sc) in ["team:eng", "team:eng:be", "team:ops", "personal:alice"]
        .into_iter()
        .enumerate()
    {
        let m = lt
            .add(sem(
                None,
                &format!("连接经常耗尽的前缀正文编号{i:02}，内容互异"),
                sc,
            ))
            .await
            .unwrap();
        lt.store
            .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.05, 0.1])
            .await
            .unwrap();
        ids.push((m.id, sc));
    }
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // 前缀 team:eng*：BM25 命中 + 向量路都只收口子树（兄弟/他人不含）
    let f = MemFilter {
        scope: Some(vec!["team:eng*".into()]),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search("连接 耗尽", &f, 10).await.unwrap();
    let got: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    for (id, sc) in &ids {
        let in_subtree = sc.starts_with("team:eng");
        assert_eq!(
            got.contains(&id.as_str()),
            in_subtree,
            "{sc} 命中={}\n{got:?}",
            got.contains(&id.as_str())
        );
    }

    // 纯星 → Invalid（400 语义）
    let f = MemFilter {
        scope: Some(vec!["*".into()]),
        ..MemFilter::default()
    };
    let err = lt.hybrid_search("连接", &f, 10).await.unwrap_err();
    assert!(
        err.downcast_ref::<lingtai_types::model::CoreError>()
            .is_some(),
        "纯星应 CoreError：{err:#}"
    );

    // 行级 ACL 组合（preflight A2）：bob 视角 `team:*`——team 子树可见
    // 全数返回（前缀扩候选 + 非 personal 逐行放行）
    let view = lingtai_store::backend::ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
    let f = MemFilter {
        scope: Some(vec!["team:*".into()]),
        ..MemFilter::default()
    };
    let hits = lt
        .hybrid_search_visible("连接 耗尽", &f, &view, 10)
        .await
        .unwrap();
    for (id, sc) in &ids {
        assert_eq!(
            hits.iter().any(|h| &h.id == id),
            sc.starts_with("team:"),
            "view+前缀组合：{sc}"
        );
    }
}

// ---- M11（R-M11-3）：检索可解释（explain 分解 + 恒等式） ----

/// 融合路恒等式：`final = rrf × (1 + recency_boost? + confidence_w)`，
/// 与 M5-T1 加权公式 `rrf×(1 + w_r·exp(-days/τ) + w_c·conf)` 一致核对。
/// 语料复用 tie_seed（A 仅 BM25 路 rank1、B 仅向量路 rank1 → 各
/// rrf = 1/61）；B 被 get 刷新（recency 在场）、A 是落库后从未被访问的
/// 旧行（写入时间回拨十年 → 加成衰减到 0；锚点缺失形态另见
/// `explain_recency_missing_when_anchor_unparseable`）。
#[tokio::test]
async fn explain_identity_fused_path() {
    let (lt, dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
    age_write_times(dir.path(), &a_id, 3650);
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let _ = lt.get(&b_id).await.unwrap(); // 只触 B

    let hits = lt
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|h| h.explain.is_some()), "全部附分解");
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        // 恒等式（1e-5 容差）
        let lhs = e.final_score;
        let rhs = e.rrf * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w);
        assert!(
            (lhs - rhs).abs() < 1e-5,
            "恒等式破坏：{e:?}（final {lhs} vs {rhs}）"
        );
        // final 与命中分一致
        assert!((e.final_score - h.score).abs() < 1e-6);
        // rrf = 两路各 1/61（rank1 + rank1）
        assert!((e.rrf - 1.0 / 61.0).abs() < 1e-6, "rrf 应为 1/61：{e:?}");
    }
    let by = |id: &str| {
        hits.iter()
            .find(|h| h.id == id)
            .unwrap()
            .explain
            .clone()
            .unwrap()
    };
    let (ea, eb) = (by(&a_id), by(&b_id));
    // A：BM25 路 rank1、向量路缺席；落库后从未被访问、写入时间在十年前
    // → 锚点 = 写入时间，加成衰减到 0（字段在场）
    assert_eq!(ea.bm25_rank, Some(1));
    assert_eq!(ea.vec_rank, None, "A 不在向量路 → 字段缺失");
    let a_boost = ea.recency_boost.expect("旧行按写入时间算，字段在场");
    assert!(a_boost.abs() < 1e-6, "旧行的加成衰减到 0：{a_boost}");
    assert!((ea.confidence_w - 0.2 * 0.9).abs() < 1e-6);
    // B：向量路 rank1、BM25 路缺席；刚访问 → boost = w_r·exp(0) = 0.2
    assert_eq!(eb.vec_rank, Some(1));
    assert_eq!(eb.bm25_rank, None, "B 零 BM25 词重叠 → 字段缺失");
    assert!((eb.recency_boost.unwrap() - 0.2).abs() < 1e-6);
    assert!((eb.confidence_w - 0.2 * 0.9).abs() < 1e-6);
    // 手算复核 final（B：1/61×(1+0.2+0.18)；A：1/61×(1+0.18)）
    assert!((eb.final_score - (1.0 / 61.0) * 1.38).abs() < 1e-5);
    assert!((ea.final_score - (1.0 / 61.0) * 1.18).abs() < 1e-5);
}

/// 降级路（无 embedder，纯 BM25）：vec_rank 恒缺失；bm25_rank 在场
/// （BM25 路真序）；落库后从未被访问的旧行加成衰减到 0；恒等式保持。
#[tokio::test]
async fn explain_degraded_pure_bm25_shape() {
    let (lt, dir, a_id, b_id) = bm25_tie_seed(0.9).await;
    age_write_times(dir.path(), &a_id, 3650);
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let _ = lt.get(&b_id).await.unwrap(); // 只触 B

    let hits = lt
        .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits.len(), 2);
    let mut ranks: Vec<u32> = Vec::new();
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        assert_eq!(e.vec_rank, None, "无 embedder → 向量路字段恒缺失");
        ranks.push(e.bm25_rank.expect("纯 BM25 路 rank 在场"));
        let rhs = e.rrf * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w);
        assert!((e.final_score - rhs).abs() < 1e-5, "恒等式：{e:?}");
        // rrf = 原始 BM25 分（加权前）
        assert!(e.rrf > 0.0);
        assert!((e.confidence_w - 0.2 * 0.9).abs() < 1e-6);
    }
    ranks.sort_unstable();
    assert_eq!(ranks, vec![1, 2], "bm25_rank 覆盖 1..=2（真序）");
    // B（刚访问）反超在前、A（旧行，落库后从未被访问）加成衰减到 0
    assert_eq!(hits[0].id, b_id);
    let a_boost = hits
        .iter()
        .find(|h| h.id == a_id)
        .unwrap()
        .explain
        .as_ref()
        .unwrap()
        .recency_boost
        .expect("旧行按写入时间算，字段在场");
    assert!(a_boost.abs() < 1e-6, "旧行的加成衰减到 0：{a_boost}");
    assert!((hits[0].explain.as_ref().unwrap().recency_boost.unwrap() - 0.2).abs() < 1e-6);
}

/// 锚点缺失形态：三个时间都不可解析（迁移 / 时钟带坏的行）→
/// `recency_boost` 缺失、final = rrf × (1 + confidence_w)——无信号不加成，
/// 检索不因坏时间串失败。
#[tokio::test]
async fn explain_recency_missing_when_anchor_unparseable() {
    let (lt, dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    let _ = lt.get(&b_id).await.unwrap(); // 只触 B
    // 破坏 A 的全部时间（锚点 = occurred_at 单键，读面回落 created_at——
    // 两列都要坏才到「锚点缺失」形态；访问时刻落库后本就为 NULL）
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let n = conn
        .execute(
            "UPDATE memories SET created_at = 'not-a-time', modified_at = 'not-a-time', \
                occurred_at = 'not-a-time', last_accessed_at = NULL WHERE id = ?1",
            rusqlite::params![a_id],
        )
        .unwrap();
    assert_eq!(n, 1, "恰破坏 A 这一行");
    drop(conn);

    let hits = lt
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits.len(), 2);
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        let rhs = e.rrf * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w);
        assert!(
            (e.final_score - rhs).abs() < 1e-5,
            "恒等式破坏：{e:?}（final {} vs {rhs}）",
            e.final_score
        );
    }
    let by = |id: &str| {
        hits.iter()
            .find(|h| h.id == id)
            .unwrap()
            .explain
            .clone()
            .unwrap()
    };
    let (ea, eb) = (by(&a_id), by(&b_id));
    assert_eq!(ea.recency_boost, None, "锚点缺失 → 字段缺失");
    assert!((ea.final_score - (1.0 / 61.0) * 1.18).abs() < 1e-5);
    assert!((eb.recency_boost.unwrap() - 0.2).abs() < 1e-6);
    assert!((eb.final_score - (1.0 / 61.0) * 1.38).abs() < 1e-5);
}

/// 权重全 0（门面缺省）：final = rrf = score、recency_boost 缺失、
/// confidence_w = 0——恒等式平凡成立；无请求（hybrid_search）时
/// explain 恒 None（wire 零变化）。
#[tokio::test]
async fn explain_weights_off_and_default_none() {
    let (lt, _dir, _a, _b) = bm25_tie_seed(0.9).await;
    let hits = lt
        .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits.len(), 2);
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        assert_eq!(e.recency_boost, None, "因子关 → 缺失");
        assert_eq!(e.confidence_w, 0.0, "w_c=0 → 0（恒在场）");
        assert_eq!(e.vec_rank, None);
        assert!((e.final_score - e.rrf).abs() < 1e-6, "final = rrf");
        assert!((e.final_score - h.score).abs() < 1e-6);
    }
    // 同权重同查询：无 explain 请求 → None（响应形状零变化的数据源）
    let plain = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
        .await
        .unwrap();
    assert!(plain.iter().all(|h| h.explain.is_none()));
    // id 序与 explain 版一致（分解不改变检索行为）
    assert_eq!(
        plain.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
    );
}

// ---- M40（三处递延合集）：explain 补 type_w 因子（两路） ----

/// M40 ①：type_weights 开 + explain=1 → hybrid 路每条命中附 `type_w`
/// = 与分数乘的 `tw.of(&m.type_)` 同值（B semantic ×2.5、A episodic
/// ×1）；恒等式扩式 `final = rrf × (1+boost?+cw) × type_w` 逐条锁定。
#[tokio::test]
async fn explain_hybrid_road_carries_type_w() {
    let (lt, _dir, a_id, b_id) = type_seed(0.9, 0.9).await;
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits.len(), 2);
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        assert!(e.type_w.is_some(), "type 非 identity → type_w 在场：{e:?}");
        // 扩式恒等式（1e-5 容差）
        let rhs = e.rrf
            * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w)
            * e.type_w.unwrap_or(1.0);
        assert!(
            (e.final_score - rhs).abs() < 1e-5,
            "扩式恒等式破坏：{e:?}（final {} vs {rhs}）",
            e.final_score
        );
    }
    let by = |id: &str| {
        hits.iter()
            .find(|h| h.id == id)
            .unwrap()
            .explain
            .as_ref()
            .unwrap()
    };
    let (ea, eb) = (by(&a_id), by(&b_id));
    assert!(
        (eb.type_w.unwrap() - 2.5).abs() < 1e-6,
        "B（semantic）type_w = 权重值：{eb:?}"
    );
    assert!(
        (ea.type_w.unwrap() - 1.0).abs() < 1e-6,
        "A（episodic）type_w = 1（未提权）：{ea:?}"
    );
}

/// M40 ②：降级路（embedder 缺席）同——纯 BM25 加权段的 explain 分解
/// 附 `type_w`（与分数乘值同源）；扩式恒等式保持。
#[tokio::test]
async fn explain_degraded_road_carries_type_w() {
    let (lt, _dir, a_id, b_id) = pure_bm25_type_seed().await;
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
        },
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits.len(), 2);
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        assert_eq!(e.vec_rank, None, "前置：embedder 缺席 → 降级路");
        assert!(
            e.type_w.is_some(),
            "降级路 type 非 identity → type_w 在场：{e:?}"
        );
        let rhs = e.rrf
            * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w)
            * e.type_w.unwrap_or(1.0);
        assert!((e.final_score - rhs).abs() < 1e-5, "扩式恒等式：{e:?}");
    }
    let by = |id: &str| {
        hits.iter()
            .find(|h| h.id == id)
            .unwrap()
            .explain
            .as_ref()
            .unwrap()
    };
    let (ea, eb) = (by(&a_id), by(&b_id));
    assert!(
        (eb.type_w.unwrap() - 2.5).abs() < 1e-6,
        "B（semantic）type_w = 2.5：{eb:?}"
    );
    assert!(
        (ea.type_w.unwrap() - 1.0).abs() < 1e-6,
        "A（episodic）type_w = 1：{ea:?}"
    );
}

/// M40 ③：identity + explain → JSON 无 `type_w` 键（零漂移硬门）。
/// 覆盖两态：未注入（缺省）与显式全 1（进加权分支的 identity 态）；
/// hybrid 与降级两路各验（早退门与块内短路两形态）。
#[tokio::test]
async fn explain_identity_type_w_key_absent() {
    // hybrid 路：缺省（未注入）→ 加权块整体短路
    let (lt, _dir, _, _) = type_seed(0.9, 0.9).await;
    let hits = lt
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        assert_eq!(e.type_w, None, "identity → None：{e:?}");
        let v = serde_json::to_value(e).unwrap();
        assert!(
            v.get("type_w").is_none(),
            "identity：JSON 无 type_w 键（零漂移）：{v}"
        );
    }
    // hybrid 路：显式全 1 + search_weights 开（M40 终审 L-1：进加权
    // 分支的块内 identity 直测——serve 生产缺省 wire 形态〔恒注入权重
    // → 块内 type identity〕的回归锁，identity-vs-identity 对称比对
    // 检不出两侧同变，此相位单独断言键不出现）
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights::default(),
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        assert_eq!(e.type_w, None);
        assert!(serde_json::to_value(e).unwrap().get("type_w").is_none());
    }

    // 降级路：缺省（all_disabled 早退门）与显式全 1（块内 ×1）两态
    let (lt, _dir, _, _) = pure_bm25_type_seed().await;
    let hits = lt
        .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    for h in &hits {
        assert_eq!(h.explain.as_ref().unwrap().type_w, None);
    }
    lt.apply_search_tuning(SearchTuning {
        type_weights: lingtai_search::vector::TypeWeights::default(),
        ..lt.search_tuning()
    });
    let hits = lt
        .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        assert_eq!(e.type_w, None);
        assert!(serde_json::to_value(e).unwrap().get("type_w").is_none());
    }
}

/// B 批⑥：rerank + explain 组合——**rerank 只改序不改分**。精排在场的
/// explain 分解反映精排前的融合层（bm25_rank/vec_rank/rrf/因子），
/// reranker 反序改写命中顺序后：恒等式 `final = rrf×(1+boost?+cw)`
/// 仍锁定、final == score（分值不吃精排）、各路 rank 与无精排版
/// 逐条一致（M11 Task A 裁定 3 的测试锚定）。
#[tokio::test]
async fn explain_identity_survives_rerank_reordering() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 3 条 BM25 均命中「连接 耗尽」的记忆 + 各自向量（两路均有候选）
    let mut mems: Vec<Memory> = Vec::with_capacity(3);
    for i in 0..3 {
        mems.push(
            lt.add(sem(
                Some(&format!("排重标题{i}")),
                &format!("连接耗尽场景记录编号 {i}，内容各不相同"),
                "personal:hjx",
            ))
            .await
            .unwrap(),
        );
    }
    for (i, m) in mems.iter().enumerate() {
        lt.store
            .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.1, 0.15])
            .await
            .unwrap();
        // 预触 recency（两轮检索的 last_accessed_at 信号一致——排除
        // touch 回写对第二轮的因子扰动，锚定"只改序"本身）
        let _ = lt.get(&m.id).await.unwrap();
    }
    let base = spawn_fake_embeddings([0.95, 0.15]);
    lt.set_embedder(Some(embedder_for(&base)));
    lt.apply_search_tuning(SearchTuning {
        search_weights: lingtai_search::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        },
        ..lt.search_tuning()
    });

    // 第一轮（无 reranker）：融合序 + 每条 explain 快照
    let hits0 = lt
        .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits0.len(), 3);
    let order0: Vec<String> = hits0.iter().map(|h| h.id.clone()).collect();
    let exp0: HashMap<String, HitExplain> = hits0
        .iter()
        .map(|h| (h.id.clone(), h.explain.clone().unwrap()))
        .collect();

    // rerank mock：按请求 texts（融合序）反序返回
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"index": 2, "score": 0.9},
            {"index": 1, "score": 0.5},
            {"index": 0, "score": 0.1},
        ])))
        .expect(1)
        .mount(&server)
        .await;
    lt.set_reranker(Some(
        Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            ..Default::default()
        })
        .unwrap(),
    ));

    let hits = lt
        .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits.len(), 3);

    // 序被精排反序改写
    let order: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(
        order,
        vec![order0[2].as_str(), order0[1].as_str(), order0[0].as_str(),],
        "reranker 应把融合序改写为精排序"
    );

    // 分不改：每条的 score 与无精排版一致（1e-5 容差——两轮间隔的
    // recency 时间衰减在 f32 精度下远小于该容差）
    for h in &hits {
        let e = h.explain.as_ref().unwrap();
        let e0 = exp0.get(&h.id).expect("两轮命中集一致");
        assert!(
            (h.score - e0.final_score).abs() < 1e-5,
            "rerank 不得改分：{} vs {}",
            h.score,
            e0.final_score
        );
        // 恒等式在精排在场时仍锁定（final == score 同锚）
        let rhs = e.rrf * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w);
        assert!(
            (e.final_score - rhs).abs() < 1e-5,
            "恒等式破坏（rerank 在场）：{e:?}"
        );
        assert!((e.final_score - h.score).abs() < 1e-6);
        // 分解各字段与无精排版逐条一致（rank/rrf/因子都是精排前量）
        assert_eq!(e.bm25_rank, e0.bm25_rank, "bm25_rank 不吃精排");
        assert_eq!(e.vec_rank, e0.vec_rank, "vec_rank 不吃精排");
        assert!(
            (e.rrf - e0.rrf).abs() < 1e-6,
            "rrf 不吃精排：{e:?} vs {e0:?}"
        );
        assert_eq!(e.recency_boost.is_some(), e0.recency_boost.is_some());
        assert!(
            (e.confidence_w - e0.confidence_w).abs() < 1e-6,
            "confidence_w 不吃精排"
        );
    }
    server.verify().await;
}

// ---- M13（spec §12.9-1）：hybrid 两路融合前的时间过滤 ----

/// 纯 BM25 降级路（无 embedder）：界外条目不浮现、闭区间两端恰好
/// 命中、+08:00 与 Z 同时刻同结果、与行级 ACL 组合 AND、无 time 零漂移。
#[tokio::test]
async fn hybrid_time_filter_pure_bm25_path() {
    use lingtai_store::backend::{ScopeView, TimeRange};
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 三条同锚词（「时间锚」）记忆，created_at 严格递增（插入序）
    let early = lt
        .add(sem(None, "时间锚 晚间复盘早于此的正文甲", "team:eng"))
        .await
        .unwrap();
    let mid = lt
        .add(sem(None, "时间锚 午间标记界中正文乙乙", "personal:alice"))
        .await
        .unwrap();
    let late = lt
        .add(sem(None, "时间锚 清晨记录界内正文丙丙", "team:eng"))
        .await
        .unwrap();
    assert!(early.created_at < mid.created_at && mid.created_at < late.created_at);

    let ids_of = |hits: &[lingtai_search::index::SearchHit]| -> Vec<String> {
        hits.iter().map(|h| h.id.clone()).collect()
    };

    // since = mid.created_at：闭下界恰好命中乙（甲界外）
    let r = TimeRange::parse_opt(Some(mid.created_at.as_str()), None)
        .unwrap()
        .unwrap();
    let f = MemFilter {
        time: Some(r),
        ..MemFilter::default()
    };
    let got = ids_of(&lt.hybrid_search("时间锚", &f, 10).await.unwrap());
    assert!(!got.contains(&early.id), "界外不浮现：{got:?}");
    assert!(got.contains(&mid.id), "闭下界恰好命中");
    assert!(got.contains(&late.id));

    // until = mid.created_at：闭上界恰好命中乙（丙界外）
    let r = TimeRange::parse_opt(None, Some(mid.created_at.as_str()))
        .unwrap()
        .unwrap();
    let f = MemFilter {
        time: Some(r),
        ..MemFilter::default()
    };
    let got = ids_of(&lt.hybrid_search("时间锚", &f, 10).await.unwrap());
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.contains(&early.id) && got.contains(&mid.id));

    // 跨时区等价：mid 时刻的 +08:00 表达 → 同结果集
    let cst = chrono::DateTime::parse_from_rfc3339(&mid.created_at)
        .unwrap()
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    assert!(cst.ends_with("+08:00"), "前置：+08:00 形态");
    let r_cst = TimeRange::parse_opt(Some(cst.as_str()), None)
        .unwrap()
        .unwrap();
    let f_cst = MemFilter {
        time: Some(r_cst),
        ..MemFilter::default()
    };
    let got_cst = ids_of(&lt.hybrid_search("时间锚", &f_cst, 10).await.unwrap());
    let f_z = MemFilter {
        time: TimeRange::parse_opt(Some(mid.created_at.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let got_z = ids_of(&lt.hybrid_search("时间锚", &f_z, 10).await.unwrap());
    assert_eq!(got_cst, got_z, "+08:00 与 Z 同时刻同结果集");

    // 行级 ACL（bob 视角）+ since：乙(personal:alice) 不可见
    let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
    let f = MemFilter {
        time: TimeRange::parse_opt(Some(mid.created_at.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let got = ids_of(
        &lt.hybrid_search_visible("时间锚", &f, &view, 10)
            .await
            .unwrap(),
    );
    assert_eq!(got, vec![late.id.clone()], "行级 ACL + 时间 AND：{got:?}");

    // 无 time 零漂移：三条全回
    let got = ids_of(
        &lt.hybrid_search("时间锚", &MemFilter::default(), 10)
            .await
            .unwrap(),
    );
    assert_eq!(got.len(), 3, "{got:?}");
}

/// 向量路：BM25 零命中语料下命中只能来自向量召回——时间谓词经
/// knn 下推（sqlite over-fetch / PG SQL 同语义），界外近邻不浮现、
/// 界内远邻召回；until 早于一切 → 空；无 time 零漂移（近邻照常浮现）。
#[tokio::test]
async fn hybrid_time_filter_vector_path() {
    use lingtai_store::backend::TimeRange;
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    // 语料与 QUERY 零词重叠（BM25 路零命中），向量贴近/远离查询
    let early = lt
        .add(sem(None, "白昼巡检填充手册补遗两页", "personal:hjx"))
        .await
        .unwrap();
    lt.store
        .upsert_vector(&early.id, 2, &[0.9, 0.2])
        .await
        .unwrap();
    let qualified = lt
        .add(sem(None, "深夜运维值班手册附录三章", "personal:hjx"))
        .await
        .unwrap();
    lt.store
        .upsert_vector(&qualified.id, 2, &[0.1, 0.99])
        .await
        .unwrap();
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    // 前置：BM25 路对查询零命中
    assert!(
        lt.search(QUERY, &MemFilter::default(), 10)
            .unwrap()
            .is_empty(),
        "前置失败：语料需与查询零词重叠"
    );

    // since = 合格项 created_at：界外近邻（更早）被剔，命中只剩合格项
    let f = MemFilter {
        time: TimeRange::parse_opt(Some(qualified.created_at.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![qualified.id.as_str()],
        "向量路时间过滤后只剩界内合格项"
    );

    // until 早于一切行 → 空
    let before_all = (chrono::DateTime::parse_from_rfc3339(&early.created_at).unwrap()
        - chrono::TimeDelta::seconds(1))
    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let f = MemFilter {
        time: TimeRange::parse_opt(None, Some(before_all.as_str())).unwrap(),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
    assert!(hits.is_empty(), "全行界外应空：{hits:?}");

    // 无 time 零漂移：近邻（更贴查询向量）照常经向量路浮现
    let hits = lt
        .hybrid_search(QUERY, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].id, early.id, "无区间时近邻在前（原语义）");
}

/// BM25 路 over-fetch（M13 沿 M10 形状）：60 条同分界外填充 + 1 条
/// 界内合格（BM25 序第 61 位）——limit=30 时窗口须从 30 扩到
/// min(200, 3×30)=90 才能召回界内项（同分并列按文档序 = 插入序，
/// 合格项稳定垫底）。
#[tokio::test]
async fn hybrid_time_filter_overfetches_bm25_window() {
    use lingtai_store::backend::TimeRange;
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    for i in 0..60 {
        lt.add(sem(
            None,
            &format!("时间扩窗同构正文锚点{i:02}"),
            "team:eng",
        ))
        .await
        .unwrap();
    }
    let qualified = lt
        .add(sem(None, "时间扩窗同构正文锚点合格", "team:eng"))
        .await
        .unwrap();

    let f = MemFilter {
        time: TimeRange::parse_opt(Some(qualified.created_at.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search("时间 扩窗", &f, 30).await.unwrap();
    assert!(
        hits.iter().any(|h| h.id == qualified.id),
        "3× 扩窗后第 61 位界内项可见：{} 条命中",
        hits.len()
    );
    assert_eq!(hits.len(), 1, "界外填充全被剔：{hits:?}");
}

/// R1（亚 µs 下界两路同判，fix 回合）：since = 行 created_at + 789ns
/// 时 BM25 融合前 retain 与向量路 knn 下推一致排除（µs 对齐对照界
/// 含入）——sqlite 单后端下面内两路同串同判；PG 侧由
/// `time_range_sub_microsecond_since_consistent_across_backends`
/// 锁定。
#[tokio::test]
async fn hybrid_sub_microsecond_since_same_judgment_both_paths() {
    use lingtai_store::backend::TimeRange;
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let fmt_ns = |t: chrono::DateTime<chrono::FixedOffset>| {
        t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    };

    // BM25 路（无 embedder）：行 created_at 为 C（任意 ns），界取
    // C+789ns（排除——归一串 ns 精确 > C）与 C 的 µs 下取整（含入——
    // µs 对齐界不受 ceil 影响，闭下界判 C ≥ floorµs(C)）
    let m = lt
        .add(sem(None, "亚微秒双路正文甲锚，内容互异", "personal:hjx"))
        .await
        .unwrap();
    let c = chrono::DateTime::parse_from_rfc3339(&m.created_at).unwrap();
    let above = fmt_ns(c + chrono::TimeDelta::nanoseconds(789));
    let floor_us =
        fmt_ns(c - chrono::TimeDelta::nanoseconds(i64::from(c.timestamp_subsec_nanos() % 1_000)));
    let f_above = MemFilter {
        time: TimeRange::parse_opt(Some(above.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search("甲锚", &f_above, 10).await.unwrap();
    assert!(
        !hits.iter().any(|h| h.id == m.id),
        "BM25 路：since=C+789ns 排除：{hits:?}"
    );
    let f_floor = MemFilter {
        time: TimeRange::parse_opt(Some(floor_us.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search("甲锚", &f_floor, 10).await.unwrap();
    assert_eq!(hits.len(), 1, "µs 对齐界（C 下取整）含入：{hits:?}");
    assert_eq!(hits[0].id, m.id);

    // 向量路（BM25 零命中语料 + embedder）：knn 下推同判
    let qualified = lt
        .add(sem(None, "白昼巡检亚微秒手册补遗两页", "personal:hjx"))
        .await
        .unwrap();
    lt.store
        .upsert_vector(&qualified.id, 2, &[0.1, 0.99])
        .await
        .unwrap();
    let server = query_embedding_server().await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    // 前置：两行与 QUERY 零词重叠（命中只能来自向量路）
    assert!(
        lt.search(QUERY, &MemFilter::default(), 10)
            .unwrap()
            .is_empty(),
        "前置失败：语料需与查询零词重叠"
    );
    let q = chrono::DateTime::parse_from_rfc3339(&qualified.created_at).unwrap();
    let above_q = fmt_ns(q + chrono::TimeDelta::nanoseconds(789));
    let floor_q =
        fmt_ns(q - chrono::TimeDelta::nanoseconds(i64::from(q.timestamp_subsec_nanos() % 1_000)));
    let f_above = MemFilter {
        time: TimeRange::parse_opt(Some(above_q.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search(QUERY, &f_above, 10).await.unwrap();
    assert!(hits.is_empty(), "向量路：since=行+789ns 同判排除：{hits:?}");
    let f_floor = MemFilter {
        time: TimeRange::parse_opt(Some(floor_q.as_str()), None).unwrap(),
        ..MemFilter::default()
    };
    let hits = lt.hybrid_search(QUERY, &f_floor, 10).await.unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec![qualified.id.as_str()],
        "µs 对齐界（行 µs 下取整）向量路含入"
    );
}

// ---- M17：BM25 路查询改写（向量路保持原查询） ----

/// 改写只喂 BM25 路：chat（改写入口）与 embeddings（向量路）的请求体
/// 都必须是**原查询**，而 BM25 命中只能来自改写产物（文档与原查询零
/// 词重叠，且无向量行——向量路空手而归不干扰锚定）。请求体逐条检查
/// （wiremock 重复投递竞态下对"每一条"断言，不数总次数）。
#[tokio::test]
async fn rewrite_feeds_bm25_only_vector_leg_keeps_original_query() {
    const Q: &str = "生产环境怎么调优参数";
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let a = lt
        .add(sem(
            None,
            "部署需要 词汇甲 与 词汇乙 两项前置工作",
            "personal:hjx",
        ))
        .await
        .unwrap();
    // 前置：原查询与文档零 BM25 词重叠——命中只能来自改写产物
    assert!(
        lt.search(Q, &MemFilter::default(), 10).unwrap().is_empty(),
        "前置失败：查询与文档存在 BM25 词重叠，语料需换词"
    );
    // 双端点 mock（同 server 分路径应答）：chat 回改写产物，embeddings
    // 回固定二维向量
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "词汇甲 词汇乙"}}]
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [0.95, 0.15]}]
        })))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    lt.set_query_rewriter(Some(
        lingtai_llm::ChatClient::new(&lingtai_llm::ChatCfg {
            base_url: server.uri(),
            model: "test-chat-model".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));
    let hits = lt
        .hybrid_search(Q, &MemFilter::default(), 10)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == a.id),
        "BM25 路应吃到改写产物（词汇甲/乙）：{hits:?}"
    );
    // 请求体铁证：chat 的 user 消息与 embeddings 的 input 都是原查询
    let reqs = server.received_requests().await.expect("captured requests");
    let (mut chat_bodies, mut embed_bodies) = (0usize, 0usize);
    for r in &reqs {
        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        match r.url.path() {
            "/chat/completions" => {
                chat_bodies += 1;
                assert_eq!(
                    v["messages"][1]["content"],
                    json!(Q),
                    "改写入口必须吃原查询：{v}"
                );
            }
            "/embeddings" => {
                embed_bodies += 1;
                assert_eq!(v["input"], json!([Q]), "向量路必须吃原查询：{v}");
            }
            other => panic!("意外请求路径：{other}"),
        }
    }
    assert!(chat_bodies >= 1, "改写应实际发生");
    assert!(embed_bodies >= 1, "查询嵌入应实际发生");
}

// ---- M21（spec §12.17）：检索图路——RRF 第三路 + fail-closed 邻居浮现 ----

// ---- M22（spec §12.18，R-M22-2）：edge_weight_floor 图路边门槛 ----

/// 委托包装（失败注入专用）：touch_accessed 缺省恒 Err（M5-T1 回写降级
/// 铁则测试）；`touch_forward` 置真后改为转发内层——转发前先过
/// `touch_gate` 闸门（关着就等放行；在途回写等待用例的观察面：命中已
/// 返回而回写还压在途中的窗口，放行时机由用例掌握、不靠时间余量）。
/// list_memories 受 `fail_list` 开关控制（M6-B1 reweight
/// 元数据降级测试——开关闭合后恒 Err，闭合前正常以供 open 装配与
/// 对照组）；list_entity_aliases 受 `fail_aliases` 开关控制（M57 Part A
/// search_graph_hits 别名拉取 fail-open 测试，闭合语义同 fail_list）。
/// knn_ranged 逐调用记录 k（M27 W1 召回窗测试的观察面——
/// 融合路 knn 下推的 k 即两路 over-fetch 窗宽）。其余全量转发
/// sqlite 后端。
/// 批 13b T5 起随段迁本文件（文件内私有）；graph 侧 tests/graph_hits.rs
/// 持同源副本做别名拉取失败注入。
struct TouchFail {
    inner: std::sync::Arc<lingtai_store::sqlite::SqliteStore>,
    fail_list: std::sync::atomic::AtomicBool,
    fail_aliases: std::sync::atomic::AtomicBool,
    knn_ks: std::sync::Mutex<Vec<usize>>,
    /// touch_accessed 的转发开关：false = 恒 Err（缺省，回写降级用例）；
    /// true = 转发内层 sqlite（先过 `touch_gate` 闸门）。
    touch_forward: std::sync::atomic::AtomicBool,
    /// 转发闸门（watch，false = 关）：转发前等它置真；缺省 `channel(false)`
    /// 的接收端——不转发时无人读。用例持发送端放行。
    touch_gate: tokio::sync::watch::Receiver<bool>,
}

#[async_trait::async_trait]
impl lingtai_store::backend::StoreBackend for TouchFail {
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::add_memory(self.inner.as_ref(), m).await
    }
    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        lingtai_store::backend::StoreBackend::get_memory(self.inner.as_ref(), id).await
    }
    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        lingtai_store::backend::StoreBackend::get_memory_quiet(self.inner.as_ref(), id).await
    }
    // M57 as-of 历史读（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        lingtai_store::backend::StoreBackend::get_memory_as_of(self.inner.as_ref(), id, at).await
    }
    // M64 webhooks 六法（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<lingtai_store::backend::WebhookRecord> {
        lingtai_store::backend::StoreBackend::create_webhook(
            self.inner.as_ref(),
            url,
            secret,
            kinds,
        )
        .await
    }
    async fn list_webhooks(&self) -> anyhow::Result<Vec<lingtai_store::backend::WebhookRecord>> {
        lingtai_store::backend::StoreBackend::list_webhooks(self.inner.as_ref()).await
    }
    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<lingtai_store::backend::WebhookRecord>> {
        lingtai_store::backend::StoreBackend::update_webhook(
            self.inner.as_ref(),
            id,
            url,
            kinds,
            enabled,
        )
        .await
    }
    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::delete_webhook(self.inner.as_ref(), id).await
    }
    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_webhook_cursor(
            self.inner.as_ref(),
            id,
            last_delivered_id,
        )
        .await
    }
    async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_events_since(
            self.inner.as_ref(),
            after_id,
            limit,
        )
        .await
    }
    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::update_memory(
            self.inner.as_ref(),
            id,
            m,
            actor,
            reason,
        )
        .await
    }
    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::set_status(
            self.inner.as_ref(),
            id,
            status,
            actor,
            reason,
            expected_scope,
        )
        .await
    }
    async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("list_memories injected failure (reweight metadata path)");
        }
        lingtai_store::backend::StoreBackend::list_memories(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            not_scope,
            limit,
            offset,
        )
        .await
    }
    // M13：trait 扩口（编译期强制补齐）——转发即可，时间语义由内层
    // sqlite 后端承担（本 mock 只注入 touch/list 两类失败）
    async fn list_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        tags: Option<&[String]>,
        not_scope: Option<&[String]>,
        view: Option<&lingtai_store::backend::ScopeView>,
        range: Option<&lingtai_store::backend::TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        order: lingtai_store::backend::MemoryOrder,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("list_memories injected failure (reweight metadata path)");
        }
        lingtai_store::backend::StoreBackend::list_memories_ranged(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            tags,
            not_scope,
            view,
            range,
            exclude_expired,
            pinned,
            order,
            limit,
            offset,
        )
        .await
    }
    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        lingtai_store::backend::StoreBackend::list_versions(self.inner.as_ref(), id).await
    }
    async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::has_ttl_memories(self.inner.as_ref()).await
    }
    // M96 prospective 四原语（trait 义务——纯转发，毒针面只覆盖
    // touch/list）
    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::list_due_triggers(self.inner.as_ref(), now, batch)
            .await
    }
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::fire_due_triggers(self.inner.as_ref(), ids, now).await
    }
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::ack_trigger(self.inner.as_ref(), id, actor).await
    }
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        lingtai_store::backend::StoreBackend::prospective_stats(self.inner.as_ref(), now).await
    }
    // M96 T7 到期目录原语（trait 义务——纯转发，毒针面只覆盖
    // touch/list）
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::list_fired_triggers(
            self.inner.as_ref(),
            now,
            window_secs,
            scope,
            limit,
        )
        .await
    }
    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<lingtai_store::backend::RolledBack> {
        lingtai_store::backend::StoreBackend::rollback_memory(
            self.inner.as_ref(),
            id,
            version_no,
            actor,
            expected_latest_version,
        )
        .await
    }
    async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<lingtai_store::backend::Restored> {
        lingtai_store::backend::StoreBackend::restore_archived(
            self.inner.as_ref(),
            id,
            actor,
            expected_latest_version,
        )
        .await
    }
    // M51：trait 扩口（编译期强制补齐）——转发即可，提案校验链由内层
    // 后端承担（本 mock 只注入 touch/list 两类失败）
    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::propose_memory_edit(
            self.inner.as_ref(),
            target_id,
            patch,
        )
        .await
    }
    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::propose_memory_deprecation(
            self.inner.as_ref(),
            target_id,
            reason,
        )
        .await
    }
    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory> {
        lingtai_store::backend::StoreBackend::apply_memory_proposal(
            self.inner.as_ref(),
            proposal_id,
            actor,
            reason,
            expected_target_pinned,
            expected_proposal_version,
        )
        .await
    }
    // M14：trait 扩口（编译期强制补齐）——转发即可，三态判定与目标
    // 查询由内层后端承担（本 mock 只注入 touch/list 两类失败）
    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<lingtai_store::backend::TranscriptUpsert> {
        lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
            self.inner.as_ref(),
            t,
            at,
        )
        .await
    }
    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::memories_by_source_prefix(self.inner.as_ref(), prefix)
            .await
    }
    async fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&lingtai_store::backend::ScopeView>,
        status: Option<&MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::list_memories_by_source(
            self.inner.as_ref(),
            source_prefix,
            view,
            status,
            limit,
            offset,
        )
        .await
    }
    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::get_transcript(self.inner.as_ref(), id).await
    }
    // M91 T3 段行批量回填（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::get_transcripts_by_ids(self.inner.as_ref(), ids).await
    }
    // M91 T5 段邻查（trait 义务——纯转发）
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::transcript_neighbors(
            self.inner.as_ref(),
            seg_session_id,
            owner,
            machine,
            adjacent,
        )
        .await
    }
    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::latest_transcript_for(
            self.inner.as_ref(),
            owner,
            machine,
            session_id,
        )
        .await
    }
    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::unprocessed_transcripts(
            self.inner.as_ref(),
            after_id,
            limit,
            include_untrusted,
        )
        .await
    }
    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::transcript_owners(self.inner.as_ref()).await
    }
    // M91 T6：trait 扩口（编译期强制补齐）——转发即可（毒针面只覆盖
    // touch/list）
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::purge_expired_transcripts_ids(
            self.inner.as_ref(),
            retention_days,
            batch,
            now_rfc3339,
            default_user,
        )
        .await
    }
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_expired_transcripts(
            self.inner.as_ref(),
            retention_days,
            now_rfc3339,
            default_user,
        )
        .await
    }
    async fn export_user_data(
        &self,
        username: &str,
    ) -> anyhow::Result<lingtai_store::backend::ExportBundle> {
        lingtai_store::backend::StoreBackend::export_user_data(self.inner.as_ref(), username).await
    }
    async fn purge_user_data(
        &self,
        username: &str,
        scope: lingtai_store::backend::PurgeScope,
        operator: &str,
    ) -> anyhow::Result<lingtai_store::backend::PurgeCounts> {
        lingtai_store::backend::StoreBackend::purge_user_data(
            self.inner.as_ref(),
            username,
            scope,
            operator,
        )
        .await
    }
    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::recent_active_episodic(self.inner.as_ref(), limit)
            .await
    }
    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::get_dream_state(self.inner.as_ref(), key).await
    }
    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_dream_state(self.inner.as_ref(), key, value).await
    }
    // M64 I-3 修复波：attempts kv 清退口（纯转发）
    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_dream_state(self.inner.as_ref(), key).await
    }
    async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::take_dream_state(self.inner.as_ref(), key).await
    }
    // M93 T10（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        lingtai_store::backend::StoreBackend::list_dream_state_prefix(self.inner.as_ref(), prefix)
            .await
    }
    // M93 T10（trait 义务——纯转发）
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::tombstone_transcript_sessions(
            self.inner.as_ref(),
            owner,
            machine,
            session_ids,
            now_rfc3339,
        )
        .await
    }
    // M53：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
    // touch/list 两类失败）
    async fn list_transcripts(
        &self,
        filter: &lingtai_store::backend::TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TranscriptSummary>> {
        lingtai_store::backend::StoreBackend::list_transcripts(
            self.inner.as_ref(),
            filter,
            limit,
            offset,
        )
        .await
    }
    async fn list_acl(&self) -> anyhow::Result<Vec<lingtai_store::backend::AclRow>> {
        lingtai_store::backend::StoreBackend::list_acl(self.inner.as_ref()).await
    }
    async fn set_acl(
        &self,
        scope: &str,
        user: &str,
        role: lingtai_store::backend::Role,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_acl(self.inner.as_ref(), scope, user, role).await
    }
    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_acl(self.inner.as_ref(), scope, user).await
    }
    async fn create_login_code(
        &self,
        code: &lingtai_store::backend::NewLoginCode,
    ) -> anyhow::Result<lingtai_store::backend::LoginCodeRow> {
        lingtai_store::backend::StoreBackend::create_login_code(self.inner.as_ref(), code).await
    }
    async fn consume_login_code(
        &self,
        code: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::LoginCodeRow>> {
        lingtai_store::backend::StoreBackend::consume_login_code(self.inner.as_ref(), code).await
    }
    // M44：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
    // touch/list 两类失败）
    async fn list_project_team(
        &self,
    ) -> anyhow::Result<Vec<lingtai_store::backend::ProjectTeamRow>> {
        lingtai_store::backend::StoreBackend::list_project_team(self.inner.as_ref()).await
    }
    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_project_team(self.inner.as_ref(), project, team)
            .await
    }
    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_project_team(self.inner.as_ref(), project)
            .await
    }
    // M48：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
    // touch/list 两类失败）
    async fn list_team_members(
        &self,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TeamMemberRow>> {
        lingtai_store::backend::StoreBackend::list_team_members(self.inner.as_ref()).await
    }
    async fn upsert_team_member(
        &self,
        team: &str,
        user: &str,
        role: lingtai_store::backend::Role,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_team_member(
            self.inner.as_ref(),
            team,
            user,
            role,
        )
        .await
    }
    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_team_member(self.inner.as_ref(), team, user)
            .await
    }
    async fn list_scope_meta(&self) -> anyhow::Result<Vec<lingtai_store::backend::ScopeMetaRow>> {
        lingtai_store::backend::StoreBackend::list_scope_meta(self.inner.as_ref()).await
    }
    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: lingtai_store::backend::Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_scope_meta(
            self.inner.as_ref(),
            scope,
            visibility,
            name,
            note,
        )
        .await
    }
    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_scope_meta(self.inner.as_ref(), scope).await
    }
    // M15：users DAO trait 扩口（编译期强制补齐）——纯转发，本 mock 只
    // 注入 touch/list 两类失败
    async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::find_user_by_token_hash(
            self.inner.as_ref(),
            token_hash,
        )
        .await
    }
    async fn get_user(
        &self,
        username: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::get_user(self.inner.as_ref(), username).await
    }
    async fn list_users(&self) -> anyhow::Result<Vec<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::list_users(self.inner.as_ref()).await
    }
    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::create_user(
            self.inner.as_ref(),
            username,
            token_hash,
            is_admin,
            expires_at,
        )
        .await
    }
    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::reset_user_token(
            self.inner.as_ref(),
            username,
            token_hash,
        )
        .await
    }
    // M50：trait 扩口（编译期强制补齐）——转发即可，本 mock 只注入
    // touch/list 两类失败
    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        lingtai_store::backend::StoreBackend::issue_token(
            self.inner.as_ref(),
            username,
            token_hash,
            label,
            expires_at,
        )
        .await
    }
    async fn list_tokens(
        &self,
        username: &str,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TokenRecord>> {
        lingtai_store::backend::StoreBackend::list_tokens(self.inner.as_ref(), username).await
    }
    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::revoke_token(self.inner.as_ref(), username, id).await
    }
    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::set_user_admin(
            self.inner.as_ref(),
            username,
            is_admin,
        )
        .await
    }
    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::update_user_profile(
            self.inner.as_ref(),
            username,
            display_name,
            email,
        )
        .await
    }
    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_user_disabled(
            self.inner.as_ref(),
            username,
            disabled,
        )
        .await
    }
    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::disable_user_guard_last_admin(
            self.inner.as_ref(),
            username,
        )
        .await
    }
    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::delete_user_cascade_guard_last_admin(
            self.inner.as_ref(),
            username,
        )
        .await
    }
    // M46：trait 扩口（编译期强制补齐）——转发即可，交接单语义由
    // 内层 sqlite 后端承担（本 mock 只注入 touch/list 两类失败）
    async fn create_handoff(
        &self,
        h: &lingtai_types::model::NewHandoff,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::create_handoff(self.inner.as_ref(), h).await
    }
    async fn get_handoff(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::get_handoff(self.inner.as_ref(), id).await
    }
    async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[lingtai_types::model::HandoffStatus],
    ) -> anyhow::Result<Vec<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::list_handoffs(
            self.inner.as_ref(),
            user,
            my_teams,
            direction,
            statuses,
        )
        .await
    }
    async fn list_handoffs_all(
        &self,
        statuses: &[lingtai_types::model::HandoffStatus],
    ) -> anyhow::Result<Vec<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::list_handoffs_all(self.inner.as_ref(), statuses).await
    }
    async fn set_handoff_status(
        &self,
        id: &str,
        to: lingtai_types::model::HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::set_handoff_status(self.inner.as_ref(), id, to, actor)
            .await
    }
    async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::claim_handoff(self.inner.as_ref(), id, claimer, actor)
            .await
    }
    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: lingtai_types::model::HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::redirect_handoff(
            self.inner.as_ref(),
            id,
            new_to_user,
            expect_status,
            actor,
        )
        .await
    }
    async fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::handoff_reachable(
            self.inner.as_ref(),
            to_user,
            my_teams,
            row_owner,
            machine,
            session_id,
        )
        .await
    }
    // M23：trait 扩口（图谱面节点元数据批查）——转发即可
    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        lingtai_store::backend::StoreBackend::memories_by_ids(self.inner.as_ref(), ids).await
    }
    // M46：trait 扩口（编译期强制补齐）——转发即可，实体图谱语义由
    // 内层 sqlite 后端承担
    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        lingtai_store::backend::StoreBackend::upsert_entity(self.inner.as_ref(), name, scope, type_)
            .await
    }
    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Entity>> {
        lingtai_store::backend::StoreBackend::entities_for(self.inner.as_ref(), scope, names).await
    }
    // M93 T6：trait 扩口（编译期强制补齐）——转发即可
    async fn entities_by_ids(
        &self,
        scope: &str,
        ids: &[&str],
    ) -> anyhow::Result<Vec<lingtai_store::backend::Entity>> {
        lingtai_store::backend::StoreBackend::entities_by_ids(self.inner.as_ref(), scope, ids).await
    }
    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::insert_relation(
            self.inner.as_ref(),
            src_id,
            dst_id,
            predicate,
            source_memory_id,
            scope,
        )
        .await
    }
    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Relation>> {
        lingtai_store::backend::StoreBackend::relations_from_entities(
            self.inner.as_ref(),
            scope,
            ids,
            hops,
        )
        .await
    }
    // M57 Part A：trait 扩口（编译期强制补齐）——转发即可，别名三法
    // 语义由内层 sqlite 后端承担
    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::link_entity_alias(
            self.inner.as_ref(),
            canonical_id,
            alias,
            scope,
            source,
        )
        .await
    }
    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::resolve_entity_alias(
            self.inner.as_ref(),
            alias,
            scope,
        )
        .await
    }
    async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::unlink_entity_alias(
            self.inner.as_ref(),
            alias,
            scope,
            canonical_id,
        )
        .await
    }
    async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<lingtai_store::backend::AliasRow>> {
        lingtai_store::backend::StoreBackend::list_alias_rows(
            self.inner.as_ref(),
            scope,
            canonical_id,
        )
        .await
    }
    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        // M57 Part A：别名拉取失败注入（search_graph_hits fail-open
        // 测试——闭合语义沿 fail_list 先例）
        if self.fail_aliases.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("list_entity_aliases injected failure (alias pull path)");
        }
        lingtai_store::backend::StoreBackend::list_entity_aliases(self.inner.as_ref(), scope, names)
            .await
    }
    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_vector(
            self.inner.as_ref(),
            memory_id,
            dim,
            vec,
        )
        .await
    }
    async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::upsert_vector_if_content(
            self.inner.as_ref(),
            memory_id,
            dim,
            vec,
            title,
            body,
            model_fp,
        )
        .await
    }
    async fn stale_vector_ids(&self, limit: usize, model_fp: &str) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::stale_vector_ids(self.inner.as_ref(), limit, model_fp)
            .await
    }
    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        lingtai_store::backend::StoreBackend::get_all_vectors(self.inner.as_ref()).await
    }
    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &lingtai_store::backend::KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        lingtai_store::backend::StoreBackend::knn(self.inner.as_ref(), query_vec, k, filter).await
    }
    // M13：trait 扩口（编译期强制补齐）——转发即可；M27 W1 起先记录
    // k（召回窗观察面）再转发
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &lingtai_store::backend::KnnFilter,
        range: Option<&lingtai_store::backend::TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn_ks.lock().unwrap().push(k);
        lingtai_store::backend::StoreBackend::knn_ranged(
            self.inner.as_ref(),
            query_vec,
            k,
            filter,
            range,
        )
        .await
    }
    // M91 T1 段向量三法（trait 义务——纯转发，毒针面只覆盖 touch/list）
    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::transcript_upsert_vec(
            self.inner.as_ref(),
            transcript_id,
            embedding,
        )
        .await
    }

    async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::transcript_upsert_vec_live(
            self.inner.as_ref(),
            transcript_id,
            embedding,
        )
        .await
    }
    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::transcript_delete_vec(self.inner.as_ref(), ids).await
    }
    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&lingtai_store::backend::TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        lingtai_store::backend::StoreBackend::transcript_knn(
            self.inner.as_ref(),
            qvec,
            k,
            owner,
            range,
        )
        .await
    }
    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memories_without_vector(self.inner.as_ref(), limit)
            .await
    }
    async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memory_ids_after(self.inner.as_ref(), after_id, limit)
            .await
    }
    async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<lingtai_types::model::TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::transcripts_without_vector(
            self.inner.as_ref(),
            after_id,
            limit,
        )
        .await
    }
    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memories_by_source(self.inner.as_ref(), prefix).await
    }
    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        lingtai_store::backend::StoreBackend::append_event(self.inner.as_ref(), e).await
    }
    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        lingtai_store::backend::StoreBackend::list_recent_events(self.inner.as_ref(), limit).await
    }
    async fn stats_counts(&self) -> anyhow::Result<lingtai_store::backend::StatsCounts> {
        lingtai_store::backend::StoreBackend::stats_counts(self.inner.as_ref()).await
    }
    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        lingtai_store::backend::StoreBackend::latest_event_payloads(self.inner.as_ref(), kinds)
            .await
    }
    // M30-T6：trait 扩口（编译期强制补齐）——转发即可
    async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_events_by_kind(self.inner.as_ref(), kind, limit)
            .await
    }
    async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::prune_events(self.inner.as_ref(), kind, before).await
    }
    // M86 A4：trait 扩口（编译期强制补齐）——转发即可（毒针面无
    // dream runs 注入）
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_dream_run_events(
            self.inner.as_ref(),
            run_id,
            limit,
        )
        .await
    }
    // M86 A3：trait 扩口（编译期强制补齐）——转发即可（毒针面只覆盖
    // touch/list/aliases/knn/vectors，矛盾裁决表无注入面）
    async fn insert_conflict(
        &self,
        c: &lingtai_types::model::NewConflict,
    ) -> anyhow::Result<lingtai_types::model::ConflictRecord> {
        lingtai_store::backend::StoreBackend::insert_conflict(self.inner.as_ref(), c).await
    }
    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[lingtai_types::model::ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::ConflictRecord>> {
        lingtai_store::backend::StoreBackend::list_conflicts(
            self.inner.as_ref(),
            owner,
            statuses,
            limit,
            offset,
        )
        .await
    }

    async fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::open_proposal_for(self.inner.as_ref(), target_id)
            .await
    }
    async fn get_conflict(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::ConflictRecord>> {
        lingtai_store::backend::StoreBackend::get_conflict(self.inner.as_ref(), id).await
    }
    // M86 T4：trait 扩口（编译期强制补齐）——纯转发（毒针面无矛盾
    // 裁决注入面）
    async fn resolve_conflict(
        &self,
        id: &str,
        to: lingtai_types::model::ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<lingtai_types::model::ConflictResolution> {
        lingtai_store::backend::StoreBackend::resolve_conflict(
            self.inner.as_ref(),
            id,
            to,
            resolution,
            actor,
            abandon,
            restore,
            reason,
        )
        .await
    }
    async fn snapshot_to(&self, dst: &std::path::Path) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::snapshot_to(self.inner.as_ref(), dst).await
    }
    fn snapshot_suffix(&self) -> &'static str {
        lingtai_store::backend::StoreBackend::snapshot_suffix(self.inner.as_ref())
    }
    fn backend_name(&self) -> &'static str {
        lingtai_store::backend::StoreBackend::backend_name(self.inner.as_ref())
    }
    // M16：trait 扩口（编译期强制补齐）——转发即可（inner 为 sqlite，
    // 恒 false；BM25 两法转发 sqlite 的 Ok(None) 覆盖，本 mock 无 BM25
    // 注入面——批 11 起零缺省实现，语义经 inner 显式覆盖承担）
    fn bm25_native(&self) -> bool {
        lingtai_store::backend::StoreBackend::bm25_native(self.inner.as_ref())
    }
    // 批 11（spec §5.2）：原 trait 缺省（None / Ok(None)）收编为显式
    // 转发——inner 为 sqlite，语义逐字节同。
    async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        lingtai_store::backend::StoreBackend::transcript_bm25_native(
            self.inner.as_ref(),
            q,
            owner,
            limit,
        )
        .await
    }
    async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &lingtai_store::backend::MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<lingtai_store::backend::SearchHit>>> {
        lingtai_store::backend::StoreBackend::bm25_search(
            self.inner.as_ref(),
            query_tokens,
            filter,
            cap,
        )
        .await
    }
    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        if !self
            .touch_forward
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            anyhow::bail!("touch boom (injected failure)")
        }
        // 闸门关着就等放行（watch 持状态：放行先于等待到达也不丢；发送端
        // 没了就照常转发）
        let mut gate = self.touch_gate.clone();
        let _ = gate.wait_for(|open| *open).await;
        lingtai_store::backend::StoreBackend::touch_accessed(self.inner.as_ref(), ids).await
    }
    // M113 契约扩口四原语（编译期强制补齐）——纯转发（本 mock 只注
    // 入 touch/list 两类失败，新面零注入）。
    #[allow(clippy::too_many_arguments)]
    async fn count_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&lingtai_store::backend::ScopeView>,
        range: Option<&lingtai_store::backend::TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        source: Option<&str>,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_memories_ranged(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            not_scope,
            tags,
            view,
            range,
            exclude_expired,
            pinned,
            source,
        )
        .await
    }
    async fn distinct_scopes(
        &self,
        view: Option<&lingtai_store::backend::ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::distinct_scopes(self.inner.as_ref(), view, limit)
            .await
    }
    async fn count_transcripts(
        &self,
        filter: &lingtai_store::backend::TranscriptFilter,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_transcripts(self.inner.as_ref(), filter).await
    }
    async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        lingtai_store::backend::StoreBackend::event_daily_counts(self.inner.as_ref(), kinds, days)
            .await
    }
    // R8-C 契约扩口（编译期强制补齐）——纯转发
    async fn list_events_filtered(
        &self,
        q: &lingtai_store::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<lingtai_store::backend::Event>, u64)> {
        lingtai_store::backend::StoreBackend::list_events_filtered(
            self.inner.as_ref(),
            q,
            offset,
            limit,
        )
        .await
    }
}

// ---- 用户写入面自动审（governance auto_approve）：add_reviewed 门面 ----

/// 过阈值臂：pending 落库后 confidence ≥ min_confidence → 自动翻转
/// Active（actor=auto，reason=auto:confidence≥X，版本链留痕可回滚）
/// + memories.approved 审计事件（auto: 前缀沿 dream 惯例）；不落
/// memories.added（已无需人审，added 是介入信号非入库流水）。
#[tokio::test]
async fn add_reviewed_auto_approves_above_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let policy = AutoReviewPolicy {
        min_confidence: 0.8,
        conflict_floor: None,
    };
    let mut nm = sem(None, "自动审过阈值的高置信记忆正文样本", "personal:hjx");
    nm.confidence = 0.9;
    nm.status = MemoryStatus::Pending;
    let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
    assert_eq!(m.status, MemoryStatus::Active, "过阈值自动批");
    let vs = lt.versions_of(&m.id).await.unwrap();
    assert_eq!(vs.len(), 1, "自动批落一条版本快照（可回滚安全网）");
    assert_eq!(vs[0].1, "auto", "版本 actor=auto");
    let evs = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "approved 审计恰一条");
    assert_eq!(evs[0].actor, "auto");
    assert_eq!(evs[0].payload["reason"], "auto:confidence>=0.8");
    assert_eq!(evs[0].payload["memory_id"], m.id);
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert!(added.is_empty(), "自动批不落 added（介入信号非流水）");
}

/// 不过阈值臂：confidence < min_confidence → 留 pending（等人审）+
/// memories.added 事件——actor 从 personal scope 提取 owner 段
/// （[`tpointer::owner_of_scope`]），payload 带 memory_id/scope。
#[tokio::test]
async fn add_reviewed_below_threshold_stays_pending_with_added_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let policy = AutoReviewPolicy {
        min_confidence: 0.8,
        conflict_floor: None,
    };
    let mut nm = sem(None, "不过阈值留人审的记忆正文样本", "personal:hjx");
    nm.confidence = 0.5;
    nm.status = MemoryStatus::Pending;
    let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
    assert_eq!(m.status, MemoryStatus::Pending, "不过阈值留 pending");
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 1, "added 介入事件恰一条");
    assert_eq!(added[0].actor, "hjx", "actor=scope owner 段");
    assert_eq!(added[0].payload["memory_id"], m.id);
    assert_eq!(added[0].payload["scope"], "personal:hjx");
    let approved = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap();
    assert!(approved.is_empty(), "未过阈值不落 approved");
}

/// 无策略臂：policy None（配置关/CLI 直连形态）→ 恒 pending（M30
/// 现状零漂移）+ added 介入事件（等人审信号不缺位）。
#[tokio::test]
async fn add_reviewed_without_policy_emits_added_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut nm = sem(None, "无策略恒留待审的记忆正文样本", "personal:hjx");
    nm.confidence = 0.99;
    nm.status = MemoryStatus::Pending;
    let m = lt.add_reviewed(nm, None).await.unwrap();
    assert_eq!(m.status, MemoryStatus::Pending, "无策略零漂移留 pending");
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].actor, "hjx");
}

/// team scope 臂：非 personal scope 无 owner 段 → added actor 回落
/// "system"（机身份，沿 INVALIDATE_ACTOR 惯例）。
#[tokio::test]
async fn add_reviewed_added_event_team_scope_falls_back_to_system() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let mut nm = sem(None, "team scope 无 owner 段的记忆正文样本", "team:eng");
    nm.confidence = 0.5;
    nm.status = MemoryStatus::Pending;
    lt.add_reviewed(nm, None).await.unwrap();
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].actor, "system", "非 personal 回落机身份");
    assert_eq!(added[0].payload["scope"], "team:eng");
}

/// procedural 豁免臂：procedural 类经 hook 目录 + memory_get 直达 agent
/// 执行面（事故半径最大）——置信再高也恒留人审，不参与自动批。
#[tokio::test]
async fn add_reviewed_procedural_type_exempt_from_auto_approve() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let policy = AutoReviewPolicy {
        min_confidence: 0.8,
        conflict_floor: None,
    };
    let mut nm = sem(None, "技能类记忆豁免自动审的正文样本", "personal:hjx");
    nm.type_ = MemoryType::Procedural;
    nm.confidence = 0.99;
    nm.status = MemoryStatus::Pending;
    let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
    assert_eq!(m.status, MemoryStatus::Pending, "procedural 恒留人审");
    let approved = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap();
    assert!(approved.is_empty(), "procedural 不自动批");
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 1, "豁免仍落 added 介入信号");
}

/// 矛盾预检 blocked 臂：同 scope 已有高相似 active 行（双胞胎正文）
/// → BM25 top-1 分数 ≥ conflict_floor → 留人审（高重叠区交人工裁决，
/// 防高置信投毒绕过矛盾面）。
#[tokio::test]
async fn add_reviewed_conflict_precheck_blocks_on_similar_active() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let twin = sem(
        None,
        "分布式锁必须使用红锁算法才能保证强一致性语义",
        "personal:hjx",
    );
    lt.add(twin).await.unwrap();
    let policy = AutoReviewPolicy {
        min_confidence: 0.8,
        conflict_floor: Some(1.0),
    };
    let mut nm = sem(
        None,
        "分布式锁必须使用红锁算法才能保证强一致性语义",
        "personal:hjx",
    );
    nm.confidence = 0.9;
    nm.status = MemoryStatus::Pending;
    lt.add_reviewed(nm, Some(&policy)).await.unwrap();
    let approved = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap();
    assert!(approved.is_empty(), "预检命中不自动批");
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 1, "预检命中落 added 留人审");
}

/// 矛盾预检 pass 臂：无相似 active 语料 → 预检不拦，照常自动批。
/// 同时锁自命中排除——新行经 add 已入索引，若不自排/不滤 active，
/// 自身 top-1 分数必超 floor，自动批永不触发。
#[tokio::test]
async fn add_reviewed_conflict_precheck_passes_when_no_similar_active() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let old = sem(None, "每周三下午固定参加团队站会同步进度", "personal:hjx");
    lt.add(old).await.unwrap();
    let policy = AutoReviewPolicy {
        min_confidence: 0.8,
        conflict_floor: Some(1.0),
    };
    let mut nm = sem(None, "量子退火处理器在低温环境运行纠错电路", "personal:hjx");
    nm.confidence = 0.9;
    nm.status = MemoryStatus::Pending;
    let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
    assert_eq!(m.status, MemoryStatus::Active, "无相似语料预检放行自动批");
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert!(added.is_empty());
}
