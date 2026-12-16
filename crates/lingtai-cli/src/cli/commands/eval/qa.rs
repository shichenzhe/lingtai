//! QA-judge 链：上下文拼装（主路+bootstrap 双路+日期前缀）、
//! 生成、0/1 判分、pipeline 臂段全文渲染 join。

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow, bail};
use lingtai_mcp::{MemoryDto, RestBackend, TranscriptHitDto};
use lingtai_search::timeannot::TranscriptRender;
use lingtai_types::pointer::rfc3339_date_face;

use super::{CaseSeed, Dataset, PipelineSeed};

/// QA-judge 生成上下文的检索命中条数。缺省 5 是本仓库有测量依据
/// 的裁定（检索融合窗加宽实测负收益）；Mem0 官方 benchmark 的 search 缺省
/// top_k=200（mem0_client.py 源码）——同口径对照臂经 `--qa-context-top`
/// 覆盖本常量。
pub(super) const QA_CONTEXT_TOP: usize = 5;

/// QA 上下文 transcript 段全文预算：chars/4 近似
/// 逐段累计，超预算从尾裁段（首段保底）——沿 serve `[search]
/// transcript_budget_tokens` 缺省 16_000 同口径（段全文渲染在 eval 侧
/// 本地构造，不经 serve 预算面，同值自持）。
pub(super) const QA_TRANSCRIPT_CTX_BUDGET_TOKENS: usize = 16_000;

/// `--qa-bootstrap-context` 每路 type 过滤检索的 top-N（A3-1「先读
/// 高层」的两路窗口：user + semantic 各 top-3，与主路 top-5 合并后窗口
/// 上限 11，去重后更少）。
const QA_BOOTSTRAP_TOP: usize = 3;

/// QA-judge 生成调用 max_tokens（简答口径；brief 精确值）。
pub(super) const QA_GEN_MAX_TOKENS: u32 = 256;

/// judge 打分调用 max_tokens（输出严格 0/1 单字符，8 封顶防发挥）。
pub(super) const JUDGE_MAX_TOKENS: u32 = 8;

/// QA-judge 进度行间隔（每 100 查询 eprintln 一行；串行链上量级提示）。
pub(super) const QA_PROGRESS_EVERY: usize = 100;

/// QA-judge 生成的 system prompt（英文，brief 口径：仅凭上下文简答）。
pub(super) const QA_SYSTEM_PROMPT: &str = "You are a question answering assistant. \
Answer the question using only the provided context. \
Reply with a short, direct answer only - no preamble, no explanation.";

/// judge 打分的 system prompt（英文，brief 口径：严格只输出 0 或 1）。
pub(super) const JUDGE_SYSTEM_PROMPT: &str = "You are a strict grader. Given a question, \
the gold answer, and a candidate answer, output exactly one character: \
1 if the candidate answer is correct, 0 if it is wrong, partial, or empty. \
Output nothing else - no explanation, no punctuation.";

/// QA-judge 的 chat 上下文：生成与判分共用一个端点（[`QaChat`] 由
/// [`execute`] 从 `LINGTAI_EVAL_EXTRA_TOML` 构造注入；测试直接构造指向
/// wiremock——env 注入在 libtest 并行下是竞态键，见 R2 教训注释）。
pub(super) struct QaChat {
    pub(super) client: lingtai_llm::ChatClient,
    /// 报告溯源用模型名（ChatCfg.model 的快照）。
    pub(super) judge_model: String,
    /// `--judge-form`：判分口径（strict = 严格 0/1 自家回归护栏；
    /// lenient = 数值 ≥0.5 计对——Mem0 公开基准口径对照臂）。
    pub(super) judge_form: crate::cli::args::JudgeForm,
    /// `--qa-context-date`：开 = 生成上下文每条命中前缀
    /// `[YYYY-MM-DD] `（日期源 = 命中的业务发生时间 `occurred_at`——
    /// eval 检索走 serve，DTO 直带该键，零回溯调用）；关 = 前缀零漂移。
    pub(super) context_date: bool,
    /// `--qa-context-sweep`：k-sweep 臂（spec 2026-12-08-context-sweep）
    /// ——Some = 逐 k 值重跑 gen+judge（主链读数只反映首值基线，全曲线
    /// 进报告 context_sweep 段）；None = 单值 context_top（零漂移）。
    pub(super) context_sweep: Option<Vec<usize>>,
    /// `--qa-bootstrap-context`：开 = QA 生成上下文前置两路 type
    /// 过滤命中（A3-1 消费层分层模拟，[`bootstrap_context_hits`] /
    /// [`merge_bootstrap_hits`]）；关 = 上下文 = 主路命中原样（零新增
    /// REST 调用，零漂移）。
    pub(super) bootstrap_context: bool,
    /// `--qa-per-query`：开 = 报告 `qa_judge.per_query` 逐查询分数
    /// 数组出场（收集链恒收集，构造门按本旗标置 Some/None——体积面
    /// opt-in）；关 = 无 per_query 键。
    pub(super) per_query: bool,
    /// `--qa-context-top N`（口径对照臂）：QA 生成上下文窗口条数。
    /// 缺省 [`QA_CONTEXT_TOP`]（=5）——本仓库有测量依据的裁定；Mem0
    /// 官方 benchmark 的 search 缺省 top_k=200（mem0_client.py 源码），
    /// 对照臂经 `--qa-context-top 200` 覆盖。只动 QA 上下文与日期窗，
    /// 检索打分（r@k/MRR）不受影响。
    pub(super) context_top: usize,
    /// QA 上下文 transcript 段全文渲染模式：
    /// EXTRA_TOML `[search] transcript_render` 的 eval 侧视图
    /// （[`super::pipeline::eval_extra_transcript_render`]——与 serve 同串同键，渲染天然
    /// 同 mode）；只消费在 pipeline 臂 QA 上下文的段全文构造
    /// （[`qa_context_transcripts`]），memory 臂 transcript_hits 恒空
    /// 不消费。随 QA 链携带（消费面唯一在 QA 上下文构造，env 读取只在
    /// 生产 [`execute`]）。
    pub(super) transcript_render: TranscriptRender,
    /// `--qa-transcript-ctx-budget`（AML 契约对照臂）：QA 上下文
    /// transcript 段全文预算 tokens（chars/4 近似累计尾裁）。缺省
    /// [`QA_TRANSCRIPT_CTX_BUDGET_TOKENS`]（=16_000）
    /// ——零漂移；宽预算对照臂覆盖（AML 契约 top_k=100+117k 的段
    /// 形态等价——40 段全文 ≈ 112k tokens）。只动 QA 上下文窗，
    /// 检索打分（r@k/MRR）不受影响。
    pub(super) transcript_ctx_budget: usize,
    /// `--qa-context-graph`：开 = QA 生成上下文在 hits/transcript 块后
    /// 追加 graph_hits 三元组文本（[`fetch_graph_hits`] 逐 personal
    /// scope 取数 + [`qa_context_graph_block`] 渲染）；关 = 零新增
    /// REST 调用，零漂移。
    pub(super) context_graph: bool,
    /// 判分端点分离（读数仪器面）：`LINGTAI_EVAL_JUDGE_TOML` 给出时 =
    /// 独立 judge 客户端（生成沿主客户端——同模型偏差分离）；缺席 =
    /// None，judge 沿主客户端（零漂移）。
    pub(super) judge_client: Option<lingtai_llm::ChatClient>,
}

/// `LINGTAI_EVAL_EXTRA_TOML` 字符串 → QA 链 chat 配置（控制者裁定：
/// **与 serve 同一份 EXTRA_TOML**，eval 进程内 toml 解析取 `[llm.chat]`
/// 段——零新 env；serve_toml 已把同一字符串追加给 serve，chat 配置天然
/// 与被测 serve 一致）。纯函数注入字符串（env 读取只在生产 execute）。
/// 无内容 / 无 chat 段 → 明确报错（文案带 env 名与 `[llm.chat]` 指引）；
/// 未知节忽略（EXTRA_TOML 可同时含 `[search]` 等 serve 段）。
pub(super) fn qa_chat_cfg(extra: &str) -> Result<lingtai_llm::ChatCfg> {
    if extra.trim().is_empty() {
        bail!(
            "--qa-judge 需要 chat 端点：环境变量 LINGTAI_EVAL_EXTRA_TOML 未设置或为空\
             ——请设为含 [llm.chat] 段（base_url/model[/api_key/enable_thinking]）\
             的 TOML 字符串（与 serve 注入同一份，如 [llm.chat] 段配 OpenAI 兼容端点）"
        );
    }
    /// EXTRA_TOML 的 eval 侧视图：只取 `[llm.chat]`（其余节忽略——serde
    /// 缺省放行，与 serve 侧 ServeConfig 对同一字符串的宽容度一致）。
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraToml {
        llm: EvalExtraLlm,
    }
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraLlm {
        chat: Option<lingtai_llm::ChatCfg>,
    }
    let parsed: EvalExtraToml = toml::from_str(extra)
        .with_context(|| "解析 LINGTAI_EVAL_EXTRA_TOML 失败（--qa-judge 读 [llm.chat] 段）")?;
    parsed.llm.chat.ok_or_else(|| {
        anyhow!(
            "LINGTAI_EVAL_EXTRA_TOML 未含 [llm.chat] 段——--qa-judge 的生成与判分\
             需要 chat 端点，请在该环境变量的 TOML 里补 [llm.chat]（base_url/model）"
        )
    })
}

/// 单查询的有效参考答案（非空白 Some；None/空白 = 无 answer——LOCOMO
/// 原始 444 条 adversarial 类 qa 无 answer 属数据本性，QA 链按查询 skip）。
pub(super) fn qa_answer_of(c: &CaseSeed) -> Option<&str> {
    c.answer.as_deref().filter(|a| !a.trim().is_empty())
}

/// `--qa-judge` 前置守卫：**有效 answer 为 0** 才拒
/// （synth 全缺 / 外部数据集恰好全无 answer——QA 读数无意义，在播种前
/// 拦截不跑评测）；**部分缺失放行**——缺 answer 的查询在打分循环内跳过
/// QA 链（不进 QA 分母，检索打分照常）+ stderr 计数行 [`qa_skip_line`]。
pub(super) fn ensure_qa_answers(dataset: &Dataset) -> Result<()> {
    let valid = dataset
        .cases
        .iter()
        .filter(|c| qa_answer_of(c).is_some())
        .count();
    if valid == 0 {
        bail!(
            "--qa-judge 需要数据集 queries 的 answer 字段（参考答案），但 0/{} 条有效\
             ——synth 套件不产 answer；全量缺失时 QA 读数无意义（外部基准经 \
             convert_bench 转换，LOCOMO answer 已透传；adversarial 类无 answer \
             属数据本性，部分缺失走按查询 skip 不拦截）",
            dataset.cases.len()
        );
    }
    Ok(())
}

/// 缺 answer 查询的 QA skip 计数行（stderr 汇总——stdout 是数据通道；
/// 纯函数化供测试锁，skip_summary_line 同款先例）。
pub(super) fn qa_skip_line(n: usize) -> String {
    format!("qa-judge: {n} queries skipped (no answer)")
}

/// judge 输出解析：trim 后严格 "1" 记 1 分、"0" 记 0 分，其它按 0 计且
/// 返回 `false`（调用方 judge_parse_fail += 1）——宽解析（"1."、"yes"）
/// 会把模型发挥当读数，宁计 fail 不猜分。
/// judge 输出解析（带形态）：strict = 严格 "1"/"0"（其余 parse fail
/// 按同语义计 0）；lenient（M98 对照臂，Mem0 基准口径）= 输出中抽首个
/// 数值，≥0.5 记 1 分（否则记 0 分），无数值 → parse fail。宽解析仅在
/// lenient 臂生效——严格臂是自家回归护栏，零漂移。
pub(super) fn parse_judge_form(out: &str, lenient: bool) -> (f64, bool) {
    match out.trim() {
        "1" => return (1.0, true),
        "0" => return (0.0, true),
        _ => {}
    }
    if lenient
        && let Some(v) = out
            .split_whitespace()
            .find_map(|w| w.trim_end_matches(['.', ',']).parse::<f64>().ok())
    {
        return (if v >= 0.5 { 1.0 } else { 0.0 }, true);
    }
    (0.0, false)
}

/// QA 上下文：检索 hits 前 [`QA_CONTEXT_TOP`] 条的 title+body 拼接（title 缺省仅
/// body；条间 `---` 分隔——LLM 可读的证据块）。`with_date`（`--qa-context-date`）
/// 开时每条证据块前缀 `[YYYY-MM-DD] `——日期 = 命中 `occurred_at` 的日期面，缺键 / 畸形串不加前缀。
pub(super) fn qa_context(hits: &[MemoryDto], with_date: bool, top: usize) -> String {
    hits.iter()
        .take(top)
        .map(|h| {
            let text = match h.title.as_deref() {
                Some(t) if !t.trim().is_empty() => format!("{t}\n{}", h.body),
                _ => h.body.clone(),
            };
            let date = if with_date {
                rfc3339_date_face(&h.occurred_at)
            } else {
                None
            };
            match date {
                Some(d) => format!("[{d}] {text}"),
                None => text,
            }
        })
        .collect::<Vec<_>>()
        .join("\n---\n")
}

/// `--qa-bootstrap-context` 的两路前置检索（A3-1 消费层分层模拟）：
/// 同一查询文本先读高层——`type=user` top-[`QA_BOOTSTRAP_TOP`] 与
/// `type=semantic` top-[`QA_BOOTSTRAP_TOP`]（用户画像/机制结论在前，
/// 会话过程细节按需才全类型检索的约定）。两路串行（user → semantic）
/// 保请求序确定。失败硬中断：主路同查询已成功，此路失败 = 被测 serve
/// 缺陷（与 QA 链 chat 失败同口径——eval 自起 serve，静默吞掉反而掩盖
/// 回归）；只进 QA 生成链，不进检索打分 hits（与 ctx 臂同构的
/// 生成侧实验面）。
pub(super) async fn bootstrap_context_hits(
    backend: &RestBackend,
    query: &str,
) -> Result<Vec<MemoryDto>> {
    let user = backend
        .search_with_limit(query, Some("user"), None, QA_BOOTSTRAP_TOP)
        .await
        .with_context(|| format!("qa-bootstrap-context user 路检索失败（query {query:?}）"))?;
    let semantic = backend
        .search_with_limit(query, Some("semantic"), None, QA_BOOTSTRAP_TOP)
        .await
        .with_context(|| format!("qa-bootstrap-context semantic 路检索失败（query {query:?}）"))?;
    Ok(user.into_iter().chain(semantic).collect())
}

/// 合并语义（纯函数供测试锁）：前置路命中（user 路 + semantic 路，
/// [`bootstrap_context_hits`] 的串联序）按 id 去重后**前置于**主路命中
/// ——重叠 id 保先到（user 位次 > semantic 位次 > 主路位次，主路里的
/// 重叠项删除）。合并窗口进 [`qa_context`]（内部 take([`QA_CONTEXT_TOP`])
/// 取前 5：前置路挤占主路 top-5 是 A3-1
/// 分层调用的真实效果（高层挤占情景），语义本意；检索打分（ranked）
/// 不经此函数——主路 hits 原样进 ScoredCase（生成侧实验面与打分面
/// 解耦）。
pub(super) fn merge_bootstrap_hits(bootstrap: &[MemoryDto], main: &[MemoryDto]) -> Vec<MemoryDto> {
    let mut seen: HashSet<&str> = HashSet::with_capacity(bootstrap.len() + main.len());
    let mut out = Vec::with_capacity(bootstrap.len() + main.len());
    for h in bootstrap.iter().chain(main.iter()) {
        if seen.insert(h.id.as_str()) {
            out.push(h.clone());
        }
    }
    out
}

/// QA 生成的 user 消息（上下文 + 问题）。
fn qa_gen_user(context: &str, question: &str) -> String {
    format!("Context:\n{context}\n\nQuestion: {question}\nAnswer:")
}

/// judge 的 user 消息（问题 + gold + 生成答案 → 严格 0/1）。
pub(super) fn judge_user(question: &str, gold: &str, candidate: &str) -> String {
    format!(
        "Question: {question}\nGold answer: {gold}\nCandidate answer: {candidate}\n\
         Is the candidate answer correct? Output 1 or 0:"
    )
}

/// QA 生成空 content 错误判别：lingtai-llm 对 thinking 模型
/// 正文留空的 bail 文案锚（`response has empty content`——core 侧字符串
/// bail 无类型面，eval 侧按文案判别；生产面零改动）。
fn is_empty_content_err(e: &anyhow::Error) -> bool {
    e.to_string().contains("response has empty content")
}

/// QA 生成空 content 重试提示行（stderr；纯函数化供测试锁，
/// adopt_skip_note 同款先例）：单问重试的可见性——静默重试会掩盖端点
/// 系统性空正文（每问都触发 = 配置问题而非偶发，读数面应能看见）。
pub(super) fn qa_gen_retry_note(query: &str) -> String {
    format!("note: qa-judge gen empty content, retrying once (query {query:?})")
}

/// QA 生成空 content 跳过计数行（stderr 汇总；纯函数化供测试
/// 锁，qa_skip_line 同款先例）：重试一次后仍空正文的查询数——该问不
/// 进 QA 分母，不静默缩分母。
pub(super) fn qa_gen_empty_skip_line(n: usize) -> String {
    format!("qa-judge: {n} queries skipped (empty content after retry)")
}

/// judge 调用 + 空 content 单次重试（判分端点间歇性空正文——重试一次；
/// 仍空 → `Ok(None)` 该问跳过判分，调用方计数不炸整评测）。非空 content
/// 失败原样上抛（配置性失败不静默——与 [`qa_generate`] 同口径）。
pub(super) async fn judge_complete(
    client: &lingtai_llm::ChatClient,
    question: &str,
    gold: &str,
    candidate: &str,
) -> Result<Option<String>> {
    let user = judge_user(question, gold, candidate);
    match client
        .complete(JUDGE_SYSTEM_PROMPT, &user, JUDGE_MAX_TOKENS)
        .await
    {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_empty_content_err(&e) => {
            match client
                .complete(JUDGE_SYSTEM_PROMPT, &user, JUDGE_MAX_TOKENS)
                .await
            {
                Ok(v) => Ok(Some(v)),
                Err(e2) if is_empty_content_err(&e2) => Ok(None),
                Err(e2) => Err(e2),
            }
        }
        Err(e) => Err(e),
    }
}

/// judge 空 content 重试后仍空的跳过计数行（stderr 汇总；qa_gen_empty_skip_line
/// 同款先例——分母透明不静默缩）。
pub(super) fn judge_empty_skip_line(n: usize) -> String {
    format!("qa-judge: {n} queries skipped (judge empty content after retry)")
}

/// QA 生成调用 + 空 content 单问重试（d-prod 实测：特定 query
/// 稳定触发 omlx thinking 空正文——fail-fast 一次即崩整评测，两次跑数
/// 同位置挂）。空 content → 原样重试 1 次（同 prompt 同参数）：重试
/// 成功照常返回；重试仍空 → `Ok(None)`（该问跳过 QA 链——调用方计数
/// 汇总、报告 n 减一，检索打分照常，不炸整评测）。非空 content 失败
///（连接错 / 5xx / decode）原样上抛——配置性/自身缺陷性失败不静默记
/// 0 分毒化读数，既有硬中断口径不变。
pub(super) async fn qa_generate(
    client: &lingtai_llm::ChatClient,
    ctx: &str,
    query: &str,
) -> Result<Option<lingtai_llm::ChatCompletion>> {
    let user = qa_gen_user(ctx, query);
    let completion = match client
        .complete_with_usage(QA_SYSTEM_PROMPT, &user, QA_GEN_MAX_TOKENS)
        .await
    {
        Ok(c) => c,
        Err(e) if is_empty_content_err(&e) => {
            eprintln!("{}", qa_gen_retry_note(query));
            match client
                .complete_with_usage(QA_SYSTEM_PROMPT, &user, QA_GEN_MAX_TOKENS)
                .await
            {
                Ok(c) => c,
                // 重试仍空 → 该问跳过（调用方计数，不 Err）
                Err(e2) if is_empty_content_err(&e2) => return Ok(None),
                Err(e2) => return Err(e2),
            }
        }
        Err(e) => return Err(e),
    };
    Ok(Some(completion))
}

/// QA-judge 进度行（每 [`QA_PROGRESS_EVERY`] 查询 eprintln；stdout 是
/// 数据通道，进度走 stderr——纯函数化供测试锁）。
pub(super) fn qa_progress_line(done: usize, total: usize) -> String {
    format!("qa-judge: {done}/{total} done")
}

/// QA 上下文收窄提示行（`--k` 最大值 < [`QA_CONTEXT_TOP`] 时上下文 =
/// 前 max_k 命中——spec §12.25 的读数可比性注记，stderr）。
pub(super) fn qa_context_narrowed_note(max_k: usize) -> String {
    format!("note: --k max < 5 → QA context narrowed to {max_k} hits")
}

// ---- 临时 serve（accept 脚本模式移植：tempdir + 随机端口 + 全清） ----

/// QA 上下文的 transcript 块：取前 `top`
/// 条命中，**排在 hits 后**（原文证据层与提炼层并列
/// 形态）；空集 → 空串（memory 播种路径不调用，零漂移）。
///
/// 段正文来源（T8d 起）：`seed` 给出（pipeline 臂）且 hit 的 session_id
/// 在 [`PipelineSeed::content_of`] → **段全文**（eval 切段时已持有——
/// serve snippet 的 200 字符截断面不再进 QA 上下文：段是 20 轮拼接长文，
/// 截断把证据砍到 ~1% 是 QA 读数灾难性低的根因）；渲染在 eval 侧构造——
/// `render` full/plain 均走 core [`TranscriptRender::render`] 同一函数
/// （serve 面逐字一致，`at` = hit 自带 RFC3339 原值、`anchor` = 构造时刻），
/// 模式解析自同一份 EXTRA_TOML 的 `[search] transcript_render`
/// （[`super::pipeline::eval_extra_transcript_render`]——与 serve 配置天然同 mode）。段
/// 不在 content_of（他库/预热库残留）或 `seed` 缺席（memory 臂）→ 回退
/// serve snippet 原样中继（证据不静默丢；memory 臂 transcript_hits 恒空，
/// 路径不可达仅为防御面）。
///
/// 预算（`budget_tokens`）：chars/4 近似逐段累计，超预算**从尾裁段**
/// （首段保底——serve `transcript_budget_tokens` 同口径；生产传
/// [`QA_TRANSCRIPT_CTX_BUDGET_TOKENS`]，注入化供测试锁尾裁语义）。
pub(super) fn qa_context_transcripts(
    transcripts: &[TranscriptHitDto],
    top: usize,
    seed: Option<&PipelineSeed>,
    render: TranscriptRender,
    anchor: chrono::DateTime<chrono::Utc>,
    budget_tokens: usize,
) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut used = 0usize;
    for (i, t) in transcripts.iter().take(top).enumerate() {
        let block = match seed.and_then(|s| s.content_of.get(&t.session_id)) {
            Some(content) => render.render(i + 1, &t.at, content, anchor),
            None => t.snippet.clone(),
        };
        used += block.chars().count().div_ceil(4);
        if used > budget_tokens && i > 0 {
            break;
        }
        blocks.push(block);
    }
    blocks.join("\n---\n")
}

/// graph_hits 取数响应的 eval 侧视图（只取 additive `graph_hits` 键；
/// 键缺席 = 空集——`[dream.entity_graph]` 关 / scope 无锚 / 无匹配 /
/// 存储错丢块四形态同形，`serde(default)` 容忍）。
#[derive(serde::Deserialize)]
struct GraphOnlyResponse {
    #[serde(default)]
    graph_hits: Vec<lingtai_mcp::GraphHitDto>,
}

/// graph_hits 取数的锚定 scope 集：synth 语料的两个 personal 槽 +
/// `personal:default`（transcripts 蒸馏记忆的落点——pipeline 臂/外部
/// 数据集库的实体图在缺省 scope；synth 库该 scope 恒空，多取一路无害）。
/// team scope 恒空图不取。
const GRAPH_SCOPES: [&str; 3] = ["personal:eval", "personal:beta", "personal:default"];

/// `--qa-context-graph` 的 graph_hits 取数：逐 personal scope 锚定
/// （graph_hits 的锚定单点只认精确 personal scope）。limit=1：hits 与
/// 本臂无关（图块只消费 additive 键），最小化检索开销。失败硬中断：与
/// QA 链 chat 失败同口径（eval 自起 serve，静默吞掉反而掩盖回归）。只进
/// QA 生成链，不进检索打分。
pub(super) async fn fetch_graph_hits(
    backend: &RestBackend,
    query: &str,
) -> Result<Vec<lingtai_mcp::GraphHitDto>> {
    let client = lingtai_llm::http::lingtai_client()
        .build()
        .context("构造 graph_hits 取数客户端")?;
    let mut all = Vec::new();
    for scope in GRAPH_SCOPES {
        let mut url = backend
            .base
            .join("/api/search")
            .context("join /api/search")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("q", query);
            q.append_pair("scope", scope);
            q.append_pair("limit", "1");
        }
        let resp: GraphOnlyResponse = client
            .get(url)
            .send()
            .await
            .with_context(|| format!("graph_hits 取数失败（scope {scope:?}, query {query:?}）"))?
            .error_for_status()
            .with_context(|| format!("graph_hits 取数非 2xx（scope {scope:?}）"))?
            .json()
            .await
            .with_context(|| format!("graph_hits 取数解码失败（scope {scope:?}）"))?;
        all.extend(resp.graph_hits);
    }
    Ok(all)
}

/// graph_hits 块渲染（纯函数供测试锁）：`实体 -谓词-> 实体` 逐行，
/// 块内换行连接——独立上下文块的证据形态（不融合不重排，与 serve 面
/// graph_hits 的独立块语义一致）。
pub(super) fn qa_context_graph_block(hits: &[lingtai_mcp::GraphHitDto]) -> String {
    hits.iter()
        .map(|g| format!("{} -{}-> {}", g.src_name, g.predicate, g.dst_name))
        .collect::<Vec<_>>()
        .join("\n")
}
