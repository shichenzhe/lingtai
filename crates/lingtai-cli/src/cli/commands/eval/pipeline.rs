//! 管线播种（--sow pipeline）：段时序合成、transcripts 上行、
//! 指针回溯 gold、EXTRA_TOML 通道/渲染解析。

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, bail};
use lingtai_ingest::extract::{IngestStats, RawMsg, segment_with_indices};
use lingtai_mcp::{MemoryDto, RestBackend};
use lingtai_search::timeannot::TranscriptRender;
use lingtai_types::pointer::content_pointer_of;

use super::Dataset;

/// 管线化播种缺 `at` 轮的合成时序基点（synth / wire 缺键 / LME 不可得）：
/// 基点 + 全局轮序递增分钟（[`pipeline_turn_ts`]）——同数据集逐字节
/// 确定（评测专用语义，模块头记档）；递增分钟 < 30min 窗 → 条数窗（20
/// 条）切段，synth 冒烟的可跑性由它保证。
fn pipeline_ts_base() -> chrono::DateTime<chrono::Utc> {
    use chrono::TimeZone as _;
    chrono::Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .expect("常量日期合法")
}

/// 星期词判定（[`parse_lme_slash_ts`] 裸星期词段的剥除词表）：chrono
/// `%a`/`%A` 可解析词表的小写全集——三字缩写 + 全称，大小写不敏感。
fn is_weekday_word(w: &str) -> bool {
    const WEEKDAYS: [&str; 14] = [
        "mon",
        "monday",
        "tue",
        "tuesday",
        "wed",
        "wednesday",
        "thu",
        "thursday",
        "fri",
        "friday",
        "sat",
        "saturday",
        "sun",
        "sunday",
    ];
    WEEKDAYS.contains(&w.to_ascii_lowercase().as_str())
}

/// LME 会话级 haystack_date 的斜杠形态归一（M91 T8e，d-prod 跑数实测
/// `2023/04/10 (Mon) 17:50`——原三态解析缺失该形态，pipeline 播种
/// 切段轮[0] 即确定性崩）：星期段容错剥除（两形态：括号段 ` (Mon) `
/// 整段剥——内容不校验，缩写/全称/大小写变体皆过；日期与时刻之间的
/// 裸星期词按 [`is_weekday_word`] 词表剥）后，`YYYY/MM/DD HH:MM` /
/// `YYYY/MM/DD`（无时刻 → 当日 00:00，date-only 同口径）两态解析；
/// chrono 数字段宽容单/双位月日时分。剥错/余下不匹配 → None
/// （fail-closed，确定性不变）。
fn parse_lme_slash_ts(s: &str) -> Option<chrono::NaiveDateTime> {
    // 括号星期段剥除（首个 ` (` 到其后首个 `)` 整段；未闭合 → None）
    let no_paren = match s.find(" (") {
        Some(open) => {
            let rest = &s[open + 2..];
            let close = rest.find(')')?;
            format!("{} {}", &s[..open], rest[close + 1..].trim_start())
        }
        None => s.to_string(),
    };
    // 空白规整 + 裸星期词剥除（恰好「日期 星期词 时刻」三段且中段命中
    // 词表；其余形态原样——垃圾中段落到后续解析失败，不误伤）
    let tokens: Vec<&str> = no_paren.split_whitespace().collect();
    let no_weekday = match tokens.as_slice() {
        [date, wd, time] if is_weekday_word(wd) => format!("{date} {time}"),
        _ => tokens.join(" "),
    };
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(&no_weekday, "%Y/%m/%d %H:%M") {
        return Some(dt);
    }
    chrono::NaiveDate::parse_from_str(&no_weekday, "%Y/%m/%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
}

/// 轮事件时间归一解析（评测侧专用宽容面，四态）：RFC3339（带 offset）
/// 直取；无时区日期时间（LOCOMO 原始轮 timestamp 的实测形态）按 UTC；
/// LME 斜杠形态（会话级 haystack_date 的 `2023/04/10 (Mon) 17:50`——
/// [`parse_lme_slash_ts`] 星期段容错剥除）按 UTC；date-only（LME
/// haystack_dates 的 `2024-01-02` 形态）当日 00:00Z。皆败 → None
///（调用方确定性报错，不静默造值）。
pub(super) fn parse_eval_ts(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    if let Ok(n) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(n.and_utc());
    }
    if let Some(n) = parse_lme_slash_ts(s) {
        return Some(n.and_utc());
    }
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|n| n.and_utc())
}

/// 单轮切段时序：`at` 在场 → 归一解析（`ts_raw` = **归一 RFC3339 串**——
/// serve 门面严格 RFC3339 校验，原始无时区形态直上 POST 会 400；瞬间值
/// 保真、串形态归一）；缺失 → 合成（基点 + 全局轮序递增分钟）。不可
/// 解析 → 确定性报错（带轮下标与原串，fail-closed）。
pub(super) fn pipeline_turn_ts(
    i: usize,
    at: Option<&str>,
) -> Result<(chrono::DateTime<chrono::Utc>, String)> {
    match at {
        Some(a) => {
            let ts = parse_eval_ts(a).ok_or_else(|| {
                anyhow!(
                    "轮[{i}] 事件时间不可解析：{a:?}（RFC3339 / 无时区日期时间 / LME \
                     斜杠形态 `YYYY/MM/DD (Mon) HH:MM` / 日期 四态均不匹配）"
                )
            })?;
            Ok((ts, ts.to_rfc3339()))
        }
        None => {
            let ts = pipeline_ts_base() + chrono::Duration::minutes(i as i64);
            Ok((ts, ts.to_rfc3339()))
        }
    }
}

/// convert 产物 id（`<conv>-s<n>-t<m>`，LoCoMo 会话样本 / LME 实例）→
/// 会话键：剥 `-t<m>` 与 `-s<n>` 两段数字后缀（两段不齐 = 非该 id 契约
/// ——synth / lingtai wire 任意 id）→ 单会话兜底键 "eval"。会话键是段
/// session_id 前缀的会话分组面（剥 `-wNNN` 后缀；对齐
/// 生产 ingest「一会话文件一 session_key」的切段粒度）。
pub(crate) fn turn_session_key(id: &str) -> String {
    fn strip_num_suffix(s: &str, tag: char) -> Option<&str> {
        let (head, tail) = s.rsplit_once(&format!("-{tag}"))?;
        (!tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit())).then_some(head)
    }
    strip_num_suffix(id, 't')
        .and_then(|mid| strip_num_suffix(mid, 's'))
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "eval".to_string())
}

/// 管线化播种产物（M91 T7）：段集 + 段↔轮覆盖 + 段事件时间——打分侧
/// gold 判定（[`pipeline_gold_segments`]）的单一事实源。
pub(crate) struct PipelineSeed {
    /// 段 session_id（`<会话键>-wNNN`，播种请求序：会话键首见序 × 窗序）。
    pub segments: Vec<String>,
    /// 段 session_id → 语料轮下标集（`Dataset.memories` 下标；
    /// [`segment_with_indices`] 窗内成员的事实体）。
    pub covers: HashMap<String, Vec<usize>>,
    /// 段 session_id → 事件时间（POST 的 `at`，归一 RFC3339）。
    /// **T8 消费面核查记档（R-M91-11 顺带项，T7 Minor-1「只写不读」）**：
    /// 指针回溯打分（[`pipeline_pointer_ranked`]）只消费段 session_id
    /// （covers 键域），时刻不参与；QA 日期面（`--qa-context-date`）沿
    /// M35 的 serve 回溯单源不改道——本地 at_of 捷径会让该旗标语义随
    /// sow 臂分叉（memory 臂走 REST、pipeline 臂走本地映射），消融账本
    /// 的可比性受损；报告溯源块取计数不取时刻。保留为管线播种的事实
    /// 数据（段级时序分层读数等未来消费面就绪即用，不删）。
    pub at_of: HashMap<String, String>,
    /// 段 session_id → 段全文（M91 T8d，R-M91-17：QA 上下文段全文 join
    /// 的单一事实源——eval 切段时已持有全部段 content，按 hit 的
    /// session_id 就地取全文，不再消费 serve snippet 的 200 字符截断面；
    /// 与 `at`/covers 同为播种时刻的事实数据，无 serve 回表依赖）。
    pub content_of: HashMap<String, String>,
}

/// 段 gold 集（打分侧单点）：covers[seg] ∩ gold 非空的全部段——预映成
/// [`ScoredCase::gold`] 形态后 [`subset_metrics`] 公式零改动复用
///（recall = |gold ∩ top-k| / |gold|，MRR = 首个 gold 段名次倒数）。
/// 每轮必属一段 → gold 非空（空 gold 的 recall 0 分母病理不出现）。
pub(super) fn pipeline_gold_segments(seed: &PipelineSeed, gold: &[usize]) -> Vec<String> {
    seed.covers
        .iter()
        .filter(|(_, cover)| cover.iter().any(|g| gold.contains(g)))
        .map(|(seg, _)| seg.clone())
        .collect()
}

/// D 臂指针回溯（M91 T8，R-M91-11）：蒸馏 memory hit 的 sources 首
/// `lt:t:` 指针（新格式 `lt:t:<machine>:<session_id>:<hash16>` 三段直取
/// ——[`content_pointer_of`] 单指针语义，与 source_view/audit 同源；encode
/// 恒单指针，多指针时首指针胜）解析出段 session_id，经
/// [`PipelineSeed::covers`] 判可达：指针段在 covers → 该段进 ranked；
/// **无指针 / 旧格式 / 段不在 covers**（他库指针、轮换出局的段）→
/// **未命中占位**（可解析给指针串原样、不可解析给 memory id——两者恒
/// 异于段 id `<key>-wNNN` 形态）：占 ranked 名次不进 gold——检索面确实
/// 返回了这条，名次与 MRR 如实压低，不静默缩表（「按未命中计，如实
/// 计数不入 gold」）。确定性链条：eval 侧自有 covers 映射，不经 serve
/// 回表（spec §2.2 同精神——gold 判定零网络依赖）。
pub(super) fn pipeline_pointer_ranked(seed: &PipelineSeed, hits: &[MemoryDto]) -> Vec<String> {
    hits.iter()
        .map(|h| match content_pointer_of(&h.sources) {
            Some((_, session, _)) if seed.covers.contains_key(session) => session.to_string(),
            _ => h
                .sources
                .iter()
                .find(|s| s.starts_with("lt:t:"))
                .cloned()
                .unwrap_or_else(|| h.id.clone()),
        })
        .collect()
}

/// 指针回溯汇总行（M91 T8，D 臂 stderr）：resolved = 指针解析且段在
/// covers 的 hit 数；unresolved = 无指针/旧格式/他库段占位数——「回溯
/// 非空 + 占位可见」的可观测信号（与 [`pipeline_hits_line`] 同族）。
pub(super) fn pipeline_pointer_line(resolved: usize, unresolved: usize, queries: usize) -> String {
    format!(
        "pipeline: pointer backtrack {resolved} resolved, {unresolved} unresolved over {queries} queries"
    )
}

/// `LINGTAI_EVAL_EXTRA_TOML` 的通道视图（M91 T8，R-M91-11）：只取
/// `[search] transcript_enabled`——serve 侧同字符串同键控制检索通道，
/// eval 侧据此自动选打分轨（true = 段打分〔T/H 臂，ranked =
/// transcript_hits 段 id〕；false/缺席 = 指针回溯打分〔D 臂〕）。纯函数
/// 注入字符串（env 读取只在生产 [`execute`]——R2 教训：libtest 并行下
/// 本键的进程内读是竞态面）；未知节/他键容忍（serde 缺省放行，
/// [`qa_chat_cfg`] 的 EvalExtraToml 视图同款先例）；坏 TOML → false
///（serve 侧同串解析会硬失败，eval 侧不重复报错）。
pub(super) fn eval_extra_transcript_channel(extra: &str) -> bool {
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraSearch {
        transcript_enabled: bool,
    }
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraTomlSearchView {
        search: EvalExtraSearch,
    }
    toml::from_str::<EvalExtraTomlSearchView>(extra)
        .map(|v| v.search.transcript_enabled)
        .unwrap_or(false)
}

/// `LINGTAI_EVAL_EXTRA_TOML` 的渲染视图（M91 T8d，R-M91-17）：只取
/// `[search] transcript_render`——serve 侧同字符串同键控制 snippet 渲染
/// 模式，eval 侧据此分派 QA 上下文段全文的渲染（full = 三件套 / plain =
/// 裸全文；[`eval_extra_transcript_channel`] 同款先例——纯函数注入字符
/// 串，env 读取只在生产 [`execute`]）。缺席/坏 TOML → [`TranscriptRender::Full`]
/// 缺省（serve 侧同串解析未知值会硬失败，eval 侧不重复报错——容忍口径
/// 与通道视图一致）。
pub(super) fn eval_extra_transcript_render(extra: &str) -> TranscriptRender {
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraSearch {
        transcript_render: Option<TranscriptRender>,
    }
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraTomlSearchView {
        search: EvalExtraSearch,
    }
    toml::from_str::<EvalExtraTomlSearchView>(extra)
        .ok()
        .and_then(|v| v.search.transcript_render)
        .unwrap_or_default()
}

/// 管线化播种（`--sow pipeline`）：语料轮序列（`Dataset.memories` 保序
/// 即轮序——convert 产物 OutMemory 序列的 eval 侧重放，spec §2.1）→
/// 按会话键分组（[`turn_session_key`]，全局分组防同键多组撞 `-wNNN`）→
/// 逐组 [`segment_with_indices`] 切段（covers = 窗内轮下标）→ 逐段
/// `POST /api/transcripts`（machine = "eval" 常量 / project = dataset
/// 溯源串 / agent = "eval" / 显式 `at`——owner 由服务端身份面强制，
/// 评测临时 serve = "default"）。upsert 键 = (owner, machine,
/// session_id) → 重跑同键幂等（Unchanged NOOP）；顺序 POST（确定性；
/// 段量 = 语料/窗规模，ms 级 REST 面可接受）。
pub(crate) async fn pipeline_seed(
    backend: &RestBackend,
    dataset: &Dataset,
    source: &str,
) -> Result<PipelineSeed> {
    // 轮序列 → RawMsg（user = body 以 "[U]" 起头判；ts 归一/合成——
    // origin 侧车短于语料时尾部按缺省）
    let mut msgs: Vec<RawMsg> = Vec::with_capacity(dataset.memories.len());
    let mut keys: Vec<String> = Vec::with_capacity(dataset.memories.len());
    for (i, m) in dataset.memories.iter().enumerate() {
        let origin = dataset.turns.get(i);
        let (ts, ts_raw) = pipeline_turn_ts(i, origin.and_then(|o| o.at.as_deref()))?;
        let key = origin
            .map(|o| o.key.clone())
            .unwrap_or_else(|| "eval".to_string());
        msgs.push(RawMsg {
            user: m.body.starts_with("[U]"),
            ts,
            ts_raw,
            text: m.body.clone(),
        });
        keys.push(key);
    }
    // 会话键分组（首见序登记——确定性分组遍历序）
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, key) in keys.iter().enumerate() {
        if !groups.contains_key(key.as_str()) {
            order.push(key.clone());
        }
        groups.entry(key.as_str()).or_default().push(i);
    }
    // 逐组切段（组内子序列切段：RawMsg 引用原序列切片）
    let mut st = IngestStats::default();
    let mut seed = PipelineSeed {
        segments: Vec::new(),
        covers: HashMap::new(),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    for key in &order {
        let idxs = &groups[key.as_str()];
        let group_msgs: Vec<RawMsg> = idxs.iter().map(|&i| msgs[i].clone()).collect();
        for (seg, cover) in segment_with_indices("eval", source, key, group_msgs, &mut st) {
            // covers 的轮下标回映全局语料下标（组内子序列 → 全局）
            let cover_global: Vec<usize> = cover.iter().map(|&c| idxs[c]).collect();
            seed.at_of.insert(seg.session_id.clone(), seg.at.clone());
            // R-M91-17：段全文随播种留存（QA 上下文 join 面——POST 的
            // content 同值，切段产物单源）
            seed.content_of
                .insert(seg.session_id.clone(), seg.content.clone());
            seed.covers.insert(seg.session_id.clone(), cover_global);
            seed.segments.push(seg.session_id.clone());
            post_transcript_segment(backend, &seg.session_id, source, &seg.content, &seg.at)
                .await?;
        }
    }
    eprintln!(
        "pipeline sow: {} turns -> {} segments ({} sessions)",
        dataset.memories.len(),
        seed.segments.len(),
        order.len()
    );
    Ok(seed)
}

/// `POST /api/transcripts`（M91 T6 端点，R-M91-4）：machine = "eval"
/// 常量 / project = dataset 溯源串 / agent = "eval" / 显式 `at`（归一
/// RFC3339——serve 门面 fail-closed 校验）。RestBackend 无 transcript
/// 写面（MCP 工具族只读），沿 [`patch_confidence`] 的直连先例；非 2xx
/// 硬失败（eval 自起 serve，静默吞掉反而掩盖回归）。
async fn post_transcript_segment(
    backend: &RestBackend,
    session_id: &str,
    project: &str,
    content: &str,
    at: &str,
) -> Result<()> {
    let url = backend
        .base
        .join("/api/transcripts")
        .context("join /api/transcripts")?;
    let resp = lingtai_llm::http::lingtai_client()
        .build()
        .unwrap()
        .post(url)
        .json(&serde_json::json!({
            "machine": "eval",
            "project": project,
            "session_id": session_id,
            "agent": "eval",
            "content": content,
            "at": at,
        }))
        .send()
        .await
        .with_context(|| format!("POST /api/transcripts（session {session_id}）"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("POST /api/transcripts failed: {status}: {body}（session {session_id}）");
    }
    Ok(())
}

/// 管线化播种臂的 transcript 通道命中汇总行（stderr；冒烟/消融跑数的
/// 「通道非空」读数面——recall 数字之外的可观测信号；纯函数化供测试锁）。
pub(super) fn pipeline_hits_line(hits: usize, queries: usize) -> String {
    format!("pipeline: transcript channel {hits} hits over {queries} queries")
}
