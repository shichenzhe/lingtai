//! encode 产出质量评测臂（spec `2026-12-06-lingtai-encode-quality-eval-design.md`）：
//! 金标对照 LLM-judge 四态判分 → 三读数（gold_recall / precision /
//! empty_case_pass）。真 LLM 判分链经 `lingtai eval --encode-quality` 显式
//! 跑（读数不进 CI，R-Q3）；本文件的装载/聚合/解析/渲染全为纯函数
//! （确定性子集随 test-all）。

/// 内嵌金标语料（与测试/评测同源单点；金标只经人工 PR 演进——建库 LLM
/// 不进读数链，R-Q2）。
pub(crate) const ENCODE_GOLD_JSON: &str = include_str!("encode_gold.json");

/// 金标条目（期望记忆）：judge 对照以 body 语义为主，title/tags 辅助。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct GoldItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    pub(crate) body: String,
    pub(crate) r#type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) tags: Vec<String>,
}

/// 单条金标 case：transcript（`[user]/[assistant]` 多行文本，与 hooks
/// 上报形态一致）+ 期望记忆集（空数组 = 噪声 case 期望零产出）。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct GoldCase {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) transcript: String,
    #[serde(default)]
    pub(crate) gold: Vec<GoldItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
}

/// 金标语料整体。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct GoldCorpus {
    pub(crate) version: u32,
    pub(crate) cases: Vec<GoldCase>,
}

/// type 五值白名单（与 `MemoryType` 同集；金标装载层独立校验——评测
/// 面不引 store 类型，保持 cli 组合根自包含）。
const GOLD_TYPES: [&str; 5] = ["episodic", "semantic", "procedural", "feedback", "user"];

/// 装载 + 校验（spec §7-1）：schema 反序列化 + type 白名单 + case id
/// 全局唯一 + gold body 非纯空白。空 gold 合法（噪声 case）。
pub(crate) fn parse_gold(raw: &str) -> anyhow::Result<GoldCorpus> {
    let c: GoldCorpus =
        serde_json::from_str(raw).context("encode gold corpus is not valid JSON")?;
    let mut seen = std::collections::HashSet::new();
    for case in &c.cases {
        anyhow::ensure!(
            seen.insert(case.id.as_str()),
            "encode gold case id 重复：{}",
            case.id
        );
        anyhow::ensure!(
            !case.transcript.trim().is_empty(),
            "encode gold case {} transcript 为空",
            case.id
        );
        for (i, g) in case.gold.iter().enumerate() {
            anyhow::ensure!(
                GOLD_TYPES.contains(&g.r#type.as_str()),
                "encode gold case {} 条目 #{i} type 非法：{}（白名单 {:?}）",
                case.id,
                g.r#type,
                GOLD_TYPES
            );
            anyhow::ensure!(
                !g.body.trim().is_empty(),
                "encode gold case {} 条目 #{i} body 为纯空白",
                case.id
            );
        }
    }
    Ok(c)
}

use anyhow::Context as _;

// ---- 四态 → 三读数（spec §4.5） ----

/// 单 case 判分结果（judge 输出 + case 元数据的归一形态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CaseVerdict {
    pub(crate) gold: usize,
    pub(crate) produced: usize,
    pub(crate) covered: usize,
    pub(crate) partial: usize,
    pub(crate) missed: usize,
    pub(crate) spurious: usize,
    /// 金标为空数组的噪声 case（empty_case_pass 的分母成员）。
    pub(crate) expect_empty: bool,
    /// judge 调用/解析失败（fail-open：剔出三指标、单列计数）。
    pub(crate) judge_error: bool,
}

/// 三读数汇总（宏平均口径）：None = 分母为零（读数缺席而非 0——
/// 「没有可评的」与「评出 0」语义不同）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct QualityMetrics {
    /// Σ(covered + 0.5·partial) / Σgold（judge_error case 剔除）。
    pub(crate) gold_recall: Option<f64>,
    /// Σ(covered + 0.5·partial) / Σproduced（produced=0 的 case 剔除）。
    pub(crate) precision: Option<f64>,
    /// 期望空 case 中实际零产出的 (通过数, 总数)。
    pub(crate) empty_case_pass: Option<(usize, usize)>,
    /// judge 失败 case 数（单列不进任何分母）。
    pub(crate) judge_errors: usize,
}

/// 聚合（纯函数，测试锁 spec §4.5 全部分母规则）。
pub(crate) fn aggregate(vs: &[CaseVerdict]) -> QualityMetrics {
    let mut num = 0.0f64;
    let mut gold_n = 0usize;
    let mut prec_num = 0.0f64;
    let mut produced_n = 0usize;
    let mut empty_pass = 0usize;
    let mut empty_total = 0usize;
    for v in vs.iter().filter(|v| !v.judge_error) {
        num += v.covered as f64 + 0.5 * v.partial as f64;
        gold_n += v.gold;
        // produced=0（无论是否期望空）不进 precision 分母——零除防护
        if v.produced > 0 {
            prec_num += v.covered as f64 + 0.5 * v.partial as f64;
            produced_n += v.produced;
        }
        if v.expect_empty {
            empty_total += 1;
            if v.produced == 0 {
                empty_pass += 1;
            }
        }
    }
    let judge_errors = vs.iter().filter(|v| v.judge_error).count();
    QualityMetrics {
        gold_recall: (gold_n > 0).then(|| num / gold_n as f64),
        precision: (produced_n > 0).then(|| prec_num / produced_n as f64),
        empty_case_pass: (empty_total > 0).then_some((empty_pass, empty_total)),
        judge_errors,
    }
}

// ---- judge 输出解析（spec §4.4） ----

/// 金标条四态（covered/partial/missed；spurious 属产出侧）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Covered,
    Partial,
    Missed,
}

/// 单金标条判定：`idx` = 金标数组下标，`by` = 覆盖它的产出条下标
///（missed 时 None）。
#[derive(Debug, Clone)]
pub(crate) struct GoldVerdict {
    pub(crate) idx: usize,
    pub(crate) status: Verdict,
    pub(crate) by: Option<usize>,
}

/// judge 整 case 输出的归一形态：金标判定 + spurious 产出条下标集。
#[derive(Debug, Clone)]
pub(crate) struct JudgeOutput {
    pub(crate) gold_verdicts: Vec<GoldVerdict>,
    pub(crate) spurious_idx: Vec<usize>,
}

/// judge 输出 wire 形态（serde 面；wire 的 status/by 原样，范围校验
/// 在解析后做——越界即 Err，调用方计 judge_error fail-open）。
#[derive(serde::Deserialize)]
struct RawJudge {
    #[serde(default)]
    gold_verdicts: Vec<RawGoldVerdict>,
    #[serde(default)]
    produced_spurious: Vec<RawSpurious>,
}

#[derive(serde::Deserialize)]
struct RawGoldVerdict {
    idx: serde_json::Value,
    status: String,
    by: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct RawSpurious {
    idx: serde_json::Value,
}

/// 解析 judge 输出：`gold_n`/`produced_n` 为该 case 的金标与产出条数
///（范围校验基准）。围栏容错 = 首 `{` 到末 `}` 切片（qa/promote 同款
/// 手法）。任何形态不符 → Err（宽解析会把模型发挥当读数——沿 qa.rs
/// parse_judge「宁计 fail 不猜分」纪律）。
pub(crate) fn parse_judge(
    raw: &str,
    gold_n: usize,
    produced_n: usize,
) -> anyhow::Result<JudgeOutput> {
    let s = raw.trim();
    let start = s.find('{').context("judge output has no JSON object")?;
    let end = s.rfind('}').context("judge output has no JSON object")?;
    anyhow::ensure!(start < end, "judge output JSON object is empty range");
    let r: RawJudge =
        serde_json::from_str(&s[start..=end]).context("judge output is not valid JSON")?;
    let mut out = JudgeOutput {
        gold_verdicts: Vec::new(),
        spurious_idx: Vec::new(),
    };
    for v in r.gold_verdicts {
        let idx = v
            .idx
            .as_u64()
            .context("judge gold_verdicts[].idx is not a non-negative integer")?
            as usize;
        anyhow::ensure!(
            idx < gold_n,
            "judge gold idx {idx} out of range (gold_n={gold_n})"
        );
        let status = match v.status.as_str() {
            "covered" => Verdict::Covered,
            "partial" => Verdict::Partial,
            "missed" => Verdict::Missed,
            other => anyhow::bail!("judge gold status 非法：{other}"),
        };
        let by =
            v.by.as_u64()
                .map(|b| b as usize)
                .map(|b| {
                    anyhow::ensure!(
                        b < produced_n,
                        "judge `by` {b} out of range (produced_n={produced_n})"
                    );
                    Ok(b)
                })
                .transpose()?;
        out.gold_verdicts.push(GoldVerdict { idx, status, by });
    }
    for sp in r.produced_spurious {
        let idx = sp
            .idx
            .as_u64()
            .context("judge produced_spurious[].idx is not a non-negative integer")?
            as usize;
        anyhow::ensure!(
            idx < produced_n,
            "judge spurious idx {idx} out of range (produced_n={produced_n})"
        );
        out.spurious_idx.push(idx);
    }
    Ok(out)
}

/// encode 质量判分 system prompt（沿 qa.rs judge 常量先例；中文指引 +
/// 只依据给定材料 + 输出 JSON 契约 + partial 判据）。
pub(crate) const JUDGE_SYSTEM_PROMPT: &str = "你是记忆提炼质量的评审器。输入是两部分材料：\
【金标】该会话人工标注的期望记忆列表；【产出】记忆系统实际提炼出的条目列表。\
你只依据给定材料判定，不引入外部知识，不臆测材料外的事实。\n\
判定规则：\n\
1. 对【金标】的每一条（按 idx），判断其语义是否被【产出】某条覆盖：\
关键信息完整保留 = covered；关键信息缺过半（或仅覆盖次要细节）= partial；\
无任何产出条覆盖 = missed。by 字段填覆盖它的产出条 idx（missed 填 null）。\n\
2. 对【产出】中不被任何金标条语义覆盖的条目（闲聊复述、无记忆价值、\
与金标无关的幻觉），在 produced_spurious 列出其 idx 与一句话理由。\n\
只输出一个 JSON 对象，不要输出任何其他文字：\n\
{\"gold_verdicts\":[{\"idx\":0,\"status\":\"covered\",\"by\":0}],\
\"produced_spurious\":[{\"idx\":1,\"reason\":\"一句话理由\"}]}";

// ---- 报告渲染（spec §4.6 双形态：stdout 表格 + JSON） ----

/// 报告行（逐 case 明细）。
#[derive(Debug, Clone)]
pub(crate) struct CaseRow {
    pub(crate) id: String,
    pub(crate) gold: usize,
    pub(crate) produced: usize,
    pub(crate) covered: usize,
    pub(crate) partial: usize,
    pub(crate) missed: usize,
    pub(crate) spurious: usize,
    pub(crate) judge_error: bool,
}

fn opt_metric(v: Option<f64>) -> String {
    v.map(|x| format!("{:.3}", x)).unwrap_or_else(|| "-".into())
}

fn opt_pair(v: Option<(usize, usize)>) -> String {
    v.map(|(p, t)| format!("{p}/{t}"))
        .unwrap_or_else(|| "-".into())
}

/// 表格形态（eval report.rs 同款 `format_table` 惯例；judge_error 行
/// 计数列渲染 ERR）。
pub(crate) fn render_table(rows: &[CaseRow], m: &QualityMetrics) -> String {
    let headers = [
        "CASE", "GOLD", "PROD", "COV", "PART", "MISS", "SPUR", "JUDGE",
    ];
    let body: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            if r.judge_error {
                vec![
                    r.id.clone(),
                    r.gold.to_string(),
                    r.produced.to_string(),
                    "ERR".into(),
                    "ERR".into(),
                    "ERR".into(),
                    "ERR".into(),
                    "ERR".into(),
                ]
            } else {
                vec![
                    r.id.clone(),
                    r.gold.to_string(),
                    r.produced.to_string(),
                    r.covered.to_string(),
                    r.partial.to_string(),
                    r.missed.to_string(),
                    r.spurious.to_string(),
                    "ok".into(),
                ]
            }
        })
        .collect();
    let mut out = crate::output::formatter::format_table(&headers, &body);
    out.push_str(&format!(
        "\ngold_recall={} precision={} empty_case_pass={} judge_errors={}\n",
        opt_metric(m.gold_recall),
        opt_metric(m.precision),
        opt_pair(m.empty_case_pass),
        m.judge_errors
    ));
    out
}

/// JSON 形态（`{"metrics": {...}, "cases": [...]}`；缺席读数 = null）。
pub(crate) fn render_json_value(rows: &[CaseRow], m: &QualityMetrics) -> serde_json::Value {
    serde_json::json!({
        "metrics": {
            "gold_recall": m.gold_recall,
            "precision": m.precision,
            "empty_case_pass": m.empty_case_pass.map(|(p, t)| serde_json::json!({"pass": p, "total": t})),
            "judge_errors": m.judge_errors,
        },
        "cases": rows.iter().map(|r| serde_json::json!({
            "id": r.id, "gold": r.gold, "produced": r.produced,
            "covered": r.covered, "partial": r.partial, "missed": r.missed,
            "spurious": r.spurious, "judge_error": r.judge_error,
        })).collect::<Vec<_>>(),
    })
}

// ---- 执行链（真 LLM 面；spec §4/§5） ----

use anyhow::Result;

/// 建库模式：transcript 文本 → LLM 期望记忆草标 JSON（stdout，人工
/// 检查修正后并入 encode_gold.json——建库 LLM 不进读数链，R-Q2）。
pub(crate) async fn run_draft(transcript_path: &std::path::Path) -> Result<()> {
    let extra = std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default();
    let cfg = super::qa::qa_chat_cfg(&extra)?;
    let chat = lingtai_llm::ChatClient::new(&cfg).context("构造 draft chat 客户端失败")?;
    let transcript = std::fs::read_to_string(transcript_path)
        .with_context(|| format!("读 transcript 文件失败（{}）", transcript_path.display()))?;
    let raw = chat
        .complete(DRAFT_SYSTEM_PROMPT, &transcript, DRAFT_MAX_TOKENS)
        .await
        .context("draft chat 调用失败")?;
    // 草标直出（不做校验拦截——人工检查是本模式的验收面）
    println!("{raw}");
    eprintln!(
        "draft-gold：草标输出（stdout）——人工检查修正后并入 encode_gold.json\
         （类型白名单 episodic|semantic|procedural|feedback|user；纯闲聊会话应为 []）"
    );
    Ok(())
}

/// 建库 system prompt：产出该会话值得长期保留的记忆列表（形态同 GoldItem
/// 数组；只提炼、不扩展——与 encode 生产 prompt 的职责区分在建库输出
/// 即「金标期望」，语义粒度更粗）。
const DRAFT_SYSTEM_PROMPT: &str = "你是记忆金标标注器。输入是一段多轮会话记录。\
提炼其中值得长期保留的记忆（工程决策、用户偏好、约束、事实），输出 JSON 数组：\
[{\"title\":\"可选标题\",\"body\":\"记忆正文（自包含、无会话代词）\",\"type\":\"semantic|episodic|procedural|feedback|user\",\"tags\":[]}]。\
只依据会话内容，不引入外部知识；无值得保留的内容输出 []。只输出 JSON，不要其他文字。";
const DRAFT_MAX_TOKENS: u32 = 2048;

/// 评测臂入口：`lingtai eval --encode-quality`（spec §4 执行序）：
/// 起临时 serve（dream 调度调短）→ 逐 case 播种金标 transcript →
/// warmup 等 encode 收敛 → 按 `lt:t:eval-q:<case>:` source 前缀取产出
/// → LLM-judge 四态 → 三读数报告（表格 / JSON 双形态）。
pub(crate) async fn run_eval(gold_file: Option<&std::path::Path>, json_out: bool) -> Result<()> {
    use super::serve_infra::{free_port, log_tail, serve_toml, shutdown_child, wait_ready};

    let extra = std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default();
    // 前置门：dream encode 无 chat 空转——读数必空且误导，早失败带指引
    //（qa_chat_cfg 同款文案族）。
    let chat_cfg = super::qa::qa_chat_cfg(&extra)?;
    let chat = lingtai_llm::ChatClient::new(&chat_cfg).context("构造 judge chat 客户端失败")?;

    let raw = match gold_file {
        Some(p) => std::fs::read_to_string(p)
            .with_context(|| format!("读金标文件失败（{}）", p.display()))?,
        None => ENCODE_GOLD_JSON.to_string(),
    };
    let corpus = parse_gold(&raw)?;
    eprintln!(
        "encode-quality：{} cases（金标 {} 条）",
        corpus.cases.len(),
        corpus.cases.iter().map(|c| c.gold.len()).sum::<usize>()
    );

    let work = tempfile::tempdir().context("建 eval 工作目录失败")?;
    let port = free_port()?;
    // dream 调度调短驱动 encode（EXTRA 已带 [dream] 段时让位——同
    // serve_toml 的 extra_owns_embedding 语义）
    let mut toml = serve_toml(&work.path().join("data"), port, None, None);
    if !extra.contains("[dream]") {
        toml.push_str("\n[dream]\nschedule_secs = 1\n");
    }
    let cfg_path = work.path().join("eval-serve.toml");
    let log_path = work.path().join("serve.log");
    std::fs::write(&cfg_path, &toml)?;
    let bin = std::env::current_exe().context("取当前二进制路径失败")?;
    let mut child = tokio::process::Command::new(bin)
        .args(["serve", "--config"])
        .arg(&cfg_path)
        .stderr(std::fs::File::create(&log_path)?)
        .kill_on_drop(true)
        .spawn()
        .context("spawn 临时 serve 失败")?;
    let base =
        reqwest::Url::parse(&format!("http://127.0.0.1:{port}")).context("拼临时 serve 基地址")?;
    let backend = lingtai_mcp::RestBackend {
        base: base.clone(),
        auth_token: None,
        timeout: None,
    };
    if let Err(e) = wait_ready(&backend).await {
        shutdown_child(&mut child).await;
        anyhow::bail!(
            "临时 serve 未就绪：{e:#}\nserve.log 尾部：\n{}",
            log_tail(&log_path)
        );
    }

    // 逐 case：播种 → 收敛 → 取产出 → judge。任一步失败即 fail 整臂——
    // 先关 serve 再上抛（kill_on_drop 兜底，显式关保持日志落盘完整）；
    // 自起 serve 语义下静默吞掉反而掩盖回归。
    let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut rows: Vec<CaseRow> = Vec::with_capacity(corpus.cases.len());
    let mut verdicts: Vec<CaseVerdict> = Vec::with_capacity(corpus.cases.len());
    let mut scanned_target = warmup_dream_scanned(&base).await?;
    let mut run_err: Option<anyhow::Error> = None;
    for case in &corpus.cases {
        if let Err(e) = eval_case(
            &base,
            &backend,
            &chat,
            case,
            &at,
            &mut scanned_target,
            &mut rows,
            &mut verdicts,
        )
        .await
        {
            run_err = Some(e);
            break;
        }
    }
    shutdown_child(&mut child).await;
    if let Some(e) = run_err {
        return Err(e);
    }

    let m = aggregate(&verdicts);
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&render_json_value(&rows, &m))?
        );
    } else {
        println!("{}", render_table(&rows, &m));
    }
    Ok(())
}

/// warmup 预算（秒）：单 case encode 收敛上限（慢 LLM 兜底——超时按
/// 已扫描数继续，产出缺失自然读进 missed）。
const WARMUP_BUDGET_SECS: u64 = 120;

/// 单 case 全步：播种 transcript → warmup 收敛 → 按前缀取产出 → judge
/// → 入行。scanned_target 累进（每 case 播种一段 transcript 即 +1）。
#[allow(clippy::too_many_arguments)]
async fn eval_case(
    base: &reqwest::Url,
    backend: &lingtai_mcp::RestBackend,
    chat: &lingtai_llm::ChatClient,
    case: &GoldCase,
    at: &str,
    scanned_target: &mut u64,
    rows: &mut Vec<CaseRow>,
    verdicts: &mut Vec<CaseVerdict>,
) -> Result<()> {
    use super::warmup::warmup_encode_converge;
    post_transcript(base, &case.id, &case.transcript, at).await?;
    *scanned_target += 1;
    warmup_encode_converge(backend, WARMUP_BUDGET_SECS, *scanned_target as usize).await?;
    let produced = active_memories(base).await?;
    let produced: Vec<&lingtai_mcp::MemoryDto> = produced
        .iter()
        .filter(|m| {
            m.sources
                .iter()
                .any(|s| s.starts_with(&format!("lt:t:eval-q:{}:", case.id)))
        })
        .collect();
    let v = judge_case(chat, case, &produced).await?;
    rows.push(CaseRow {
        id: case.id.clone(),
        gold: case.gold.len(),
        produced: produced.len(),
        covered: v.covered,
        partial: v.partial,
        missed: v.missed,
        spurious: v.spurious,
        judge_error: v.judge_error,
    });
    verdicts.push(v);
    Ok(())
}

/// 读 dream.encode 累计扫描数（warmup 目标基准）。
async fn warmup_dream_scanned(base: &reqwest::Url) -> Result<u64> {
    let url = base
        .join("/api/dream/runs?limit=100")
        .context("join /api/dream/runs")?;
    let runs: serde_json::Value = lingtai_llm::http::lingtai_client()
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .context("GET /api/dream/runs")?
        .json()
        .await
        .context("解析 /api/dream/runs")?;
    let mut total = 0u64;
    for run in runs.as_array().unwrap_or(&vec![]) {
        for p in run
            .get("passes")
            .and_then(|p| p.as_array())
            .unwrap_or(&vec![])
        {
            if p.get("kind").and_then(|k| k.as_str()) == Some("dream.encode") {
                total += p.get("scanned").and_then(|s| s.as_u64()).unwrap_or(0);
            }
        }
    }
    Ok(total)
}

/// 播种单 case transcript（machine = "eval-q" 命名空间与检索臂隔离；
/// 直连 REST——RestBackend 无 transcript 写面，沿 pipeline.rs 先例）。
async fn post_transcript(
    base: &reqwest::Url,
    session: &str,
    content: &str,
    at: &str,
) -> Result<()> {
    let url = base
        .join("/api/transcripts")
        .context("join /api/transcripts")?;
    let resp = lingtai_llm::http::lingtai_client()
        .build()
        .unwrap()
        .post(url)
        .json(&serde_json::json!({
            "machine": "eval-q", "project": "encode-quality", "session_id": session,
            "agent": "eval", "content": content, "at": at,
        }))
        .send()
        .await
        .with_context(|| format!("POST /api/transcripts（session {session}）"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("POST /api/transcripts failed: {status}: {body}（session {session}）");
    }
    Ok(())
}

/// 拉 active 记忆全量（encode-quality 规模小——逐 case 过滤在调用侧）。
async fn active_memories(base: &reqwest::Url) -> Result<Vec<lingtai_mcp::MemoryDto>> {
    let url = base
        .join("/api/memories?status=active&limit=10000")
        .context("join /api/memories")?;
    let resp = lingtai_llm::http::lingtai_client()
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .context("GET /api/memories")?;
    if !resp.status().is_success() {
        anyhow::bail!("GET /api/memories failed: {}", resp.status());
    }
    resp.json().await.context("解析 /api/memories")
}

/// 单 case judge：组输入 → chat → 解析 → 计数（解析失败 fail-open：
/// judge_error case，三指标剔出分母单列）。
async fn judge_case(
    chat: &lingtai_llm::ChatClient,
    case: &GoldCase,
    produced: &[&lingtai_mcp::MemoryDto],
) -> Result<CaseVerdict> {
    let mut user = String::from("【金标】\n");
    for (i, g) in case.gold.iter().enumerate() {
        let title = g
            .title
            .as_deref()
            .map(|t| format!("「{t}」"))
            .unwrap_or_default();
        user.push_str(&format!("{i}. {title}{}（type={}）\n", g.body, g.r#type));
    }
    if case.gold.is_empty() {
        user.push_str("（无——该会话无值得保留的记忆）\n");
    }
    user.push_str("\n【产出】\n");
    for (i, m) in produced.iter().enumerate() {
        let title = m
            .title
            .as_deref()
            .map(|t| format!("「{t}」"))
            .unwrap_or_default();
        user.push_str(&format!("{i}. {title}{}\n", m.body));
    }
    if produced.is_empty() {
        user.push_str("（无产出）\n");
    }
    let raw = match chat.complete(JUDGE_SYSTEM_PROMPT, &user, 2048).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "encode-quality：case {} judge 调用失败（fail-open）：{e:#}",
                case.id
            );
            return Ok(CaseVerdict {
                gold: case.gold.len(),
                produced: produced.len(),
                covered: 0,
                partial: 0,
                missed: 0,
                spurious: 0,
                expect_empty: case.gold.is_empty(),
                judge_error: true,
            });
        }
    };
    let j = match parse_judge(&raw, case.gold.len(), produced.len()) {
        Ok(j) => j,
        Err(e) => {
            eprintln!(
                "encode-quality：case {} judge 输出不可解析（fail-open）：{e:#}",
                case.id
            );
            return Ok(CaseVerdict {
                gold: case.gold.len(),
                produced: produced.len(),
                covered: 0,
                partial: 0,
                missed: 0,
                spurious: 0,
                expect_empty: case.gold.is_empty(),
                judge_error: true,
            });
        }
    };
    // idx 去重防 judge 重复条目 double-count（同一金标被判两次只计一次）
    let mut seen = std::collections::HashSet::new();
    let covered = j
        .gold_verdicts
        .iter()
        .filter(|v| v.status == Verdict::Covered && seen.insert(v.idx))
        .count();
    let partial = j
        .gold_verdicts
        .iter()
        .filter(|v| v.status == Verdict::Partial && seen.insert(v.idx))
        .count();
    // judge 漏判的金标条按 missed 计（保守方向：recall 降不升）
    let missed = case.gold.len().saturating_sub(covered + partial);
    // 自相矛盾防御：同一条产出既被金标 by 引用又被判 spurious → 金标
    // 覆盖优先，剔出 spurious（precision 降不升的保守方向）
    let covered_by: std::collections::HashSet<usize> = j
        .gold_verdicts
        .iter()
        .filter(|v| v.status != Verdict::Missed)
        .filter_map(|v| v.by)
        .collect();
    let spurious = j
        .spurious_idx
        .iter()
        .filter(|i| !covered_by.contains(i))
        .count();
    Ok(CaseVerdict {
        gold: case.gold.len(),
        produced: produced.len(),
        covered,
        partial,
        missed,
        spurious,
        expect_empty: case.gold.is_empty(),
        judge_error: false,
    })
}
