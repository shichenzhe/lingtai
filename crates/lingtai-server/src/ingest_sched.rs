//! 增量采集调度器（spec 2026-11-23 §7）：定时扫描启用的各 Agent session
//! 存储，会话文件**静默后**（mtime 距今 > `quiet_secs` 且 (mtime,size) 与
//! 水位不同）采集入库——`Lingtai::capture_transcript_timed`（`at` 时间
//! 保真）进程内直连，与 CLI `lingtai session ingest` 同键幂等收敛
//! （(owner, machine, session_id) upsert，exact 替换无版本污染）。
//! Claude Code session-end hook 也不在此列：它只登记，由脱离 hook 的后台
//! 进程（`lingtai session flush --drain`）经同一条适配器路径投递——与本
//! 路径同键（`<文件名去扩展名>-wNNN`），幂等收敛。
//!
//! 水位（实现裁定，spec §7 机制不变、载体复用）：`dream_state` kv——该表
//! 本就是通用键值水位表，键前缀 `ingest:` 命名空间隔离（`ingest:<agent>:
//! <file_abs_path>` → `"<mtime_secs>:<size>"`），免新表免迁移。
//!
//! 稳态安静（dream 同口径）：全零轮（无导入无跳过）不落 events；有动作轮
//! 落 `kind="ingest.scan"`（payload：agent/scanned/imported/skipped 分类
//! 计数）。单文件失败 warn + 计 skipped，**不推进水位**（下轮重试同文件）。
//!
//! owner 口径：serve 自采无请求身份，恒 `"default"`（与无鉴权
//! capture 同源语义）。
//!
//! docs 源文件孤儿清理——`[ingest.roots]`
//! 增量调度只扫现存文件，源文件删除后 transcripts 行与水位键永留成
//! 孤儿。调度轮尾段做「docs 水位键集 vs 本轮扫描集」diff：消失文件的
//! transcripts 行 tombstone 化（复用 retention 零件——content 清空 + purged_at
//! 落时刻、行与元数据留驻）并抹水位键；**派生记忆不动**（源文件可放
//! 回，重摄取同键 upsert 恢复；软失效记忆语义过重且与 retention「被引用豁
//! 免」哲学相悖）。水位值因此 additive 扩存会话清单（仅 docs agent——
//! abs path → session_id 映射不可逆：PDF 块数与 root 前缀知识在文件
//! 删除后不可重建），v1 旧水位无清单容缺跳过。CLI 一次性
//! `ingest docs` 无增量语义不做清理，仅 serve 调度面。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lingtai_ingest::adapter::{AgentAdapter, Role, registry};
use lingtai_ingest::extract::{Redactor, machine_name, segment_session};
use lingtai_types::model::{NewEvent, NewTranscript};

use crate::sched;
use crate::{AppState, ServeConfig};

/// core ChatClient 的描述器包装（孤儿规则——trait 在
/// lingtai-ingest、ChatClient 在 lingtai-llm，serve 消费侧直 impl 不
/// 合法，newtype 一层桥接；与 CLI 侧各 impl 本地类型合法不冲突；
/// ingest 仍零 core 依赖）。
struct VisionChatClient(lingtai_llm::ChatClient);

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

/// serve 侧图片描述注入（[`spawn_with_roots`] 参数形态——docs 内嵌 md
/// 图（M93）与 session JSONL 占位行（M102）两面共用）。`cfg` =
/// `[llm.vision]`（`ChatCfg`）；`cache_dir` = 描述缓存目录（生产 =
/// `<data_dir>/imgcache`，原图 sha256 键）；`raw_dir` = session 图像
/// 原料落盘目录（M102，生产 = `<data_dir>/imgraw`）。测试注入
/// tempdir 防真实家目录串扰。None = 未配置 = 两面直通零漂移。
pub struct DocsVisionCfg {
    pub cfg: lingtai_llm::ChatCfg,
    pub cache_dir: PathBuf,
    /// session 图像原料缓存（M102 R4-D2；`[llm.vision]` 同键同控——
    /// 落盘与描述解耦：描述可后补，原料先存）。
    pub raw_dir: PathBuf,
}

/// vision 客户端共享槽（spawn 建槽；模型接入设置保存后热刷新重建——
/// tick 轮首瞬像，进行中的轮持旧值跑完）。槽内 None = 未配置/无效。
pub type VisionSlot = Arc<std::sync::RwLock<Option<lingtai_llm::ChatClient>>>;

/// 按生效 `[llm.vision]` 建客户端（spawn 与热刷新共用单源）：配置无效
/// 单次 warn + None 跳过，不阻断调度（降级铁则同段缺失）。
pub(crate) fn build_vision_client(cfg: &lingtai_llm::ChatCfg) -> Option<lingtai_llm::ChatClient> {
    match lingtai_llm::ChatClient::new(cfg) {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::warn!(error = %e, "llm.vision 配置无效，图片识别跳过");
            None
        }
    }
}

/// 建槽（初值 = 按配置建客户端）。
pub fn vision_slot_of(cfg: Option<&lingtai_llm::ChatCfg>) -> VisionSlot {
    Arc::new(std::sync::RwLock::new(cfg.and_then(build_vision_client)))
}

/// 启动增量采集循环（run() 挂点；返回句柄便于测试 abort）。`agents` 空 =
/// 不 spawn（控制意图明确，单次 info 后返回——同 dream `schedule_secs=0`
/// 语义）；非 0 值钳 ≥1；首个 tick 立即（interval 语义）。
pub fn spawn_ingest_scheduler(state: AppState, cfg: &ServeConfig) -> tokio::task::JoinHandle<()> {
    spawn_ingest_scheduler_with_slot(state, cfg, vision_slot_of(cfg.llm.vision.as_ref()))
}

/// [`spawn_ingest_scheduler`] 的槽注入形态（serve 组合根用：槽句柄
/// 同时收集进模型接入热刷新面）。
pub fn spawn_ingest_scheduler_with_slot(
    state: AppState,
    cfg: &ServeConfig,
    vision: VisionSlot,
) -> tokio::task::JoinHandle<()> {
    // [ingest.roots] 配置通道——键存在即完全取代该 agent 的
    // default_roots（空数组 = 显式不扫）；缺键 = 默认根原行为（零漂移）。
    // [llm.vision] → 图片描述注入两面共用（docs 内嵌 md 图 M93 +
    // session JSONL 占位行 M102；缺省 None = 占位/引用行原样保留，
    // 零漂移）；描述缓存挂 <data_dir>/imgcache，原料挂 <data_dir>/imgraw。
    // 客户端在共享槽（热刷新面持有同一句柄）——cfg 只派生目录。
    let dirs = cfg.llm.vision.as_ref().map(|vc| DocsVisionCfg {
        cfg: vc.clone(),
        cache_dir: std::path::Path::new(&cfg.storage.data_dir).join("imgcache"),
        raw_dir: std::path::Path::new(&cfg.storage.data_dir).join("imgraw"),
    });
    spawn_with_roots_and_slot(
        state,
        &cfg.ingest,
        crate::ingest_cfg_roots(&cfg.ingest),
        dirs,
        vision,
    )
}

/// ingest 循环轮状态（原 spawn 体内捕获面 → 骨架轮参数）；单轮体复用
/// 既有 `tick`（签名零改——`tick_once` 测试直调面不动）。
struct IngestLoop {
    state: Arc<AppState>,
    agents: Vec<String>,
    roots: Arc<HashMap<String, Vec<PathBuf>>>,
    quiet: Duration,
    vision: VisionSlot,
    /// 描述缓存（目录不随模型接入设置变动——构造一次全程复用）。
    img_cache: lingtai_ingest::vision::ImgDescCache,
    /// 本轮 vision 瞬像（tick 闭包轮首覆写——future 借轮状态字段而非
    /// 闭包局部，生命周期同轮状态）。
    docs_vision: Option<(VisionChatClient, lingtai_ingest::vision::ImgDescCache)>,
    /// session 图像原料落盘目录（M102；`<data_dir>/imgraw`——DocsVisionCfg.raw_dir 透传）。
    imgraw_dir: PathBuf,
}

/// 轮首槽瞬像：`(VisionChatClient, ImgDescCache)`——`tick` 签名不动
///（`tick_once` 直调面零改）；ImgDescCache 是纯目录包装，clone 便宜。
fn vision_now(
    slot: &VisionSlot,
    cache: &lingtai_ingest::vision::ImgDescCache,
) -> Option<(VisionChatClient, lingtai_ingest::vision::ImgDescCache)> {
    slot.read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .map(VisionChatClient)
        .map(|c| (c, lingtai_ingest::vision::ImgDescCache::clone(cache)))
}

/// [`spawn_ingest_scheduler`] 的 root 注入形态（集成测试面：tests/ 在
/// crate 外）：`roots` 键 = agent 名，值 = 覆盖默认根的扫描目录清单
/// （空 map / 缺键 → 该 agent 的 adapter 默认根中存在者）。`vision`：
/// docs 图片描述注入（[`DocsVisionCfg`]；None = 直通零漂移——
/// 既有调用面语义不变）。
pub fn spawn_with_roots(
    state: AppState,
    cfg: &crate::IngestCfg,
    roots: HashMap<String, Vec<PathBuf>>,
    vision: Option<DocsVisionCfg>,
) -> tokio::task::JoinHandle<()> {
    let slot = vision_slot_of(vision.as_ref().map(|v| &v.cfg));
    spawn_with_roots_and_slot(state, cfg, roots, vision, slot)
}

/// [`spawn_with_roots`] 的槽注入形态（serve 组合根与
/// [`spawn_ingest_scheduler_with_slot`] 转发用）。
pub fn spawn_with_roots_and_slot(
    state: AppState,
    cfg: &crate::IngestCfg,
    roots: HashMap<String, Vec<PathBuf>>,
    vision: Option<DocsVisionCfg>,
    vision_slot: VisionSlot,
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
    // 图片描述器（docs md 内嵌图 + session 占位行两面共用）——客户端
    // 在共享槽（槽初值已按配置建；配置无效的 warn 在建槽单源）；缓存
    // 目录构造一次。tick 内 per-agent 门控。
    let imgraw_dir = vision
        .as_ref()
        .map(|v| v.raw_dir.clone())
        .unwrap_or_else(|| PathBuf::from("/nonexistent-lt-imgraw"));
    let img_cache = lingtai_ingest::vision::ImgDescCache::new(
        vision
            .map(|v| v.cache_dir)
            .unwrap_or_else(|| PathBuf::from("/nonexistent-lt-imgcache")),
    );
    sched::spawn_tick_loop(
        "ingest",
        interval,
        "ingest: 本轮失败（水位不动，下轮重试）",
        move || {
            tracing::info!(
                interval_secs = interval,
                ?agents,
                "ingest scheduler started"
            );
            Some(IngestLoop {
                state,
                agents,
                roots,
                quiet,
                vision: vision_slot,
                img_cache,
                docs_vision: None,
                imgraw_dir,
            })
        },
        |st: &mut IngestLoop, _first: bool| {
            // 轮首槽瞬像（热刷新换客户端不打断进行中的轮）——写入轮
            // 状态字段再借（future 生命周期同轮状态）
            st.docs_vision = vision_now(&st.vision, &st.img_cache);
            sched::boxed(tick(
                &st.state,
                &st.agents,
                &st.roots,
                st.quiet,
                &st.docs_vision,
                &st.imgraw_dir,
            ))
        },
    )
}

/// [`tick`] 的单轮直调面（集成测试用——多阶段场景〔摄取 → 删源
/// → 再轮 → 放回〕须逐轮精确控制轮次边界，spawn + sleep 形态不可判轮）。
/// docs 图片描述不注入（vision 与孤儿清理面正交——清理只看扫描集与
/// 水位键，不触消息文本）。
pub async fn tick_once(
    state: &AppState,
    agents: &[String],
    roots: &HashMap<String, Vec<PathBuf>>,
    quiet: Duration,
) -> anyhow::Result<()> {
    tick(
        state,
        agents,
        roots,
        quiet,
        &None,
        std::path::Path::new("/nonexistent-lt-imgraw"),
    )
    .await
}

/// 单轮扫描：逐 agent 发现 → 水位/静默判定 → 解析（docs agent 先过
/// 图片描述）→ 脱敏切段 → 落库 → 推水位；轮末有动作才落
/// ingest.scan 事件。
async fn tick(
    state: &AppState,
    agents: &[String],
    roots: &HashMap<String, Vec<PathBuf>>,
    quiet: Duration,
    docs_vision: &Option<(VisionChatClient, lingtai_ingest::vision::ImgDescCache)>,
    imgraw_dir: &Path,
) -> anyhow::Result<()> {
    let lt = &state.lt;
    let machine = machine_name();
    let mut scanned = 0usize;
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut imported_segments = 0usize;
    // docs 本轮**成功扫描**的 root 域 + 文件 abs 集（孤儿清理
    // 的 diff 域——扫描失败的 root 不入域，其水位键不参与 diff 防误清）
    let mut docs_scanned: Vec<(String, HashSet<String>)> = Vec::new();
    for name in agents {
        let ad: Arc<dyn AgentAdapter> = match registry(name) {
            Ok(ad) => ad,
            Err(e) => {
                tracing::warn!(agent = %name, error = %e, "ingest: agent 解析失败跳过");
                continue;
            }
        };
        let is_docs = ad.agent() == "docs";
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
            if is_docs {
                // 快修 Important-1：root 本轮不可达（挂载抖动/网络盘/整删）
                // 不入清理域——walk 对缺失目录的宽容口径是 Ok(空)，与扫描
                // 失败（Err）同判「观测缺失非文件消失」（宁多留勿误清：
                // 整域 tombstone 会使全部行 id 翻新、既存 `lt:t:` 指针集体
                // 悬空）。摄入面行为不变：缺失 root 本就扫不出文件。tombstone
                // 只发生在 root 在场可扫而文件消失时。
                if !root.is_dir() {
                    tracing::warn!(
                        root = %root.display(),
                        "ingest docs: root 不可达，本轮跳过该域孤儿清理（盘回归/目录恢复后自动续清）"
                    );
                } else {
                    docs_scanned.push((
                        root.display().to_string(),
                        files.iter().map(|f| f.path.display().to_string()).collect(),
                    ));
                }
            }
            for f in files {
                scanned += 1;
                let key = format!("ingest:{}:{}", ad.agent(), f.path.display());
                let stamp = format!("{}:{}", f.mtime_secs, f.size);
                let watermark = lt.store.get_dream_state(&key).await?;
                // 等值判定取水位值的 stamp 段（v2 值后缀是会话
                // 清单，见 [`split_docs_watermark`]）；docs 还须清单在场
                // ——v1 旧水位（纯 stamp）fall through 重摄取一次升级值
                // （同内容 classify=Unchanged 无 Rewrite 联动；upsert 恒
                // DELETE+INSERT 换新行 id，同既有 mtime-touch 语义），
                // 此后清理面对该文件生效
                let settled = watermark.as_deref().is_some_and(|v| {
                    let (s, sessions) = split_docs_watermark(v);
                    s == stamp && (!is_docs || sessions.is_some())
                });
                if settled {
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
                // docs 内嵌 md 图片描述（M93；其他 agent 的 `![]()` 文本
                // 原样直通）——parse 后、脱敏切段前，描述文本与原文走
                // 同一条后续链。session JSONL 占位行回填（M102 R4-D2，
                // claude-code 等：原料经 RawSegment.images 回流）——
                // 脱敏前的同位（截图敏感信息可被脱敏）。全链 fail-open
                // （vision 模块内）：失败保留原行不阻断摄取。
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
                } else if let Some((vc, cache)) = docs_vision {
                    let (_dt, ok, fail) = lingtai_ingest::vision::backfill_session_images(
                        &mut raws,
                        imgraw_dir,
                        Some(vc),
                        Some(cache),
                    )
                    .await;
                    if ok + fail > 0 {
                        tracing::info!(agent = %ad.agent(), ok, fail, "ingest: session 图片回填完成");
                    }
                }
                let mut redactor = Redactor::new();
                let mut ok = true;
                // docs 会话清单收集（水位值 v2 后缀——孤儿清理的
                // 行定位面；PDF 多块文件多清单项）
                let mut file_sessions: Vec<String> = Vec::new();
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
                        if is_docs {
                            file_sessions.push(seg.session_id.clone());
                        }
                    }
                }
                if ok {
                    // docs 水位值 v2 = `"<mtime>:<size>;<会话清单
                    // json>"`（additive——stamp 段与 v1 逐字节同形，旧值
                    // 容缺语义见 [`split_docs_watermark`]）；非 docs 值形
                    // 态不变（零漂移）
                    let value = if is_docs {
                        let sessions_json = serde_json::to_string(&file_sessions)
                            .unwrap_or_else(|_| "[]".to_string());
                        format!("{stamp};{sessions_json}")
                    } else {
                        stamp
                    };
                    lt.store.set_dream_state(&key, &value).await?;
                }
            }
        }
    }
    // docs 摄取孤儿清理（水位键集 vs 扫描集 diff）。
    // 独立 warn 不向上抛——摄取账（事件/水位）与清理账解耦，清理失败
    // 下轮重做（幂等：水位未抹的键重入 diff；tombstone IS NULL 门值稳定）
    if let Err(e) = cleanup_removed_docs_sources(lt, &machine, &docs_scanned).await {
        tracing::warn!(error = %e, "ingest: docs 孤儿清理失败（下轮重试）");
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
            kind: lingtai_ingest::INGEST_EVENT_SCAN.into(),
            actor: "ingest".into(),
            payload,
        })
        .await?;
    tracing::info!(scanned, imported, skipped, "ingest scan");
    Ok(())
}

/// docs 水位键前缀（孤儿清理的键域；tick 写键形态
/// `ingest:docs:<abs>` 单点在此锚定）。
const DOCS_WM_PREFIX: &str = "ingest:docs:";

/// 水位值拆解：v1 = `"<mtime>:<size>"`（无 `;`）→
/// `(原值, None)`；v2 = `"<mtime>:<size>;<会话清单 json>"` →
/// `(stamp, Some(清单))`。stamp 段是纯数字对不含 `;`——**首个** `;`
/// 即分隔（清单 json 内任意 `;` 落在尾段不影响拆分）。坏 json →
/// `None`（容缺：视同 v1，读侧跳过清理 / 写侧下轮重摄取升级自愈）。
fn split_docs_watermark(value: &str) -> (&str, Option<Vec<String>>) {
    match value.split_once(';') {
        Some((stamp, rest)) => (stamp, serde_json::from_str(rest).ok()),
        None => (value, None),
    }
}

/// abs 路径是否落在 root 域内：字节前缀 + 分隔符边界
/// （root `/a` 不误收 `/ab/x.md`）。水位键与扫描集同源
/// `Path::display` 字符串，词法比较一致。
fn under_root(abs: &str, root: &str) -> bool {
    if root.ends_with(std::path::MAIN_SEPARATOR) {
        abs.starts_with(root)
    } else {
        abs == root || abs.starts_with(&format!("{root}{}", std::path::MAIN_SEPARATOR))
    }
}

/// docs 摄取孤儿清理：本轮成功扫描的 root
/// 域内、**水位键有而扫描集没有**的 abs 路径 = 消失文件——其水位值
/// v2 会话清单逐行 tombstone（复用 retention 零件：content 清空 +
/// `purged_at` 落时刻、行与元数据留驻、`lt:t:` 指针消费面回占位）+
/// 抹水位键。**派生记忆不动**（源文件可放回，重摄取同键 upsert 恢复
/// ——DELETE+INSERT 新行恒 `purged_at NULL`，且空 content 对新内容判
/// Growth 非 Rewrite，不触发软失效联动）。不清的三类：
/// - **域外键**（root 移出配置 / 本轮扫描失败 = 观测缺失非文件消失）
///   ——兼防「关掉 docs 扫描 = 抹全部 transcripts」的破坏性惊讶；
/// - **root 本轮不可达**（挂载抖动/网络盘/整删——`!root.is_dir()` 入域
///   门，快修 Important-1：walk 对缺失目录宽容返回 Ok(空)，若照常入域
///   会被判全域消失，全部行 id 翻新致既存 `lt:t:` 指针集体悬空）；
/// - **v1 旧水位**（无会话清单，brief Step 1-① 容缺裁定）。
///
/// tombstone 只发生在 root 在场可扫而文件消失时（放回可自愈）；被
/// tombstone 的段同步出索引（段向量行 + 段索引文档，同保留期清理）。
/// 返回清理文件数。
async fn cleanup_removed_docs_sources(
    lt: &lingtai_memory::Lingtai,
    machine: &str,
    docs_scanned: &[(String, HashSet<String>)],
) -> anyhow::Result<usize> {
    let kvs = lt.store.list_dream_state_prefix(DOCS_WM_PREFIX).await?;
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let mut cleaned = 0usize;
    for (key, value) in kvs {
        let abs = &key[DOCS_WM_PREFIX.len()..];
        if !docs_scanned.iter().any(|(r, _)| under_root(abs, r)) {
            continue; // 域外：本轮无该 root 的可靠观测
        }
        if docs_scanned.iter().any(|(_, set)| set.contains(abs)) {
            continue; // 文件在场（含跨 root 重叠域）
        }
        let (_, sessions) = split_docs_watermark(&value);
        let Some(sessions) = sessions else {
            continue; // v1 旧水位容缺：无清单不猜（abs → session 不可逆）
        };
        // 走门面而不直调存储：tombstone 的索引联动（段向量行 + 段索引
        // 文档）收在门面里，直调存储会漏——留着的话已删文档的段继续占
        // 段检索两路的名额
        let tombstoned = lt
            .tombstone_transcript_sessions("default", machine, &sessions, &now)
            .await?
            .len();
        lt.store.delete_dream_state(&key).await?;
        cleaned += 1;
        tracing::warn!(
            owner = "default",
            sessions = ?sessions,
            file = abs,
            tombstoned,
            "ingest docs: 源文件已删除——transcripts 行 tombstone 化并抹水位（派生记忆不动，文件放回重摄取可恢复）"
        );
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 水位值拆解：v1 原样；v2 拆 stamp + 清单；坏 json 容缺；清单含
    /// `;`/路径字符不破拆分（首个 `;` 分隔 + json 尾段）。
    #[test]
    fn split_docs_watermark_forms() {
        assert_eq!(
            split_docs_watermark("1700000000:42"),
            ("1700000000:42", None)
        );
        let (s, v) = split_docs_watermark("1700000000:42;[\"mydocs/a-w001\"]");
        assert_eq!(s, "1700000000:42");
        assert_eq!(v, Some(vec!["mydocs/a-w001".to_string()]));
        // 多块 PDF 多清单项
        let (_, v) = split_docs_watermark("1:2;[\"r/x.pdf-p001-w001\",\"r/x.pdf-p002-w001\"]");
        assert_eq!(v.map(|x| x.len()), Some(2));
        // 会话 id 含 `;`（路径合法字符）：json 尾段整体解析不受影响
        let (_, v) = split_docs_watermark("1:2;[\"a;b-w001\"]");
        assert_eq!(v, Some(vec!["a;b-w001".to_string()]));
        // 坏 json 容缺
        let (s, v) = split_docs_watermark("1:2;not-json");
        assert_eq!((s, v), ("1:2", None));
    }

    /// root 域判定：前缀 + 分隔符边界（`/a` 不收 `/ab/x`）；尾分隔符
    /// root 直-prefix；域内真收。
    #[test]
    fn under_root_boundary() {
        let sep = std::path::MAIN_SEPARATOR;
        assert!(under_root(&format!("/a{sep}x.md"), "/a"));
        assert!(!under_root(&format!("/ab{sep}x.md"), "/a"), "前缀碰撞不收");
        assert!(!under_root("/other/x.md", "/a"));
        assert!(
            under_root(&format!("/a{sep}"), &format!("/a{sep}")),
            "尾分隔 root"
        );
    }

    /// docs 源文件被删 → 孤儿清理 tombstone 其段行，并同步摘掉段向量行与
    /// 段索引文档。只 tombstone 不摘索引的话，已删文档的段继续占段检索
    /// 两路的名额，命中后回读到的是正文已清空的行——片段为空的命中。
    #[tokio::test]
    async fn docs_orphan_cleanup_deindexes_tombstoned_segments() {
        use lingtai_llm::EmbedCfg;
        use lingtai_search::vector::Embedder;
        use lingtai_types::model::NewTranscript;
        use std::collections::HashSet;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let dir = tempfile::tempdir().unwrap();
        let lt = lingtai_memory::Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let emb = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"index": 0, "embedding": [0.9, 0.1]}]
            })))
            .mount(&emb)
            .await;
        lt.set_embedder(Some(
            Embedder::new(&EmbedCfg {
                base_url: emb.uri(),
                model: "test-embed-model".into(),
                api_key: None,
                dims: None,
                query_prefix: None,
                timeout_secs: None,
            })
            .unwrap(),
        ));
        let seg = lt
            .capture_transcript(&NewTranscript {
                owner: "default".into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: "docs/a-w001".into(),
                agent: "docs".into(),
                content: "孤儿清理取证段正文，关键词松果".into(),
                untrusted: false,
            })
            .await
            .unwrap()
            .record;
        let key = format!(r#"{DOCS_WM_PREFIX}{}/root/a.md"#, dir.path().display());
        lt.store
            .set_dream_state(&key, r#"1700000000:42;["docs/a-w001"]"#)
            .await
            .unwrap();
        // 前提：两路都命中这一段
        assert_eq!(
            lt.search
                .transcript_index_search("松果", "default", 10)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            lt.store
                .transcript_knn(&[0.9, 0.1], 10, "default", None)
                .await
                .unwrap()
                .len(),
            1
        );

        // root 在场可扫、文件不在扫描集 → 孤儿
        let scanned = vec![(format!("{}/root", dir.path().display()), HashSet::new())];
        assert_eq!(
            cleanup_removed_docs_sources(&lt, "mac1", &scanned)
                .await
                .unwrap(),
            1
        );

        let rows = lt
            .store
            .get_transcripts_by_ids(std::slice::from_ref(&seg.id))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "行留驻");
        assert!(rows[0].purged_at.is_some(), "段行已 tombstone");
        assert!(
            lt.store.get_dream_state(&key).await.unwrap().is_none(),
            "水位键已抹"
        );
        assert!(
            lt.search
                .transcript_index_search("松果", "default", 10)
                .unwrap()
                .is_empty(),
            "段索引文档摘掉"
        );
        assert!(
            lt.store
                .transcript_knn(&[0.9, 0.1], 10, "default", None)
                .await
                .unwrap()
                .is_empty(),
            "段向量行摘掉"
        );
    }
}
