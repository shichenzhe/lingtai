//! 评测库播种：并发 add 窗口、语料异质化、seed-map 复用指纹、
//! adopt 注入提示与统计/置信度回写。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use lingtai_mcp::{MemoryAddRequest, MemoryBackend, RestBackend};

use super::{Dataset, SCOPES, shallow_backend};

/// 播种/异质化并发窗口（串行 for-await 是 peer 会话三慢因之二；
/// 结果按请求序归位保 ids ↔ memories 映射，打分循环保持串行不动）。
pub(super) const EVAL_CONCURRENCY: usize = 8;

/// seed-map 文件名（--data-dir）：`<data_dir>/eval-seed-map.json`，
/// wire 形态见 [`SeedMap`]（语料数指纹 + 请求序 ids）。
const SEED_MAP_FILE: &str = "eval-seed-map.json";

/// 并发播种：`buffer_unordered(8)` 语义经 tokio JoinSet 落地
/// （窗口 [`EVAL_CONCURRENCY`]，仓库无 futures 直依赖）；每个任务带
/// 请求下标返回 `(i, id)`，**按请求序归位**——ids[i] ↔ dataset.memories[i]
/// 是 gold 打分的事实源，完成序乱序不得泄漏（测④锁）。失败 fail-fast：
/// 任一 add 失败即返回（JoinSet drop 时在飞任务全部中止，等价串行版的
/// 首错即止）。
pub(super) async fn seed_store(backend: &RestBackend, dataset: &Dataset) -> Result<Vec<String>> {
    let n = dataset.memories.len();
    let mut ids: Vec<String> = vec![String::new(); n];
    let mut set: tokio::task::JoinSet<anyhow::Result<(usize, String)>> =
        tokio::task::JoinSet::new();
    let mut spawned = 0usize;
    let mut joined = 0usize;
    while joined < n {
        while spawned < n && set.len() < EVAL_CONCURRENCY {
            let b = shallow_backend(backend);
            let m = &dataset.memories[spawned];
            let req = MemoryAddRequest {
                type_: m.type_.to_string(),
                body: m.body.clone(),
                title: m.title.clone(),
                scope: Some(SCOPES[spawned % SCOPES.len()].to_string()),
                tags: m.tags.clone(),
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                confidence: None,
                occurred_at: None,
            };
            let idx = spawned;
            set.spawn(async move {
                let dto = b.add(req).await.context("播种失败（POST /api/memories）")?;
                Ok((idx, dto.id))
            });
            spawned += 1;
        }
        let (idx, id) = set.join_next().await.expect("窗口循环保证在飞任务非空")??;
        ids[idx] = id;
        joined += 1;
    }
    Ok(ids)
}

/// 语料异质化（并发化，语义与原串行段一致）：按槽位 PATCH confidence
/// 0.4..0.9 + 每第 3 条 GET 刷 last_accessed_at；每条内部保持 PATCH → GET
/// 顺序（读时间戳晚于置信度落定）。无结果需归位，仅 fail-fast。
pub(super) async fn heterogenize_corpus(backend: &RestBackend, ids: &[String]) -> Result<()> {
    let n = ids.len();
    let mut set: tokio::task::JoinSet<anyhow::Result<()>> = tokio::task::JoinSet::new();
    let mut spawned = 0usize;
    let mut joined = 0usize;
    while joined < n {
        while spawned < n && set.len() < EVAL_CONCURRENCY {
            let b = shallow_backend(backend);
            let id = ids[spawned].clone();
            let confidence = 0.4 + (spawned % 6) as f64 * 0.1;
            let touch = spawned.is_multiple_of(3);
            set.spawn(async move {
                patch_confidence(&b, &id, confidence).await?;
                if touch {
                    b.get(&id)
                        .await
                        .with_context(|| format!("触发读取失败（id {id}）"))?;
                }
                Ok(())
            });
            spawned += 1;
        }
        set.join_next().await.expect("窗口循环保证在飞任务非空")??;
        joined += 1;
    }
    Ok(())
}

/// seed-map 路径：`<data_dir>/eval-seed-map.json`。
fn seed_map_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SEED_MAP_FILE)
}

/// seed-map wire 形态：`{"memories": <N>, "ids": [...]}`，
/// 取代初版裸 `Vec<String>`：`memories` = 建库数据集的语料数**指纹位**
/// （复用时与当前数据集比对，不符即拒——同长度异 seed 的错位打分防不了
/// 长度、指纹至少把「换数据集」类误用拦成显式报错）；`ids` = 播种请求序
/// （与 dataset.memories 下标一一对应）。
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct SeedMap {
    pub(super) memories: usize,
    pub(super) ids: Vec<String>,
}

/// 读 seed-map：存在、可解析且内部一致（ids.len() == memories）→ 复用
/// 判定通过（其余形态——不存在/坏 JSON/不一致——一律走播种路，由空库
/// 守卫拦截「库已非空」的残留场景）。
pub(super) fn load_seed_map(data_dir: &Path) -> Option<SeedMap> {
    let raw = std::fs::read_to_string(seed_map_path(data_dir)).ok()?;
    let map: SeedMap = serde_json::from_str(&raw).ok()?;
    (map.ids.len() == map.memories).then_some(map)
}

/// 写 seed-map（目录不存在先建——与 run() 的 create_dir_all 幂等一致）。
pub(super) fn save_seed_map(data_dir: &Path, ids: &[String]) -> Result<()> {
    let p = seed_map_path(data_dir);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建 seed-map 目录失败（{}）", parent.display()))?;
    }
    let map = SeedMap {
        memories: ids.len(),
        ids: ids.to_vec(),
    };
    let body = serde_json::to_string_pretty(&map).context("序列化 seed-map 失败")?;
    std::fs::write(&p, body).with_context(|| format!("写 seed-map 失败（{}）", p.display()))
}

/// `GET /api/stats` 的 memories 总数（空库守卫/库实况校验读数；无鉴权
/// 临时 serve 直读，fetch_vectors 同款直连形态。失败/无键 → None = 校验
/// 放行）。
pub(super) async fn memory_count(backend: &RestBackend) -> Option<u64> {
    let url = backend.base.join("/api/stats").ok()?;
    let resp = reqwest::get(url).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: serde_json::Value = resp.json().await.ok()?;
    v["memories"]["total"].as_u64()
}

/// `GET /api/stats` 的 transcripts 计数（pipeline 臂的空库守卫
/// 读数——memories.total 对段直写库恒 0，守卫若只看 memory 面即静默空转；
/// memory_count 同款尽力而为形态）。
pub(super) async fn transcript_count(backend: &RestBackend) -> Option<u64> {
    let url = backend.base.join("/api/stats").ok()?;
    let resp = reqwest::get(url).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: serde_json::Value = resp.json().await.ok()?;
    v["transcripts"].as_u64()
}

/// 复用路跳过 adopt 注入的 stderr 提示：格式经纯函数
/// 供测试锁（eprintln 走 libtest 捕获不可断）。
pub(super) fn adopt_skip_note(adopt: u32) -> String {
    format!("note: --adopt {adopt} skipped on prebuilt store (adoption needs fresh run)")
}

/// `--sow pipeline` 跳过 --adopt 的 stderr 提示：
/// 与复用库路不同因——adopt 是 memory 播种的 gold GET 访问历史注入面，
/// 段播种无 pending/gold-id 语义，**换 fresh run 同样无效**（复用库路的
/// "needs fresh run" 文案在本语境误导）；纯函数化供测试锁。
pub(super) fn adopt_pipeline_note(adopt: u32) -> String {
    format!("note: --adopt {adopt} skipped on --sow pipeline (adoption is memory-sow only)")
}

/// 记忆臂带 `--warmup-secs` 时的 stderr 提示：预热等待只对管线臂生效
/// （等的是 dream encode 累计扫描数）；纯函数化供测试锁。
pub(super) fn warmup_memory_note(secs: u64) -> String {
    format!(
        "note: --warmup-secs {secs} ignored on --sow memory (the encode warmup is pipeline-sow only)"
    )
}

/// `PATCH /api/memories/{id}`：仅改 confidence（语料异质化——标题/正文
/// 不动，不触发重嵌）。
pub(super) async fn patch_confidence(
    backend: &RestBackend,
    id: &str,
    confidence: f64,
) -> Result<()> {
    let url = backend
        .base
        .join(&format!("/api/memories/{id}"))
        .with_context(|| format!("join /api/memories/{id}"))?;
    let resp = lingtai_llm::http::lingtai_client()
        .build()
        .unwrap()
        .patch(url)
        .json(&serde_json::json!({ "confidence": confidence }))
        .send()
        .await
        .with_context(|| format!("PATCH /api/memories/{id}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("PATCH /api/memories/{id} failed: {status}: {body}");
    }
    Ok(())
}

/// `GET /api/stats` 的 vectors 计数（无鉴权临时 serve 直读；失败计 0）。
pub(super) async fn fetch_vectors(backend: &RestBackend) -> u64 {
    let Ok(url) = backend.base.join("/api/stats") else {
        return 0;
    };
    match reqwest::get(url).await {
        Ok(resp) if resp.status().is_success() => resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v["vectors"].as_u64())
            .unwrap_or(0),
        _ => 0,
    }
}

// ---- --sow pipeline：管线化播种（切段 → POST /api/transcripts） ----
