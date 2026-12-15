//! M82：serve `ingest_sched` vision 接线集成测试（spec
//! docs/archive/specs/2026-11-28-lingtai-m82-llm-model-split-design.md §3.2）。
//!
//! docs agent 经 `[ingest.roots]` 增量调度摄取时，md 内嵌本地图片引用
//! 经 mock vision 端点描述后落库（transcripts 原文含占位行、不含原引用，
//! 缓存 `<data_dir>/imgcache` 落盘）；vision 未配（对照组）与非 docs
//! agent（R-M82-9 门控）原引用直通零漂移。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::AppState;
use lingtai_server::IngestCfg;
use lingtai_server::ingest_sched::{DocsVisionCfg, spawn_with_roots};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// mtime 设到过去（touch -t；不引 filetime 依赖——同 ingest_sched 测试）。
fn age_file(path: &std::path::Path) {
    let _ = std::process::Command::new("touch")
        .arg("-t")
        .arg("202011231200")
        .arg(path)
        .status();
}

fn test_state(dir: &std::path::Path) -> AppState {
    let lt = Arc::new(Lingtai::open_with_dims(dir, 2).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    AppState {
        system_config: Default::default(),
        lt,
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        governance: lingtai_server::governance::GovernanceGate::default(),
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

/// 1×1 红 PNG（最小合法图——长边 1 ≤ 1568 原样透传，mime image/png；
/// 与 CLI 侧 ingest 测试同款字面量）。
const RED_PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0, 3, 1,
    1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// docs fixture：tempdir/mydocs/doc.md（内嵌 ![p](pic.png)）+ 同目录
/// pic.png。返回 (tempdir, mydocs 路径)。
fn docs_fixture(md_text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let mydocs = dir.path().join("mydocs");
    std::fs::create_dir_all(&mydocs).unwrap();
    std::fs::write(mydocs.join("doc.md"), md_text).unwrap();
    std::fs::write(mydocs.join("pic.png"), RED_PNG_1X1).unwrap();
    age_file(&mydocs.join("doc.md"));
    (dir, mydocs)
}

/// vision mock 端点（固定描述「一个红色方块」；`hits` = 期望调用数——
/// 0 即直通用例的零命中钉子）。
async fn vision_mock(hits: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "一个红色方块"}}]
        })))
        .expect(hits)
        .mount(&server)
        .await;
    server
}

fn docs_cfg() -> IngestCfg {
    IngestCfg {
        agents: vec!["docs".into()],
        interval_secs: 1,
        quiet_secs: 0,
        roots: Default::default(),
    }
}

/// owner 最近 transcripts 的 `(session_id, content)` 对（L0 输入窗口
/// 契约已随批 H 退役——列表摘要定位 + `get_transcript` 下钻取全文）。
async fn doc_rows(st: &AppState) -> Vec<(String, String)> {
    use lingtai_store::backend::TranscriptFilter;
    let f = TranscriptFilter {
        owner: Some("default".into()),
        ..Default::default()
    };
    let listed = st.lt.store.list_transcripts(&f, 10, 0).await.unwrap();
    let mut out = Vec::with_capacity(listed.len());
    for t in listed {
        let full = st.lt.store.get_transcript(&t.id).await.unwrap();
        out.push((t.session_id, full.map(|r| r.content).unwrap_or_default()));
    }
    out
}

/// M82：docs 增量调度 + vision 已配——md 内嵌图片经 mock 端点描述后
/// 落库：transcripts 原文含占位行（M70 先例格式）不含原引用；vision
/// 请求为多模态 data URL；缓存目录落 sha256 键描述文件。
#[tokio::test]
async fn ingest_sched_describes_docs_images_when_vision_configured() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let (_root, mydocs) = docs_fixture("文档开头\n\n![p](pic.png)\n\n文档结尾");

    let vision = vision_mock(1).await;
    let cache = tempfile::tempdir().unwrap();
    let mut roots = HashMap::new();
    roots.insert("docs".to_string(), vec![mydocs.clone()]);
    let h = spawn_with_roots(
        st.clone(),
        &docs_cfg(),
        roots,
        Some(DocsVisionCfg {
            cfg: lingtai_llm::ChatCfg {
                base_url: vision.uri(),
                model: "test-vlm".to_string(),
                ..Default::default()
            },
            cache_dir: cache.path().to_path_buf(),
            raw_dir: cache.path().join("raw"),
        }),
    );
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    let rows = doc_rows(&st).await;
    let hit = rows
        .iter()
        .find(|(sid, _)| sid == "mydocs/doc-w001")
        .expect("段 mydocs/doc-w001 应已入库");
    let content = &hit.1;
    assert!(
        content.contains("[图片 alt=\"p\" path=\"pic.png\" sha256=\""),
        "占位行应在：{content}"
    );
    assert!(content.contains("] 一个红色方块"), "描述拼接：{content}");
    assert!(
        !content.contains("![p](pic.png)"),
        "原引用应被替换：{content}"
    );
    // vision 请求形状：恰一次、多模态 data URL（1×1 原图 png 透传）
    vision.verify().await;
    let vreqs = vision.received_requests().await.unwrap();
    assert_eq!(vreqs.len(), 1, "describer 恰一次（轮内缓存/水位去重）");
    let vbody: serde_json::Value = serde_json::from_slice(&vreqs[0].body).unwrap();
    let url = vbody["messages"][1]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap();
    assert!(url.starts_with("data:image/png;base64,"), "{url}");
    // R-M82-4：缓存目录落 sha256 键 .txt（内容 = 描述文本）
    let cached: Vec<_> = std::fs::read_dir(cache.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("txt"))
        .collect();
    assert_eq!(cached.len(), 1, "恰一个缓存条目");
    let desc = std::fs::read_to_string(cached[0].path()).unwrap();
    assert_eq!(desc, "一个红色方块");
}

/// M82 零漂移对照组：vision 未配（None）——原引用逐字直通落库，无占位行。
#[tokio::test]
async fn ingest_sched_keeps_docs_refs_verbatim_when_vision_not_configured() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let (_root, mydocs) = docs_fixture("文档开头\n\n![p](pic.png)\n\n文档结尾");

    let mut roots = HashMap::new();
    roots.insert("docs".to_string(), vec![mydocs.clone()]);
    let h = spawn_with_roots(st.clone(), &docs_cfg(), roots, None);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    let rows = doc_rows(&st).await;
    let hit = rows
        .iter()
        .find(|(sid, _)| sid == "mydocs/doc-w001")
        .expect("段 mydocs/doc-w001 应已入库");
    let content = &hit.1;
    assert!(
        content.contains("![p](pic.png)"),
        "原引用逐字直通：{content}"
    );
    assert!(
        !content.contains("[图片 alt="),
        "未配 vision 不得产占位行：{content}"
    );
}

/// M82 R-M82-9（T5 审查跟进项）：非 docs agent + vision 已配——消息内
/// `![]()` 引用原样落库，vision mock 零命中（expect(0) 钉死：门若失守
/// 即便 fail-open 也已被 mock 计数逮住；图文件在场保证失守时必真调）。
#[tokio::test]
async fn ingest_sched_non_docs_agent_passes_refs_through_with_vision_configured() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("s3.jsonl"),
        r#"{"type":"user","timestamp":"2026-11-15T02:10:05.100Z","message":{"role":"user","content":"看这张 ![shot](pic.png) 图"}}
"#,
    )
    .unwrap();
    std::fs::write(root.path().join("pic.png"), RED_PNG_1X1).unwrap();
    age_file(&root.path().join("s3.jsonl"));

    let vision = vision_mock(0).await;
    let cache = tempfile::tempdir().unwrap();
    let mut roots = HashMap::new();
    roots.insert("claude-code".to_string(), vec![root.path().to_path_buf()]);
    let cfg = IngestCfg {
        agents: vec!["claude-code".into()],
        interval_secs: 1,
        quiet_secs: 0,
        roots: Default::default(),
    };
    let h = spawn_with_roots(
        st.clone(),
        &cfg,
        roots,
        Some(DocsVisionCfg {
            cfg: lingtai_llm::ChatCfg {
                base_url: vision.uri(),
                model: "test-vlm".to_string(),
                ..Default::default()
            },
            cache_dir: cache.path().to_path_buf(),
            raw_dir: cache.path().join("raw"),
        }),
    );
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    let rows = doc_rows(&st).await;
    let hit = rows
        .iter()
        .find(|(sid, _)| sid == "s3-w001")
        .expect("段 s3-w001 应已入库");
    let content = &hit.1;
    assert!(
        content.contains("![shot](pic.png)"),
        "非 docs agent 原样落库：{content}"
    );
    assert!(!content.contains("[图片 alt="), "不得产占位行：{content}");
    vision.verify().await;
}

/// M102 R4-D2：session JSONL 占位行回填——claude-code agent + vision
/// 已配：占位行（M70 形态）经 mock 端点描述后**行内追加**（锚不变）落
/// 库；原料落 `<raw_dir>/<sha256>.bin`；脱敏链照常（描述文本与原文同
/// 走 scrub）；describer 恰一次（缓存命中）。
#[tokio::test]
async fn ingest_sched_backfills_session_image_placeholders() {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    // claude-code fixture：JSONL 一行 user 消息带 image part（1×1 红 PNG）
    let root = tempfile::tempdir().unwrap();
    let proj = root.path().join("proj-sess");
    std::fs::create_dir_all(&proj).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(RED_PNG_1X1);
    let sha = format!("{:x}", Sha256::digest(RED_PNG_1X1));
    let jsonl = format!(
        r#"{{"type":"user","timestamp":"2026-12-06T01:00:00.000Z","message":{{"role":"user","content":[{{"type":"text","text":"看这张截图"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{b64}"}}}}]}}}}"#
    );
    let p = proj.join("sess-bf.jsonl");
    std::fs::write(&p, jsonl).unwrap();
    age_file(&p);

    let vision = vision_mock(1).await;
    let cache = tempfile::tempdir().unwrap();
    let mut roots = HashMap::new();
    roots.insert("claude-code".to_string(), vec![root.path().to_path_buf()]);
    let cfg = IngestCfg {
        agents: vec!["claude-code".into()],
        interval_secs: 1,
        quiet_secs: 0,
        roots: Default::default(),
    };
    let raw_dir = cache.path().join("raw");
    let h = spawn_with_roots(
        st.clone(),
        &cfg,
        roots,
        Some(DocsVisionCfg {
            cfg: lingtai_llm::ChatCfg {
                base_url: vision.uri(),
                model: "test-vlm".to_string(),
                ..Default::default()
            },
            cache_dir: cache.path().to_path_buf(),
            raw_dir: raw_dir.clone(),
        }),
    );
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    let rows = doc_rows(&st).await;
    let hit = rows
        .iter()
        .find(|(sid, _)| sid.starts_with("sess-bf"))
        .expect("sess-bf 段应已入库");
    let content = &hit.1;
    let ph = format!(
        "[图片 sha256={sha} mime=image/png bytes={}]",
        RED_PNG_1X1.len()
    );
    assert!(
        content.contains(&format!("{ph} 一个红色方块")),
        "描述行内追加且锚不变：{content}"
    );
    // 原料已落盘（raw_dir/<sha>.bin）
    assert!(
        raw_dir.join(format!("{sha}.bin")).exists(),
        "原料应落盘 {:?}",
        raw_dir
    );
    // 缓存描述文件已落（imgcache/<sha>.txt）
    assert!(cache.path().join(format!("{sha}.txt")).exists());
    vision.verify().await;
}
