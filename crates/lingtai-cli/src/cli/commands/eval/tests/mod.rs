//! eval 测试面（批 14 T5 按关注点拆目录；原单文件 tests.rs 纯搬移，
//! 行字节恒等——各子模块 `use super::*` 取共享助手）。
use super::*;

use std::time::Duration;

use lingtai_search::timeannot::TranscriptRender;

use super::dataset::{LEX_TOPICS, PARA_TEMPLATES, split_sizes};
use super::pipeline::{parse_eval_ts, pipeline_turn_ts};
use super::qa::{QA_GEN_MAX_TOKENS, QA_SYSTEM_PROMPT, qa_gen_retry_note};
use super::warmup::{graph_edge_total, warmup_encode_summary_line, warmup_summary_line};

use crate::cli::args::EvalDatasetFormat;

mod encode_quality;
mod loader;
mod pipeline;
mod qa;
mod seeding;
mod serve_toml;
mod synth;
mod wire_e2e;

// ---- 共享助手（跨 ≥2 子模块消费：fixture 装载 / wiremock 假 serve 面） ----

/// 单元测试内定位真 CLI 二进制：`current_exe` 是测试壳
/// （target/{debug,release}/deps/lingtai-<hash>），真二进制在其上级
/// 目录（cargo 布局；`CARGO_BIN_EXE_*` 仅集成测试可见）。不存在 =
/// 以完整 `cargo test -p lingtai-cli` 跑（集成测试目标连带构建真二进制）。
fn cli_exe() -> std::path::PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let bin = exe
        .parent()
        .and_then(std::path::Path::parent)
        .expect("测试壳位于 deps/ 下两级")
        .join("lingtai");
    assert!(
        bin.exists(),
        "未找到真 CLI 二进制 {}（用完整 cargo test -p lingtai-cli 跑，勿 --bin 缩围）",
        bin.display()
    );
    bin
}

// ---- M28 Task 2：预热库复用 / warmup 收敛 / 并发播种（wiremock 假 serve） ----

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request as MockRequest, ResponseTemplate};

/// 唯一临时子目录（std::env::temp_dir() 下；Drop 清理——断言 panic
/// 同样不泄漏）。与 tempfile::tempdir 的差别：路径在 run 前不存在、
/// 由被测代码 create_dir_all（--data-dir「不存在先建」语义的测面）。
struct TempSubdir(std::path::PathBuf);

impl TempSubdir {
    fn new(tag: &str) -> Self {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "lingtai-eval-m28-{tag}-{}-{uniq}",
            std::process::id()
        )))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempSubdir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// body → 可区分 id（echo hash 锁：mock 按请求体回 id，ids[i] ↔
/// memories[i] 的归位由请求体内容证明——测①/④共用）。
fn echo_id(body: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut h);
    format!("id-{:016x}", h.finish())
}

/// 请求体 → body 字段（POST /api/memories 的 JSON）。
fn body_of(req: &MockRequest) -> String {
    req.body_json::<serde_json::Value>()
        .ok()
        .and_then(|v| v["body"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// MemoryDto 全字段 mock 形状（RestBackend::add/get/search 反序列化所需；
/// scope 取 team 槽——scope-prefix 探针不误报 FAIL）。
fn dto_json(id: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "episodic",
        "scope": "team:eng",
        "title": null,
        "body": "mock body",
        "confidence": 0.5,
        "status": "active",
        "tags": [],
        "sources": [],
        "modified_at": "2026-11-21T00:00:00Z"
    })
}

/// M35 --qa-context-date 的回溯通道 mock：GET /api/transcripts/{指针}
/// 回 exact + 给定 `at`（路径按 RestBackend 的段编码形态挂——`:` 等
/// 非保留字符必须百分号编码，编码即请求形状锁）。
async fn mount_transcript_at_for(server: &MockServer, pointer: &str, at: &str) {
    let mut enc = String::with_capacity(pointer.len());
    for b in pointer.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{enc}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "exact",
            "id": "01JDR",
            "owner": "default",
            "at": at,
            "content": "会话原文",
            "truncated": false
        })))
        .mount(server)
        .await;
}

/// 生成调用的 user prompt（chat_calls 的第偶数项——串行链每查询
/// gen→judge 交替）。
/// 已收请求里的 chat 调用（生成 + judge）。
pub(super) async fn chat_calls(server: &MockServer) -> Vec<MockRequest> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/chat/completions")
        .collect()
}
async fn gen_users(server: &MockServer) -> Vec<String> {
    chat_calls(server)
        .await
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 2 == 0)
        .map(|(_, r)| {
            r.body_json::<serde_json::Value>().unwrap()["messages"][1]["content"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// eval 全端点假 serve：POST add（echo id）+ PATCH + GET + search
/// （固定命中集）+ stats。stats 的 `memories.total` 是**状态读数** =
/// 初始存量（`memory_total`——空库守卫/库实况校验的测面）+ 本 serve
/// 已受理的 POST add 数——首跑播种后读数随库增长，复用跑读到与
/// seed-map 指纹一致的实况（静态读数会同时满足不了守卫要 0 与复用
/// 校验要 N）。graph 端点按用例另挂（测③/⑤）。
async fn mount_eval_surface(server: &MockServer, hits: Vec<serde_json::Value>, memory_total: u64) {
    let store = Arc::new(AtomicUsize::new(memory_total as usize));
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .respond_with({
            let store = Arc::clone(&store);
            move |req: &MockRequest| {
                store.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(dto_json(&echo_id(&body_of(req))))
            }
        })
        .mount(server)
        .await;
    Mock::given(method("PATCH"))
        .and(path_regex(r"^/api/memories/[^/]+$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "ok": true })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/memories/[^/]+$"))
        .respond_with(|_: &MockRequest| {
            ResponseTemplate::new(200).set_body_json(dto_json("mock-get"))
        })
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "hits": hits })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/stats"))
        .respond_with({
            let store = Arc::clone(&store);
            move |_: &MockRequest| {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "vectors": 0,
                    "memories": { "total": store.load(Ordering::SeqCst) }
                }))
            }
        })
        .mount(server)
        .await;
}

/// /api/graph 有状态 mock：请求计数 / `samples_per_round` = 轮次，
/// 每轮各样本响应的 edges 数组长度 = `edges_of(round)`。
async fn mount_graph_rounds<F>(server: &MockServer, samples_per_round: usize, edges_of: F)
where
    F: Fn(usize) -> usize + Send + Sync + 'static,
{
    let counter = Arc::new(AtomicUsize::new(0));
    let edges_of = Arc::new(edges_of);
    Mock::given(method("GET"))
        .and(path("/api/graph"))
        .respond_with(move |_: &MockRequest| {
            let round = counter.fetch_add(1, Ordering::SeqCst) / samples_per_round;
            let n = edges_of(round);
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "nodes": [],
                "edges": (0..n).map(|_| serde_json::json!({})).collect::<Vec<_>>()
            }))
        })
        .mount(server)
        .await;
}

/// 计数（method + path 精确匹配）。
fn count_requests(reqs: &[MockRequest], method_: &str, path_: &str) -> usize {
    reqs.iter()
        .filter(|r| r.method.as_str() == method_ && r.url.path() == path_)
        .count()
}

fn mock_backend(server: &MockServer) -> RestBackend {
    RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    }
}

/// n 条互异 body 的小数据集（gold 下标 [0,1] / [2]；hits 全量回时
/// recall@5 = 1.0 可精确断言）。
fn dataset_n(n: usize) -> Dataset {
    Dataset {
        turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
        memories: (0..n)
            .map(|i| MemSeed {
                type_: "episodic",
                title: None,
                body: format!(
                    "m28-body-{i:03}：唯一正文编号 {i:03}，echo id 与乱序归位锁的请求体证据。"
                ),
                tags: vec![],
            })
            .collect(),
        cases: vec![
            CaseSeed {
                query: "m28-body".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![0, 1],
                answer: None,
            },
            CaseSeed {
                query: "唯一正文编号".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![2],
                answer: None,
            },
        ],
    }
}
