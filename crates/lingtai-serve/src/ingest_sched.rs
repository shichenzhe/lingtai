//! 增量采集调度器（spec 2026-11-23 §7）：定时扫描启用的各 Agent session
//! 存储，会话文件**静默后**（mtime 距今 > `quiet_secs` 且 (mtime,size) 与
//! 水位不同）采集入库——`Lingtai::capture_transcript_timed`（`at` 时间
//! 保真）进程内直连，与 CLI `lingtai ingest` / Claude Code session-end
//! hook 同键幂等收敛（(owner, machine, session_id) upsert，exact 替换无
//! 版本污染）。
//!
//! 水位（实现裁定，spec §7 机制不变、载体复用）：`dream_state` kv——该表
//! 本就是通用键值水位表，键前缀 `ingest:` 命名空间隔离（`ingest:<agent>:
//! <file_abs_path>` → `"<mtime_secs>:<size>"`），免新表免迁移。
//!
//! 稳态安静（dream 同口径）：全零轮（无导入无跳过）不落 events；有动作轮
//! 落 `kind="ingest.scan"`（payload：agent/scanned/imported/skipped 分类
//! 计数）。单文件失败 warn + 计 skipped，**不推进水位**（下轮重试同文件）。
//!
//! owner 口径（M18）：serve 自采无请求身份，恒 `"default"`（与无鉴权
//! capture 同源语义）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lingtai_core::model::{NewEvent, NewTranscript};
use lingtai_ingest::adapter::{AgentAdapter, Role, registry};
use lingtai_ingest::extract::{Redactor, machine_name, segment_session};

use crate::{AppState, ServeConfig};

/// M82 R-M82-5：core ChatClient 的描述器包装（孤儿规则——trait 在
/// lingtai-ingest、ChatClient 在 lingtai-core，serve 消费侧直 impl 不
/// 合法，newtype 一层桥接；与 CLI 侧各 impl 本地类型合法不冲突；
/// ingest 仍零 core 依赖）。
struct VisionChatClient(lingtai_core::llm::ChatClient);

#[async_trait::async_trait]
impl lingtai_ingest::vision::ImageDescriber for VisionChatClient {
    async fn describe(&self, image_b64: &str, mime: &str) -> anyhow::Result<String> {
        self.0
            .complete_image(
                "你是图片描述器。用一到两句中文客观描述图片内容（含图中可见文字的转写），不要猜测图中没有的信息。",
                "描述这张图片。",
                image_b64,
                mime,
                512,
            )
            .await
    }
}

/// M82：serve 侧 docs 图片描述注入（[`spawn_with_roots`] 参数形态）。
/// `cfg` = `[llm.vision]`（`ChatCfg`）；`cache_dir` = 描述缓存目录
/// （生产 = `<data_dir>/imgcache`，R-M82-4 原图 sha256 键；测试注入
/// tempdir 防真实家目录串扰）。None = 未配置 = 直通零漂移。
pub struct DocsVisionCfg {
    pub cfg: lingtai_core::llm::ChatCfg,
    pub cache_dir: PathBuf,
}

/// 启动增量采集循环（run() 挂点；返回句柄便于测试 abort）。`agents` 空 =
/// 不 spawn（控制意图明确，单次 info 后返回——同 dream `schedule_secs=0`
/// 语义）；非 0 值钳 ≥1；首个 tick 立即（interval 语义）。
pub fn spawn_ingest_scheduler(state: AppState, cfg: &ServeConfig) -> tokio::task::JoinHandle<()> {
    // M75 R-M75-2：[ingest.roots] 配置通道——键存在即完全取代该 agent 的
    // default_roots（空数组 = 显式不扫）；缺键 = 默认根原行为（零漂移）。
    // M82 R-M82-8/9：[llm.vision] → docs 图片描述注入（缺省 None = 图片
    // 行原样保留，零漂移）；缓存挂 <data_dir>/imgcache。
    let vision = cfg.llm.vision.as_ref().map(|vc| DocsVisionCfg {
        cfg: vc.clone(),
        cache_dir: std::path::Path::new(&cfg.storage.data_dir).join("imgcache"),
    });
    spawn_with_roots(
        state,
        &cfg.ingest,
        crate::ingest_cfg_roots(&cfg.ingest),
        vision,
    )
}

/// [`spawn_ingest_scheduler`] 的 root 注入形态（集成测试面：tests/ 在
/// crate 外）：`roots` 键 = agent 名，值 = 覆盖默认根的扫描目录清单
/// （空 map / 缺键 → 该 agent 的 adapter 默认根中存在者）。`vision`：
/// M82 docs 图片描述注入（[`DocsVisionCfg`]；None = 直通零漂移——
/// 既有调用面语义不变）。
pub fn spawn_with_roots(
    state: AppState,
    cfg: &crate::IngestCfg,
    roots: HashMap<String, Vec<PathBuf>>,
    vision: Option<DocsVisionCfg>,
) -> tokio::task::JoinHandle<()> {
    if cfg.agents.is_empty() {
        return tokio::spawn(async {
            tracing::info!("ingest 调度关闭：agents 为空（不进入循环；配置后重启生效）");
        });
    }
    let interval = cfg.interval_secs.max(1);
    let quiet = Duration::from_secs(cfg.quiet_secs);
    let agents = cfg.agents.clone();
    let roots = Arc::new(roots);
    let state = Arc::new(state);
    // M82：docs 图片描述器（R-M82-8/9）——进程内建一次；配置无效
    // （base_url 不可解析等）warn + None 跳过，不阻断调度（降级铁则
    // 同 LlmCfg 段缺失）。仅 docs agent 消费（tick 内门控）。
    let docs_vision = vision.and_then(|v| match lingtai_core::llm::ChatClient::new(&v.cfg) {
        Ok(c) => Some((
            VisionChatClient(c),
            lingtai_ingest::vision::ImgDescCache::new(v.cache_dir),
        )),
        Err(e) => {
            tracing::warn!(error = %e, "llm.vision 配置无效，docs 图片识别跳过");
            None
        }
    });
    tokio::spawn(async move {
        tracing::info!(
            interval_secs = interval,
            ?agents,
            "ingest scheduler started"
        );
        let mut ticker = tokio::time::interval(Duration::from_secs(interval));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(e) = tick(&state, &agents, &roots, quiet, &docs_vision).await {
                tracing::warn!(error = %e, "ingest: 本轮失败（水位不动，下轮重试）");
            }
        }
    })
}

/// 单轮扫描：逐 agent 发现 → 水位/静默判定 → 解析（docs agent 先过
/// 图片描述，M82）→ 脱敏切段 → 落库 → 推水位；轮末有动作才落
/// ingest.scan 事件。
async fn tick(
    state: &Arc<AppState>,
    agents: &[String],
    roots: &HashMap<String, Vec<PathBuf>>,
    quiet: Duration,
    docs_vision: &Option<(VisionChatClient, lingtai_ingest::vision::ImgDescCache)>,
) -> anyhow::Result<()> {
    let lt = &state.lt;
    let machine = machine_name();
    let mut scanned = 0usize;
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut imported_segments = 0usize;
    for name in agents {
        let ad: Arc<dyn AgentAdapter> = match registry(name) {
            Ok(ad) => ad,
            Err(e) => {
                tracing::warn!(agent = %name, error = %e, "ingest: agent 解析失败跳过");
                continue;
            }
        };
        let scan_roots: Vec<PathBuf> = roots.get(name.as_str()).cloned().unwrap_or_else(|| {
            ad.default_roots()
                .into_iter()
                .filter(|r| r.is_dir())
                .collect()
        });
        for root in &scan_roots {
            let files = match ad.list_sessions(root, None) {
                Ok(f) => f,
                Err(e) => {
                    tracing::warn!(agent = %name, root = %root.display(), error = %e, "ingest: 扫描失败跳过该 root");
                    continue;
                }
            };
            for f in files {
                scanned += 1;
                let key = format!("ingest:{}:{}", ad.agent(), f.path.display());
                let stamp = format!("{}:{}", f.mtime_secs, f.size);
                let watermark = lt.store.get_dream_state(&key).await?;
                if watermark.as_deref() == Some(stamp.as_str()) {
                    continue; // 已采且未变
                }
                // 静默判定：mtime 距今不足 quiet → 会话可能仍在写，下轮再看
                let age = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
                    .saturating_sub(f.mtime_secs);
                if Duration::from_secs(age) < quiet {
                    skipped += 1;
                    continue;
                }
                // 解析 → 脱敏 → 切段 → 落库；任一失败不推水位（下轮重试）
                let mut raws = match ad.parse(&f) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!(file = %f.path.display(), error = %e, "ingest: 解析失败（不推水位）");
                        skipped += 1;
                        continue;
                    }
                };
                // M82 R-M82-9：仅 docs agent 做内嵌图片描述（其他 agent
                // 的 `![]()` 文本原样直通，零漂移）；parse 后、脱敏切段
                // 前——描述文本与原文走同一条后续链。全链 fail-open
                // （R-M82-6，vision 模块内）：失败保留原行不阻断摄取。
                if ad.agent() == "docs" {
                    if let Some((vc, cache)) = docs_vision {
                        for raw in &mut raws {
                            for (_, text, _) in &mut raw.messages {
                                let (t2, _ok, _fail) = lingtai_ingest::vision::describe_md_images(
                                    text,
                                    f.path.parent().unwrap_or(std::path::Path::new(".")),
                                    Some(vc),
                                    Some(cache),
                                )
                                .await;
                                *text = t2;
                            }
                        }
                    }
                }
                let mut redactor = Redactor::new();
                let mut ok = true;
                for raw in raws {
                    let msgs = raw
                        .messages
                        .into_iter()
                        .filter_map(|(role, text, ts_raw)| {
                            let user = matches!(role, Role::User);
                            let ts = chrono::DateTime::parse_from_rfc3339(&ts_raw)
                                .ok()?
                                .with_timezone(&chrono::Utc);
                            Some((user, ts_raw, ts, text))
                        })
                        .map(|(user, ts_raw, ts, text)| lingtai_ingest::extract::RawMsg {
                            user,
                            ts_raw,
                            ts,
                            text: redactor.scrub(&text),
                        })
                        .collect::<Vec<_>>();
                    let segs = segment_session(
                        ad.agent(),
                        &raw.project,
                        &raw.session_key,
                        msgs,
                        &mut lingtai_ingest::extract::IngestStats::default(),
                    );
                    for seg in segs {
                        let nt = NewTranscript {
                            owner: "default".into(),
                            machine: machine.clone(),
                            project: seg.project.clone(),
                            session_id: seg.session_id.clone(),
                            agent: seg.agent.clone(),
                            content: seg.content.clone(),
                            untrusted: false,
                        };
                        match lt.capture_transcript_timed(&nt, Some(&seg.at)).await {
                            Ok(_) => {
                                imported_segments += 1;
                                imported += 1;
                            }
                            Err(e) => {
                                tracing::warn!(session = %seg.session_id, error = %e, "ingest: 落库失败（不推水位）");
                                ok = false;
                            }
                        }
                    }
                }
                if ok {
                    lt.store.set_dream_state(&key, &stamp).await?;
                }
            }
        }
    }
    // 稳态安静判据 = **无动作**（imported/skipped 皆零）：水位命中的文件
    // 只进 scanned 观测数字、不算动作——否则每轮都落事件，违反安静铁则
    if imported == 0 && skipped == 0 {
        return Ok(());
    }
    let payload = serde_json::json!({
        "agents": agents,
        "scanned": scanned,
        "imported": imported,
        "imported_segments": imported_segments,
        "skipped": skipped,
    });
    lt.store
        .append_event(&NewEvent {
            kind: "ingest.scan".into(),
            actor: "ingest".into(),
            payload,
        })
        .await?;
    tracing::info!(scanned, imported, skipped, "ingest scan");
    Ok(())
}
