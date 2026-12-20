//! `lingtai eval` 子命令：检索质量评测框架——自起临时 serve
//! （tempdir+随机端口）播种确定性数据集后逐查询打分（recall@k /
//! MRR，词法/改写子集分列），可选 QA-judge 读数（`--qa-judge` 族）
//! 与管线播种形态（`--sow pipeline`，段打分/指针回溯双轨）。stdout
//! 是数据通道（表格 / JSON），serve 日志落 tempdir。评测读数语义、
//! 旗标矩阵与三臂消融口径全档见 `docs/testing.md` §1.1（synthetic
//! 套件起点）。域拆分：dataset=数据集生成/装载，metrics=指标聚合，
//! report=报告结构与打印，qa=QA-judge 链，serve_infra=临时 serve
//! 编排，seeding/warmup=播种与收敛等待，pipeline=管线播种；
//! eval_datasets=公共基准三格式探测/装载（convert_bench 薄壳源）。

mod adjudicate_replay;
mod dataset;
pub(crate) mod encode_quality;
pub mod eval_datasets;
mod metrics;
mod pipeline;
mod qa;
mod report;
mod seeding;
mod serve_infra;
mod warmup;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use lingtai_mcp::{MemoryBackend, MemoryDto, RestBackend, SearchError, TranscriptHitDto};

use crate::cli::args::{EvalArgs, SowMode};
use dataset::{
    CaseSeed, Dataset, MemSeed, SCOPES, SUBSET_DEFAULT, SUBSET_LEXICAL, SUBSET_PARAPHRASE,
    TurnSeed, adopt_targets, gen_dataset, load_external_dataset, normalize_ks, parse_dataset_file,
    parse_suite, subset_names,
};
use metrics::{ScoredCase, SubsetMetrics, subset_metrics};
pub(crate) use pipeline::pipeline_seed;
use pipeline::{
    PipelineSeed, eval_extra_transcript_channel, eval_extra_transcript_render,
    pipeline_gold_segments, pipeline_hits_line, pipeline_pointer_line, pipeline_pointer_ranked,
    turn_session_key,
};
use qa::{
    QA_CONTEXT_TOP, QA_PROGRESS_EVERY, QA_TRANSCRIPT_CTX_BUDGET_TOKENS, QaChat,
    bootstrap_context_hits, ensure_qa_answers, fetch_graph_hits, judge_complete,
    judge_empty_skip_line, merge_bootstrap_hits, parse_judge_form, qa_answer_of, qa_chat_cfg,
    qa_context, qa_context_graph_block, qa_context_narrowed_note, qa_context_transcripts,
    qa_gen_empty_skip_line, qa_generate, qa_progress_line, qa_skip_line,
};
use report::{
    DatasetInfo, EvalReport, LatencyMetrics, PerQueryScore, PipelineInfo, QaJudgeMetrics, SubsetQa,
    Subsets, TokenUsage, percentile, print_table,
};
use seeding::{
    adopt_pipeline_note, adopt_skip_note, fetch_vectors, heterogenize_corpus, load_seed_map,
    memory_count, save_seed_map, seed_store, transcript_count, warmup_memory_note,
};
use serve_infra::{serve_toml, shallow_backend, shutdown_child, spawn_serve};
use warmup::warmup_encode_converge;

/// eval 子命令入口：数据集来源二选一（--dataset-file 外部文件 / 缺省
/// synth 套件；clap 已保证互斥与缺省零漂移）→ 校验参数 → 自建 tokio
/// Runtime 跑 [`run_eval`] → 表格 / JSON 输出（stdout 数据通道）。
pub fn execute(args: EvalArgs) -> Result<()> {
    let EvalArgs {
        suite,
        dataset_file,
        dataset_format,
        k: ks,
        embedding_url,
        embedding_model,
        json,
        seed,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa_judge,
        judge_form,
        qa_context_date,
        qa_bootstrap_context,
        qa_context_graph,
        qa_per_query,
        qa_context_top,
        qa_context_sweep,
        bisect,
        qa_transcript_ctx_budget,
        sow,
        encode_quality,
        encode_gold_file,
        draft_gold,
        adjudicate_replay,
        replay_floor,
        replay_min,
    } = args;
    // encode 质量臂 / 建库模式分派（批 16）：与检索评测主链互斥
    // （clap conflicts 已拦组合；此处分派先于任何数据集/serve 动作，
    // 自建 runtime——主链 rt 在其后才构造）。
    if let Some(path) = draft_gold {
        let rt = tokio::runtime::Runtime::new()?;
        return rt.block_on(encode_quality::run_draft(&path));
    }
    if encode_quality {
        let rt = tokio::runtime::Runtime::new()?;
        return rt.block_on(encode_quality::run_eval(encode_gold_file.as_deref(), json));
    }
    // 裁决回放臂分派（spec 2026-12-08-adjudication-replay）：同早分派
    // 形态——自建 runtime，先于数据集/serve 动作。
    if adjudicate_replay {
        let rt = tokio::runtime::Runtime::new()?;
        return rt.block_on(adjudicate_replay::run_replay(replay_floor, replay_min));
    }
    // 旗标依赖声明：per_query 是 QA 链逐查询 judge 分数，
    // 无 --qa-judge 单独给 = 配置性错误早失败（先于数据集解析/起 serve/
    // 读 env；文案与 --embedding-* 成对校验同族）
    if qa_per_query && !qa_judge {
        bail!("--qa-per-query 需要 --qa-judge（per_query 是 QA 链逐查询分数）");
    }
    // --qa-context-top 同族依赖声明：单独给（无 --qa-judge）早失败
    if qa_context_top.is_some() && !qa_judge {
        bail!("--qa-context-top 需要 --qa-judge（只动 QA 生成上下文窗口）");
    }
    // --qa-transcript-ctx-budget 同族依赖声明（AML 契约对照臂）
    if qa_transcript_ctx_budget.is_some() && !qa_judge {
        bail!("--qa-transcript-ctx-budget 需要 --qa-judge（只动 QA 生成上下文预算）");
    }
    // --qa-context-sweep 防御门：空列表 / 含 0 值早失败（k=0 = 空上下文
    // 生成臂无意义；clap value_delimiter 对空串产空表）
    if let Some(vals) = qa_context_sweep.as_ref()
        && (vals.is_empty() || vals.contains(&0))
    {
        bail!("--qa-context-sweep 需非空且全为正整数（如 --qa-context-sweep 1,3,5,10）");
    }
    // --bisect 防御门：空表早失败；pipeline 臂拒（段播种无 as-of 语义）
    if let Some(pts) = bisect.as_ref() {
        if pts.is_empty() {
            bail!(
                "--bisect 需非空 RFC3339 逗号列表（如 --bisect 2026-11-01T00:00:00Z,2026-12-01T00:00:00Z）"
            );
        }
        if sow == SowMode::Pipeline {
            bail!("--bisect 仅 memory 臂可用（pipeline 段播种无 as-of 语义）");
        }
    }
    // --dataset-file 时跳过 gen_dataset（suite 定为 clap 缺省值，不解析）；
    // 都不给 → suite 缺省 synth-zh-100，行为零漂移。报告溯源：
    // synth → suite 名 + seed；外部 → dataset.source = 路径、suite 置
    // "external"、seed 置 0（见 ReportOrigin）。--dataset-format：
    // 装载走 [`load_external_dataset`] 分派（auto 探测 / 显式直载），
    // 格式串随 origin 进报告 dataset.format
    let (dataset, origin) = match &dataset_file {
        Some(path) => {
            let (ds, format) = load_external_dataset(path, dataset_format)?;
            (
                ds,
                ReportOrigin::External {
                    path: path.display().to_string(),
                    format: Some(format),
                },
            )
        }
        None => {
            let n = parse_suite(&suite)?;
            (
                gen_dataset(n, seed),
                ReportOrigin::Synth {
                    suite: suite.clone(),
                    seed,
                },
            )
        }
    };
    let embedding = match (&embedding_url, &embedding_model) {
        (Some(u), Some(m)) => Some((u.as_str(), m.as_str())),
        (None, None) => None,
        _ => bail!("--embedding-url 与 --embedding-model 必须成对给出（或都不给 = 纯 BM25 态）"),
    };
    let ks = normalize_ks(ks)?;
    // QA-judge 接线（--qa-judge）：answer 前置守卫先于 chat 配置
    // （数据面问题先报——有效 answer 为 0 的报错不被 env 缺失的报错
    // 遮蔽）；chat 配置与 serve 同源（LINGTAI_EVAL_EXTRA_TOML 的
    // [llm.chat] 段，见 [`qa_chat_cfg`]）——在起 serve 前构造，
    // 配置性失败早失败。
    let qa = if qa_judge {
        ensure_qa_answers(&dataset)?;
        let extra = std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default();
        let cfg = qa_chat_cfg(&extra)?;
        // 判分端点分离（读数仪器面）：LINGTAI_EVAL_JUDGE_TOML 给出
        // [llm.chat] 段时构造独立 judge 客户端；缺席 = 同主客户端
        //（零漂移）。坏 TOML 早失败（与主配置同口径）。
        let judge_extra = std::env::var("LINGTAI_EVAL_JUDGE_TOML").unwrap_or_default();
        let judge_cfg =
            if judge_extra.trim().is_empty() {
                None
            } else {
                Some(qa_chat_cfg(&judge_extra).context(
                    "解析 LINGTAI_EVAL_JUDGE_TOML 失败（判分端点分离——需 [llm.chat] 段）",
                )?)
            };
        // 宽上下文臂的超时放宽：200 条证据块的生成时长可远超缺省 60s
        // （lme haystack 单条更长，实测 60s 截断）；--qa-context-top > 50
        // 时挂 300s，缺省 5 不受影响（零漂移）；宽预算臂（
        // --qa-transcript-ctx-budget 超缺省）同理放宽——117k 级预填
        // 实测可超缺省 60s
        let ctx_top = qa_context_top.unwrap_or(QA_CONTEXT_TOP);
        let ctx_budget = qa_transcript_ctx_budget.unwrap_or(QA_TRANSCRIPT_CTX_BUDGET_TOKENS);
        let client = if ctx_top > 50 || ctx_budget > QA_TRANSCRIPT_CTX_BUDGET_TOKENS {
            lingtai_llm::ChatClient::new(&cfg)
                .and_then(|c| c.with_timeout_secs(300))
                .context("构造 QA-judge chat 客户端（宽上下文 300s 超时）失败")?
        } else {
            lingtai_llm::ChatClient::new(&cfg).context("构造 QA-judge chat 客户端失败")?
        };
        Some(QaChat {
            client,
            judge_model: judge_cfg
                .as_ref()
                .map(|c| c.model.clone())
                .unwrap_or_else(|| cfg.model.clone()),
            judge_form,
            // --qa-context-date：随 QA 链携带（qa 关时旗标闲置无效）
            context_date: qa_context_date,
            // --qa-bootstrap-context：同族随 QA 链携带（qa 关时闲置）
            bootstrap_context: qa_bootstrap_context,
            // --qa-context-graph：同族随 QA 链携带（qa 关时闲置）
            context_graph: qa_context_graph,
            // 判分端点分离（LINGTAI_EVAL_JUDGE_TOML；缺席 = None 沿主客户端）
            judge_client: judge_cfg
                .as_ref()
                .map(lingtai_llm::ChatClient::new)
                .transpose()
                .context("构造 judge 分离客户端失败（LINGTAI_EVAL_JUDGE_TOML）")?,
            // --qa-per-query：同族随 QA 链携带（qa 关路径到不了——
            // 依赖校验已拦；构造门按它置 per_query Some/None）
            per_query: qa_per_query,
            // --qa-context-top：缺省 QA_CONTEXT_TOP（零漂移），对照臂覆盖
            context_top: qa_context_top.unwrap_or(QA_CONTEXT_TOP),
            // --qa-context-sweep：k-sweep 臂（与 context_top 互斥经 clap）
            context_sweep: qa_context_sweep,
            // --qa-transcript-ctx-budget：缺省 16k（零漂移），宽预算
            // 对照臂（AML 契约）覆盖
            transcript_ctx_budget: qa_transcript_ctx_budget
                .unwrap_or(QA_TRANSCRIPT_CTX_BUDGET_TOKENS),
            // QA 上下文段全文渲染模式——同一份
            // EXTRA_TOML 的 [search] transcript_render（serve 侧同串
            // 同键），full/plain 与被测 serve 逐字一致
            transcript_render: eval_extra_transcript_render(&extra),
        })
    } else {
        None
    };
    let rt = tokio::runtime::Runtime::new()?;
    // pipeline 臂打分轨自动选择——EXTRA_TOML 的
    // `[search] transcript_enabled`（serve 侧同字符串同键控制通道）eval
    // 侧解析：true = 段打分（T/H 臂），false/缺席 = 蒸馏 hits 指针回溯
    // （D 臂）。memory 臂不消费（eval_body_sow 侧按 sow 分支守卫）。
    let transcript_channel_on = sow == SowMode::Pipeline
        && eval_extra_transcript_channel(
            &std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default(),
        );
    // 逐题明细落盘口（A/B 逐题配对；未设 = 零漂移）
    let retrieval_dump = retrieval_dump_path(std::env::var_os("LINGTAI_EVAL_RETRIEVAL_DUMP"));
    let report = rt.block_on(run_eval(
        &dataset,
        &origin,
        &ks,
        embedding,
        adopt,
        data_dir.as_deref(),
        warmup_secs,
        pg_dsn.as_deref(),
        qa.as_ref(),
        sow,
        transcript_channel_on,
        bisect.as_deref().unwrap_or(&[]),
        retrieval_dump.as_deref(),
    ))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_table(&report);
    }
    Ok(())
}

/// 报告的数据集来源回填：synth → suite 名 + seed（既有
/// 语义零漂移）；外部文件 → `dataset.source` = 文件路径，`suite` 置
/// "external"（回归 synth 语义——suite 是 synth 套件名，外部数据集
/// 不是套件）、`seed` 置 0（外部文件逐字节确定，不适用 seed）。
/// `--json` 既有键全保留（suite/seed 位置不动，仅外部路径取值收编）。
enum ReportOrigin {
    Synth {
        suite: String,
        seed: u64,
    },
    /// format（`--dataset-format` / auto 探测产物）：装载格式串 →
    /// 报告 `dataset.format` 溯源键；Option 仅为测试直调路径留缺省面
    /// （None → 键不出现，与既有断言零漂移）。
    External {
        path: String,
        format: Option<String>,
    },
}

/// scope-prefix 探针判定（拆信号）：断言语义收敛为「有命中时无
/// 越界」（命中全部落 team 子树）；synth 路径（`require_nonempty`——
/// 有 lexical 子集，语料四槽轮转保证 team 槽有成员）另断非空。空命中
/// 在外部路径 ≠ 越界泄漏，降为信息位（返回 `(ok, probe_hits)`，
/// probe_hits=0 由展示层标 n/a，不再误报 FAIL）。
fn scope_probe_verdict(require_nonempty: bool, hit_scopes: &[&str]) -> (bool, usize) {
    let all_team = hit_scopes.iter().all(|s| s.starts_with("team:"));
    (
        all_team && !(require_nonempty && hit_scopes.is_empty()),
        hit_scopes.len(),
    )
}

/// scope-prefix sanity 的展示态：FAIL（判定败）> n/a（空命中——无可
/// 断言的越界）> OK（有命中且全落 team 子树）。
fn scope_prefix_state(ok: bool, probe_hits: usize) -> &'static str {
    if !ok {
        "FAIL"
    } else if probe_hits == 0 {
        "n/a"
    } else {
        "OK"
    }
}

/// stderr 的 skip 汇总行：`skipped N queries (HTTP 400,
/// syntax-class; e.g. "…")`——首条示例按 char 截断（多字节问句不 panic；
/// stdout 是数据通道，汇总行只走 stderr）。
fn skip_summary_line(count: usize, first_example: &str) -> String {
    const MAX_CHARS: usize = 60;
    let example = if first_example.chars().count() <= MAX_CHARS {
        first_example.to_string()
    } else {
        let mut s: String = first_example.chars().take(MAX_CHARS).collect();
        s.push('…');
        s
    };
    format!("skipped {count} queries (HTTP 400, syntax-class; e.g. \"{example}\")")
}

/// 逐题明细落盘路径（`LINGTAI_EVAL_RETRIEVAL_DUMP`）：未设 / 空串 →
/// None（零漂移）；设了即每道打完分的查询写一行 JSON——检索 A/B
/// 逐题配对的数据源。
fn retrieval_dump_path(v: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let v = v?;
    (!v.is_empty()).then(|| PathBuf::from(v))
}

/// 逐题明细整文件写出（创建 / 截断）。写不了带着路径报错——落盘是
/// 点名要的，静默丢会让配对分析建立在缺数据上。
fn write_retrieval_dump(path: &Path, cases: &[ScoredCase]) -> Result<()> {
    std::fs::write(path, metrics::dump_lines(cases))
        .with_context(|| format!("写逐题明细落盘文件失败（{}）", path.display()))
}

/// 评测本体（serve 已就绪）：播种/复用 → 采纳注入（--adopt）→ 语料
/// 异质化 → warmup 收敛等待（--warmup-secs）→ 逐查询打分 → 指标 +
/// 顺带断言。`source` = dataset.source（synth | 外部文件路径）。
///
/// `--data-dir`：给出且含可解析 seed-map 时复用预热库——**跳过播种
/// /adopt/异质化三段**（时间戳与 confidence 是 recency/confidence A/B 的
/// 旋钮面，复用库上重放会漂移；ids 读自 seed-map）；首跑播种后写
/// seed-map。`--warmup-secs > 0`：管线臂在播种/复用完成后、首查询前
/// 等 dream encode 累计扫描数到目标（见 [`warmup_encode_converge`]）；记忆臂不等。
///
/// `qa`（`--qa-judge`）：QA-judge 链的 chat 上下文；Some 时先过
/// [`ensure_qa_answers`] 前置守卫（**有效 answer 为 0** 不跑评测——
/// 零播种零检索），再在既有逐查询循环内串行追加 生成→judge 两步
/// （缺 answer 查询按查询跳过，见循环内注释）。
///
/// eval 本体在 [`eval_body_sow`]（播种形态参数化）；本口是
/// `SowMode::Memory` 的薄包装——既有调用面（测试/直调）签名与行为零
/// 漂移（缺省 `--sow memory` 的现行路径）。生产链走 `eval_body_sow`
///（run_eval_with_bin 携真实 sow），非测试构建无调用面故豁免 dead_code。
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
async fn eval_body(
    backend: &RestBackend,
    dataset: &Dataset,
    source: &str,
    ks: &[usize],
    mode: &str,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
) -> Result<EvalReport> {
    eval_body_sow(
        backend,
        dataset,
        source,
        ks,
        mode,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa,
        SowMode::Memory,
        // memory 臂不消费通道旗标（打分恒 ids 映射）——占位 false
        false,
        &[],
        None,
    )
    .await
}

/// [`eval_body`] 的播种形态参数化形态：`sow = Pipeline` 时
/// 播种/打分/QA 三面换轨（见函数体内注释）；`Memory` 与既有行为
/// 逐字节一致（既有测试/直调路径走 [`eval_body`] 薄包装，零漂移由
/// 构造保证）。`transcript_channel_on` = EXTRA_TOML
/// `[search] transcript_enabled` 的 eval 侧视图（[`execute`] 解析注入，
/// [`eval_extra_transcript_channel`]）：pipeline 臂打分轨自动选择——
/// true = 段打分（T/H 臂）、false = 蒸馏 hits 指针回溯（D 臂）；memory
/// 臂不消费。
#[allow(clippy::too_many_arguments)]
async fn eval_body_sow(
    backend: &RestBackend,
    dataset: &Dataset,
    source: &str,
    ks: &[usize],
    mode: &str,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
    sow: SowMode,
    transcript_channel_on: bool,
    bisect: &[String],
    retrieval_dump: Option<&Path>,
) -> Result<EvalReport> {
    // QA-judge 前置守卫：有效 answer 为 0 才拒（不进管线——
    // execute 层同款早失败，此处兜底测试/直调路径）；部分缺失放行，
    // 缺 answer 查询在循环内按查询跳过 QA 链
    if qa.is_some() {
        ensure_qa_answers(dataset)?;
    }
    // PG 形态空库守卫（--pg-dsn，2026-11-25）：评测库必须**空库起步**——
    // PG 的持久性由库天然承载（无 sqlite --data-dir 的 seed-map 文件
    // 机制），复用判定退化为「非空即拒」：ids 播种序无法从非空库恢复
    // （gold 映射依赖请求序），非空重播会叠加语料错位打分。多臂对比
    // = 每臂独立 database（CREATE DATABASE lingtai_eval_arm1/arm2 …），
    // 与 sqlite 的 cp -r 副本铁律同语义（recency 回写互污）。stats
    // 不可读时放行（守卫尽力而为，真 serve 恒有 /api/stats）。
    // pipeline 臂的污染面是 transcripts（段直写不打 memory 行）
    // ——memory 面读数恒 0 会让守卫静默空转，段计数一并门。
    if pg_dsn.is_some() {
        if let Some(n) = memory_count(backend).await
            && n > 0
        {
            bail!(
                "PG 评测库非空（{n} 条记忆）——评测需空库起步：多臂对比每臂独立\
                     database（DROP/CREATE 或换新库名），共享库会叠加语料且 recency\
                     回写互污（同 sqlite 的 cp -r 铁律）"
            );
        }
        if sow == SowMode::Pipeline
            && let Some(n) = transcript_count(backend).await
            && n > 0
        {
            bail!(
                "PG 评测库非空（{n} 条 transcripts 段）——--sow pipeline 需空库\
                         起步：换新 database 重跑（段 upsert 键域按数据集会话键变化，\
                         换数据集重播会残留旧段污染检索面）"
            );
        }
    }
    // 播种分派（--sow）：pipeline = 管线化播种（切段 → POST
    // /api/transcripts 段直写，[`pipeline_seed`]）——段播种无 pending
    // 语义，`--adopt`（memory 的访问历史注入）与 seed-map 复用面
    // （memory 播种专属：ids 指纹 + confidence/recency 旋钮）一并跳过，
    // 给出显式提示而非静默忽略；memory = 既有播种/复用分派零改动
    //（--data-dir。播种（scope 四槽轮转；add 内联嵌入——embedding
    // 态下向量即时就位；外部数据集的 title/tags 透传，type 恒按数据集，
    // 走既有 NewMemory 校验）并发化（窗口 [`seeding::EVAL_CONCURRENCY`]），ids
    // 按请求序归位）。
    let ids: Vec<String>;
    let pipe: Option<PipelineSeed> = match sow {
        SowMode::Pipeline => {
            if adopt > 0 {
                // fix-1 Minor-2：pipeline 语境专用文案（fresh run 无效——
                // 非复用库路的数据时序问题，是播种形态不兼容）
                eprintln!("{}", adopt_pipeline_note(adopt));
            }
            if data_dir.is_some() {
                eprintln!(
                    "note: --data-dir seed-map reuse is memory-sow only; \
                     pipeline re-sows via transcript upsert (idempotent)"
                );
            }
            // memory ids 在本臂无语义（打分走段 gold），占位空表——
            // 确定性初始化（后续消费面均按 sow 分支守卫）
            ids = Vec::new();
            Some(pipeline_seed(backend, dataset, source).await?)
        }
        SowMode::Memory => {
            ids = match data_dir.and_then(load_seed_map) {
                Some(map) => {
                    // 指纹防错位：map.memories 是建库数据集的语料数
                    // 指纹——与当前数据集不符 = 换过 --suite/--seed/--dataset-file 而
                    // 目录没换，重播会叠加语料、沿用会错位打分，都拒
                    if map.memories != dataset.memories.len() {
                        bail!(
                            "eval-seed-map.json 指纹不符：预热库由 {} 条 memories 的数据集构建，\
                     当前数据集 {} 条——请用同数据集（--suite/--seed/--dataset-file 与首跑\
                     一致）或删目录重建",
                            map.memories,
                            dataset.memories.len()
                        );
                    }
                    // 库实况校验：map 在而库不在/变小 = 删库留
                    // map 或库损坏——复用会拿空库打全零报告，拒（stats 不可读时
                    // 跳过，与空库守卫同款尽力而为）
                    if let Some(n) = memory_count(backend).await
                        && n as usize != map.memories
                    {
                        bail!(
                            "库实况与 seed-map 不符：目录含 {n} 条记忆，seed-map 记录 {} 条\
                         ——库文件缺失/损坏？请删目录重建",
                            map.memories
                        );
                    }
                    eprintln!(
                        "reusing prebuilt store at {} ({} memories)",
                        data_dir
                            .map(|p| p.display().to_string())
                            .unwrap_or_default(),
                        map.ids.len()
                    );
                    // adopt 注入只在播种路有意义：复用库的时间戳
                    // 是 A/B 旋钮面，重放即污染——给出显式提示而非静默忽略
                    if adopt > 0 {
                        eprintln!("{}", adopt_skip_note(adopt));
                    }
                    map.ids
                }
                None => {
                    // 空库守卫：--data-dir 复用判定未命中而库非空 =
                    // 首跑崩溃残留（seed-map 末写）或 map 格式不符——重播会叠加语料，
                    // 拒并给重建指引。仅 --data-dir 路径（缺省临时库恒新，零漂移）；
                    // stats 不可读时放行（守卫尽力而为，真 serve 恒有 /api/stats）。
                    if data_dir.is_some()
                        && let Some(n) = memory_count(backend).await
                        && n > 0
                    {
                        bail!(
                            "目录已含 {n} 条记忆——首跑崩溃残留？（seed-map 未写或格式不符）\
                             请删目录重建或换空目录"
                        );
                    }
                    let ids = seed_store(backend, dataset).await?;

                    // 采纳注入（--adopt N）：种子完成之后、第一条评测查询之前——对每
                    // 查询 gold 集前 N 条发 GET 触服务端 last_accessed_at（get 底账语义），
                    // 给 gold 注入人工行为历史，使 LINGTAI_EVAL_EXTRA_TOML 注入的
                    // `[search]` recency 旋钮首次可在有访问记录的数据上 A/B。失败仅跳过
                    // 不中断（度量轨，非正确性路径）；N=0 → 零注入（现状零漂移）。
                    let targets = adopt_targets(dataset, adopt as usize);
                    for &i in &targets {
                        let _ = backend.get(&ids[i]).await;
                    }
                    if !targets.is_empty() {
                        eprintln!(
                            "adoption injected: {} items (gold 前 {} 条/查询)",
                            targets.len(),
                            adopt
                        );
                    }

                    // 语料异质化（调参信号）：REST add 的 confidence 恒 0.5、无访问历史
                    // ——全同置信 + 零 recency 下加权因子是数学 no-op，`[search]` 开/关
                    // 的 A/B 读不出差异。按槽位确定性打散：confidence 0.4..0.9（PATCH），
                    // 每第 3 条触发一次读取（get 刷 last_accessed_at = recency 信号）。
                    // 并发化（每条内部保持 PATCH → GET 顺序）。
                    heterogenize_corpus(backend, &ids).await?;

                    if let Some(dir) = data_dir {
                        save_seed_map(dir, &ids)?;
                    }
                    ids
                }
            };
            None
        }
    };

    // warmup 收敛等待（--warmup-secs）：复用/播种两路径之后、首查询前。
    // 只有管线臂等（dream.encode 累计扫描数到目标）；记忆臂没有可等的
    // 对象——给了预算就明说一句，不静默忽略
    if warmup_secs > 0 {
        match sow {
            SowMode::Pipeline => {
                let target = pipe.as_ref().map(|p| p.segments.len()).unwrap_or(0);
                warmup_encode_converge(backend, warmup_secs, target).await?
            }
            SowMode::Memory => {
                eprintln!("{}", warmup_memory_note(warmup_secs));
            }
        }
    }

    // 逐查询打分（limit = max k；返回序即排名）。单查询 HTTP 400（tantivy
    // QueryParser 把自然问句里的 `10:30` 按 `字段:值` 解析等**查询语法类**
    // 失败，serve 端 400——见 error_response 的 is_query_syntax_error 分派）
    // 降级为 skip+计数——与转换器「不造假」哲学同构：
    // 不虚构零分读数、也不整体中止无报告；跳过项记 `dataset.skipped_queries`
    // + stderr 一行汇总（首条示例），不进 recall/MRR 分母。降级面最小：
    // **仅 400 一类**——连接错 / 5xx 等其余失败仍硬中断（eval 自起
    // serve，5xx = 自身缺陷，静默吞掉反而掩盖回归）。
    let max_k = *ks.last().unwrap();
    // QA 上下文口径提示：--k 最大值 < QA_CONTEXT_TOP
    // 时生成上下文只剩 max_k 条命中——缩水不静默（沿用 adopt_skip_note 的
    // note: 英文一行 stderr 先例；格式经 qa_context_narrowed_note 供测试
    // 锁）。--qa-bootstrap-context 开时不出——
    // 合并窗口口径本就变了（前置路可补足 top-5，「只剩 max_k 条」不再
    // 成立）；门条件只收窄触发面，旗标关路径零漂移
    if qa.is_some_and(|c| !c.bootstrap_context) && max_k < QA_CONTEXT_TOP {
        eprintln!("{}", qa_context_narrowed_note(max_k));
    }
    let mut scored: Vec<ScoredCase> = Vec::with_capacity(dataset.cases.len());
    // bisect 累计器（spec 2026-12-09-memory-bisect）：per as-of 点的
    // ScoredCase 集——循环后经 subset_metrics 聚合进报告 bisect 段
    let mut bisect_cases: Vec<(String, Vec<ScoredCase>)> =
        bisect.iter().map(|ts| (ts.clone(), Vec::new())).collect();
    let mut skipped_idx: Vec<usize> = Vec::new();
    // QA-judge 累计器：qa=None 时全零不动（零漂移）；qa_no_answer
    // = 缺 answer 查询数（T1 fix：skip 计数，不进 QA 分母）
    let mut qa_sum = 0.0f64;
    let mut qa_n = 0usize;
    let mut qa_fail = 0u32;
    let mut qa_no_answer = 0usize;
    // QA 生成空 content 重试后仍空的跳过计数（该问不进 QA
    // 分母——报告 n 相应减一；stderr 汇总行在循环后；fail-fast 崩整
    // 评测的跑数阻断修复）
    let mut qa_gen_empty = 0usize;
    // judge 空 content 重试后仍空的跳过计数（判分端点间歇抖动——该问不进
    // QA 分母，与生成空 content 同口径）
    let mut qa_judge_empty = 0usize;
    // answerer 生成的 usage 逐题累计（complete_with_usage；judge 沿
    // complete 不计量）——qa=None 时零累计不动（零漂移）
    let mut qa_prompt_tokens = 0u64;
    let mut qa_completion_tokens = 0u64;
    // per-subset QA 分桶累计器（(sum, n)）——随 qa 恒出
    //（--qa-judge 开即 Some：分层是报告面 additive 键，base/rerank 臂无
    // 日期前缀也拿得到 cat2 对照；日期前缀才归 --qa-context-date 控）
    let mut qa_by_subset: Option<BTreeMap<String, (f64, usize)>> = qa.map(|_| BTreeMap::new());
    // --qa-context-sweep 的 per-k 累计器（(sum, n)）——旗标关恒 None
    // 零漂移；开 = 主链读数只反映首值（基线 k），sweep 段承载全曲线
    let mut qa_sweep: Option<BTreeMap<usize, (f64, usize)>> =
        qa.and_then(|c| c.context_sweep.as_ref().map(|_| BTreeMap::new()));
    // 逐查询 QA 分数收集（与 by_subset 聚合同点——QA
    // 循环内逐查询 push；qa=None 时零 push，不进报告）
    let mut qa_per_query: Vec<PerQueryScore> = Vec::new();
    // transcript 通道命中累计（pipeline 臂的通道可观测信号——
    // 冒烟/消融跑数「通道非空」读数面，循环后 stderr 汇总行；memory 臂
    // 恒 0 不出，零漂移）
    let mut pipeline_hits = 0usize;
    // D 臂指针回溯计数（resolved = 指针解析且段在
    // covers；total = hits 总数）——循环后 stderr 汇总 + 报告溯源块；
    // 段打分轨（通道开）恒 0/0
    let mut pointer_resolved = 0usize;
    let mut pointer_total = 0usize;
    let mut search_ms: Vec<f64> = Vec::new();
    let mut total_ms: Vec<f64> = Vec::new();
    for (i, c) in dataset.cases.iter().enumerate() {
        let q_start = std::time::Instant::now();
        // pipeline 臂取数换 `/api/search` 完整响应（hits +
        // additive transcript_hits 两键一并；ranked = transcript_hits 段
        // session_id）；memory 臂沿 [`search_with_limit_graded`]（丢弃
        // transcript_hits——serve 端即使经 EXTRA_TOML 开了通道也不进
        // memory 打分，现行行为零漂移）。400 降级 / 其余硬失败两臂同口径。
        let search_start = std::time::Instant::now();
        let (hits, transcript_hits): (Vec<MemoryDto>, Vec<TranscriptHitDto>) = match sow {
            SowMode::Pipeline => {
                match backend
                    .search_hits_transcripts_graded(&c.query, None, None, max_k)
                    .await
                {
                    Ok(pair) => pair,
                    Err(SearchError::Http { status, .. })
                        if status == reqwest::StatusCode::BAD_REQUEST =>
                    {
                        skipped_idx.push(i);
                        continue;
                    }
                    Err(e) => {
                        return Err(anyhow::Error::from(e)
                            .context(format!("检索失败（query {:?}）", c.query)));
                    }
                }
            }
            SowMode::Memory => {
                match backend
                    .search_with_limit_graded(&c.query, None, None, max_k)
                    .await
                {
                    Ok(h) => (h, Vec::new()),
                    Err(SearchError::Http { status, .. })
                        if status == reqwest::StatusCode::BAD_REQUEST =>
                    {
                        skipped_idx.push(i);
                        continue;
                    }
                    Err(e) => {
                        return Err(anyhow::Error::from(e)
                            .context(format!("检索失败（query {:?}）", c.query)));
                    }
                }
            }
        };
        search_ms.push(search_start.elapsed().as_secs_f64() * 1000.0);
        pipeline_hits += transcript_hits.len();
        // QA-judge 链（--qa-judge）：嵌在逐查询循环内**串行**执行
        // （与打分循环同序——recency 回写时序不受 QA 流量扰动）。两类
        // 查询不进 QA 分母：①HTTP 400 skip（上方 continue）；②缺 answer
        //（数据本性，T1 fix——跳过 QA 链但检索打分照常，循环后计数行）。
        // 生成 = 检索 top-5 上下文 + 问题；judge = 问题/gold/生成答案 →
        // 严格 0/1。chat 调用失败硬中断（配置性失败不该静默记 0 分毒化
        // 读数）。
        if let Some(chat) = qa {
            if let Some(gold) = qa_answer_of(c) {
                // --qa-bootstrap-context（A3-1 消费层分层模拟）：开时
                // 主检索后追加两路 type 过滤检索（user/semantic 各 top-3），
                // 按 id 去重后前置于主路命中——QA 上下文与日期窗都吃
                // 合并后窗口（内部 take(QA_CONTEXT_TOP) 取前 5：前置路
                // 挤占主路 top-5 是分层调用的真实效果，语义本意；日期窗
                // 对合并窗口前 5 计算保持与上下文窗一致）；检索打分
                // ranked 仍走主路 hits（生成侧实验面与打分面解耦）；
                // 旗标关 = window 即主路 hits 切片（零新增 REST 调用，
                // 零漂移）
                let merged = if chat.bootstrap_context {
                    let boot = bootstrap_context_hits(backend, &c.query).await?;
                    Some(merge_bootstrap_hits(&boot, &hits))
                } else {
                    None
                };
                let window: &[MemoryDto] = merged.as_deref().unwrap_or(&hits);
                // --qa-context-graph：逐 personal scope 取 graph_hits
                //（每查询一次，k-sweep 各 k 复用同一块——臂间唯一差异
                // = 该块之有无）；失败硬中断（与 bootstrap 路同口径）
                let graph_block = if chat.context_graph {
                    qa_context_graph_block(&fetch_graph_hits(backend, &c.query).await?)
                } else {
                    String::new()
                };
                // k-sweep 臂（spec 2026-12-08-context-sweep）：同一命中集
                // 只变进上下文条数——sweep 关 = 单值 [context_top] 循环体
                // 恰为原行为（零漂移）；开 = 主链读数（score/per_query/
                // by_subset）只反映首值基线，全曲线在报告 context_sweep 段
                let sweep_vals: Vec<usize> = chat
                    .context_sweep
                    .clone()
                    .unwrap_or_else(|| vec![chat.context_top]);
                for &k in &sweep_vals {
                    let is_base = k == sweep_vals[0];
                    // 日期前缀直接读命中 DTO 的 occurred_at（旗标关 =
                    // qa_context 不取日期面，零额外调用）
                    // QA 上下文在 hits 窗后并入 transcript 块（原文
                    // 证据层与提炼层并列）。**段全文渲染模式下
                    // pipeline 臂正文换段全文**：按 hit 的
                    // session_id 从 PipelineSeed::content_of join（serve
                    // snippet 的 200 字符截断不再进上下文），渲染 eval 侧
                    // 构造（render 与 serve 同 EXTRA_TOML 同 mode，逐字一致）
                    // + 预算尾裁；memory 臂 pipe 恒 None → snippet 原样
                    // 中继（transcript_hits 恒空，路径不可达，零漂移）。
                    let mem_ctx = qa_context(window, chat.context_date, k);
                    let tr_ctx = qa_context_transcripts(
                        &transcript_hits,
                        k,
                        pipe.as_ref(),
                        chat.transcript_render,
                        chrono::Utc::now(),
                        chat.transcript_ctx_budget,
                    );
                    let mut ctx = match (mem_ctx.is_empty(), tr_ctx.is_empty()) {
                        (true, true) => String::new(),
                        (true, false) => tr_ctx,
                        (false, true) => mem_ctx,
                        (false, false) => format!("{mem_ctx}\n---\n{tr_ctx}"),
                    };
                    // graph_hits 独立上下文块追加在末位（非空才接 ---
                    // 分隔——空块零漂移）
                    if !graph_block.is_empty() {
                        if ctx.is_empty() {
                            ctx = graph_block.clone();
                        } else {
                            ctx = format!("{ctx}\n---\n{graph_block}");
                        }
                    }
                    // 生成切 complete_with_usage（judge 沿
                    // complete——8-token 判分不进计量口径）；usage 逐题累计进
                    // 报告 qa_judge.token_usage。生成经
                    // [`qa_generate`]（空 content 单问重试一次；重试仍空 →
                    // 该问跳过 QA 链——qa_gen_empty 计数、检索打分照常，
                    // 不炸整评测；非空 content 失败仍硬中断）
                    if let Some(completion) = qa_generate(&chat.client, &ctx, &c.query)
                        .await
                        .with_context(|| format!("QA 生成失败（query {:?}）", c.query))?
                    {
                        qa_prompt_tokens += completion.prompt_tokens;
                        qa_completion_tokens += completion.completion_tokens;
                        let generated = completion.content;
                        // 判分端点分离：LINGTAI_EVAL_JUDGE_TOML 配置时
                        // judge 走独立客户端（同模型偏差分离），缺席沿主客户端。
                        // 空正文单次重试，仍空 → 跳过该问判分（计数不炸整评测）
                        let judge = chat.judge_client.as_ref().unwrap_or(&chat.client);
                        let Some(verdict) = judge_complete(judge, &c.query, gold, &generated)
                            .await
                            .with_context(|| format!("judge 打分失败（query {:?}）", c.query))?
                        else {
                            if is_base {
                                qa_judge_empty += 1;
                            }
                            continue;
                        };
                        let (s, parsed) = parse_judge_form(&verdict, chat.judge_form.lenient());
                        // sweep per-k 累计（开才 Some；parse fail 计 0.0 与
                        // 主口径一致——读数不掺假即不删样本）
                        if let Some(m) = qa_sweep.as_mut() {
                            let e = m.entry(k).or_insert((0.0, 0usize));
                            e.0 += s;
                            e.1 += 1;
                        }
                        if is_base {
                            qa_sum += s;
                            qa_n += 1;
                            if !parsed {
                                qa_fail += 1;
                            }
                        }
                        // 与 by_subset 同点收集——idx =
                        // dataset.queries 下标（400-skip 在上方 continue，下标
                        // 缺席；parse fail 的 s 本就是 0.0——与总分同口径）；
                        // subset 原样记录（哨兵不滤——分母与 n 同口径，事后
                        // join 自行按 subset 值拆）
                        if is_base {
                            qa_per_query.push(PerQueryScore {
                                idx: i,
                                subset: c.subset.clone(),
                                score: s,
                            });
                        }
                        // by_subset 分桶（随 qa 恒出）；无 subset 查询
                        //（外部数据集缺省 = SUBSET_DEFAULT 哨兵）不进桶——总分母
                        // 照常含（分层是切面，不是替代读数）
                        if let Some(buckets) = qa_by_subset.as_mut()
                            && is_base
                            && c.subset != SUBSET_DEFAULT
                        {
                            let e = buckets.entry(c.subset.clone()).or_insert((0.0, 0usize));
                            e.0 += s;
                            e.1 += 1;
                        }
                        if is_base && qa_n.is_multiple_of(QA_PROGRESS_EVERY) {
                            eprintln!("{}", qa_progress_line(qa_n, dataset.cases.len()));
                        }
                    } else {
                        // 重试后仍空 content：跳过该问该 k 的 QA 链（judge 不
                        // 调用、usage 不累计、分母不含）——循环后 stderr 计数行
                        if is_base {
                            qa_gen_empty += 1;
                        }
                    }
                } // k-sweep 循环尾
            } else {
                qa_no_answer += 1;
            }
        }
        // pipeline 臂 gold = covers 相交段集
        // （[`pipeline_gold_segments`] 预映——subset_metrics 公式零改动
        // 复用，spec §2.2 确定性不经 `lt:t:` 指针）；ranked 按**通道
        // 开关自动选轨**：通道开（T/H 臂）=
        // transcript_hits 段 session_id（原文层检索读数）；通道关（D 臂）
        // = 蒸馏 hits 的 `lt:t:` 指针回溯（[`pipeline_pointer_ranked`]——
        // 蒸馏水位读数；无指针/他库段按未命中占位）。memory 臂沿 ids
        // 映射（现行零漂移）
        let (gold, ranked): (Vec<String>, Vec<String>) = match sow {
            SowMode::Pipeline => {
                let seed = pipe
                    .as_ref()
                    .expect("pipeline 臂恒持 PipelineSeed（播种分派同臂构造）");
                let gold_segs = pipeline_gold_segments(seed, &c.gold);
                if transcript_channel_on {
                    (
                        gold_segs,
                        transcript_hits
                            .iter()
                            .map(|h| h.session_id.clone())
                            .collect(),
                    )
                } else {
                    let ranked = pipeline_pointer_ranked(seed, &hits);
                    pointer_resolved += ranked
                        .iter()
                        .filter(|s| seed.covers.contains_key(*s))
                        .count();
                    pointer_total += hits.len();
                    (gold_segs, ranked)
                }
            }
            SowMode::Memory => (
                c.gold.iter().map(|&gi| ids[gi].clone()).collect(),
                hits.into_iter().map(|h| h.id).collect(),
            ),
        };
        scored.push(ScoredCase {
            idx: i,
            subset: c.subset.clone(),
            gold: gold.clone(),
            ranked,
        });
        // bisect 追检（spec 2026-12-09-memory-bisect）：memory 臂专用——
        // 逐 as-of 点重跑检索（until=ts 按发生时间过滤、缺值回落 created_at；
        // 播种不带发生时间，读数口径仍是「该时刻已存在」），ranked/gold 同
        // 主跑口径；400 skip 同款降级（bisect 点 ts 非法时该点该问跳过）
        if sow == SowMode::Memory && !bisect.is_empty() {
            for (bi, ts) in bisect.iter().enumerate() {
                match backend.search_until_graded(&c.query, max_k, ts).await {
                    Ok(h) => {
                        let ranked: Vec<String> = h.into_iter().map(|m| m.id).collect();
                        bisect_cases[bi].1.push(ScoredCase {
                            idx: i,
                            subset: c.subset.clone(),
                            gold: gold.clone(),
                            ranked,
                        });
                    }
                    Err(SearchError::Http { status, .. })
                        if status == reqwest::StatusCode::BAD_REQUEST =>
                    {
                        continue;
                    }
                    Err(e) => {
                        return Err(anyhow::Error::from(e).context(format!(
                            "bisect 检索失败（query {:?}，until {ts}）",
                            c.query
                        )));
                    }
                }
            }
        }
        total_ms.push(q_start.elapsed().as_secs_f64() * 1000.0);
    }
    if !skipped_idx.is_empty() {
        eprintln!(
            "{}",
            skip_summary_line(skipped_idx.len(), &dataset.cases[skipped_idx[0]].query)
        );
    }
    // 缺 answer 的 QA skip 计数：检索打分照常，仅 QA 链
    // 按查询跳过——stderr 一行，不静默缩分母
    if qa.is_some() && qa_no_answer > 0 {
        eprintln!("{}", qa_skip_line(qa_no_answer));
    }
    // QA 生成空 content 跳过计数：重试一次后仍空正文的查询
    // 数——该问不进 QA 分母（报告 n 减一），不炸整评测；stderr 一行，
    // 不静默缩分母（qa_gen_empty_skip_line）
    if qa.is_some() && qa_gen_empty > 0 {
        eprintln!("{}", qa_gen_empty_skip_line(qa_gen_empty));
    }
    // judge 空 content 跳过计数（判分端点间歇抖动，重试后仍空）——
    // 同款分母透明（judge_empty_skip_line）
    if qa.is_some() && qa_judge_empty > 0 {
        eprintln!("{}", judge_empty_skip_line(qa_judge_empty));
    }
    // transcript 通道命中汇总：pipeline 臂的「通道非空」可观测
    // 信号（recall 数字之外的冒烟/消融读数面）；memory 臂恒 0 不出
    if sow == SowMode::Pipeline {
        eprintln!("{}", pipeline_hits_line(pipeline_hits, dataset.cases.len()));
    }
    // 指针回溯汇总：D 形态（pipeline + 通道关）的
    // 回溯命中/占位计数——「回溯非空 + 占位可见」不静默（段打分轨恒
    // 0/0 不出；memory 臂不属 pipeline 不出）
    if sow == SowMode::Pipeline && !transcript_channel_on {
        eprintln!(
            "{}",
            pipeline_pointer_line(
                pointer_resolved,
                pointer_total - pointer_resolved,
                dataset.cases.len()
            )
        );
    }

    // 顺带断言：任一词法查询 + `team:*` 前缀 → 命中全部
    // 落 team 子树（synth 路径语料四槽轮转保证非空，断言含非空）；
    // 外部数据集无 lexical 子集时探针退用首条**未跳过**查询（400 语法类
    // 查询重放必再 400——不能作探针，否则误报 FAIL），只断「有命中时无
    // 越界」——空命中是 n/a 信息而非 FAIL（probe_hits 记
    // 命中数）。pipeline 臂无 memory 语料（段不打 scope），探针
    // 无从断言 → 直呈 (true, 0)，展示层 n/a（空命中 ≠ 越界泄漏）
    let not_skipped = |i: usize| !skipped_idx.contains(&i);
    let lexical_probe = dataset
        .cases
        .iter()
        .enumerate()
        .find(|(i, c)| c.subset == SUBSET_LEXICAL && not_skipped(*i))
        .map(|(_, c)| c);
    let probe = lexical_probe.or_else(|| {
        dataset
            .cases
            .iter()
            .enumerate()
            .find(|(i, _)| not_skipped(*i))
            .map(|(_, c)| c)
    });
    let (scope_prefix_ok, probe_hits) = match (probe, sow) {
        (_, SowMode::Pipeline) => (true, 0),
        (Some(c), SowMode::Memory) => match backend
            .search_with_limit(&c.query, None, Some("team:*"), 20)
            .await
        {
            Ok(hits) => {
                let scopes: Vec<&str> = hits.iter().map(|h| h.scope.as_str()).collect();
                scope_probe_verdict(lexical_probe.is_some(), &scopes)
            }
            Err(_) => (false, 0),
        },
        (None, SowMode::Memory) => (true, 0),
    };

    // 逐题明细落盘：调用方给了路径才写，报告不受影响
    if let Some(path) = retrieval_dump {
        write_retrieval_dump(path, &scored)?;
    }

    // 向量行数（embedding 态读数有效性的旁证）
    let vectors = fetch_vectors(backend).await;

    // 两子集分列 + 全量（改写子集 = 混合增益的度量面；分列按
    // 子集名匹配——外部数据集的自定义子集名仅计入 all）
    let to_owned = |v: Vec<&ScoredCase>| -> Vec<ScoredCase> {
        v.into_iter()
            .map(|c| ScoredCase {
                idx: c.idx,
                subset: c.subset.clone(),
                gold: c.gold.clone(),
                ranked: c.ranked.clone(),
            })
            .collect()
    };
    let lexical = to_owned(
        scored
            .iter()
            .filter(|c| c.subset == SUBSET_LEXICAL)
            .collect(),
    );
    let paraphrase = to_owned(
        scored
            .iter()
            .filter(|c| c.subset == SUBSET_PARAPHRASE)
            .collect(),
    );
    let all = to_owned(scored.iter().collect());

    Ok(EvalReport {
        suite: String::new(), // 调用方回填（ReportOrigin）
        seed: 0,
        adopt,
        mode: mode.to_string(),
        queries: dataset.cases.len(),
        corpus: dataset.memories.len(),
        vectors,
        k: ks.to_vec(),
        subsets: Subsets {
            lexical: subset_metrics(&lexical, ks),
            paraphrase: subset_metrics(&paraphrase, ks),
            all: subset_metrics(&all, ks),
        },
        scope_prefix_ok,
        probe_hits,
        dataset: DatasetInfo {
            source: source.to_string(),
            // 格式溯源由 run 层按 ReportOrigin 回填（本层无格式上下文；
            // suite 与直调路径保持 None → 键不出现，缺省报告零漂移）
            format: None,
            memories: dataset.memories.len(),
            queries: dataset.cases.len(),
            subsets: subset_names(dataset),
            skipped_queries: skipped_idx.len() as u32,
        },
        // （M98）延迟摘要：samples = 进打分的查询数（400 skip 不计）；
        // 零样本（全 skip）→ None → 键不出现
        latency: (!search_ms.is_empty()).then(|| {
            let mut s = search_ms.clone();
            s.sort_by(f64::total_cmp);
            let mut t = total_ms.clone();
            t.sort_by(f64::total_cmp);
            LatencyMetrics {
                search_p50_ms: percentile(&s, 0.50),
                search_p95_ms: percentile(&s, 0.95),
                search_p99_ms: percentile(&s, 0.99),
                total_p50_ms: percentile(&t, 0.50),
                samples: s.len(),
            }
        }),
        // bisect 读数段（spec 2026-12-09-memory-bisect）：旗标关 None；
        // per as-of 点 subset_metrics 聚合 + 相邻 delta + 噪声带标注
        bisect: (!bisect.is_empty()).then(|| metrics::bisect_points(&bisect_cases, ks)),
        // QA-judge 读数：旗标关 → None → 键不出现；n=0（qa 开而
        // 全部查询 skip/缺 answer）不除零，score 0.0 + n=0 如实呈现。
        // by_subset：随 --qa-judge 恒出（qa 开即 Some——
        // 空桶 Some({}) 如实呈现，开而无 subset 查询是数据事实）。
        // per_query（opt-in）：仅 --qa-judge
        // --qa-per-query 双开才 Some（收集链恒收集不动——门在构造/
        // 序列化侧，Vec 移入 Option 零拷贝）；仅 --qa-judge = None →
        // 键不出现。
        // bootstrap_context：旗标开才 Some(true)——additive 溯源
        // 键，关 = 键不出现（报告逐字节零漂移）
        qa_judge: qa.map(|chat| QaJudgeMetrics {
            score: if qa_n > 0 { qa_sum / qa_n as f64 } else { 0.0 },
            n: qa_n,
            judge_parse_fail: qa_fail,
            judge_model: chat.judge_model.clone(),
            per_query: chat.per_query.then_some(qa_per_query),
            by_subset: qa_by_subset.map(|buckets| {
                buckets
                    .into_iter()
                    .map(|(name, (sum, n))| {
                        (
                            name,
                            SubsetQa {
                                score: if n > 0 { sum / n as f64 } else { 0.0 },
                                n,
                            },
                        )
                    })
                    .collect()
            }),
            bootstrap_context: chat.bootstrap_context.then_some(true),
            context_graph: chat.context_graph.then_some(true),
            // k-sweep 曲线（旗标开才 Some；主链 score 上面只反映首值基线）
            context_sweep: chat.context_sweep.as_ref().map(|_| {
                report::context_sweep_points(qa_sweep.as_ref().unwrap_or(&Default::default()))
            }),
            // 两 additive 键：judge_form 恒 strict_0_1（qa 开即出——
            // 判分形态溯源）；token_usage = answerer 生成累计（judge 判分
            // 沿 complete 不计量）
            judge_form: qa.map(|q| q.judge_form.report_key()),
            token_usage: qa.map(|_| TokenUsage {
                prompt_tokens: qa_prompt_tokens,
                completion_tokens: qa_completion_tokens,
            }),
        }),
        // pipeline：pipeline 臂的打分轨/段数/回溯
        // 计数溯源块——13 臂消融账本的读数防混锚（memory 臂 None →
        // 键不出现，缺省报告逐字节零漂移）
        pipeline: match sow {
            SowMode::Memory => None,
            SowMode::Pipeline => Some(PipelineInfo {
                scoring: if transcript_channel_on {
                    "segments"
                } else {
                    "pointers"
                },
                segments: pipe.as_ref().map(|p| p.segments.len()).unwrap_or(0),
                pointer_resolved,
                pointer_unresolved: pointer_total - pointer_resolved,
                // 宽预算才出键（缺省 16_000 臂键
                // 缺席——报告形态零漂移）
                transcript_ctx_budget: qa
                    .map(|q| q.transcript_ctx_budget)
                    .filter(|b| *b != QA_TRANSCRIPT_CTX_BUDGET_TOKENS),
            }),
        },
    })
}

// ---- 并发播种 / 异质化、seed-map、warmup 收敛 ----

/// 全流程：起临时 serve → 评测 → 全清（含失败路径；tempdir 随 work drop）。
/// 数据集由调用方构造（synth [`gen_dataset`] / 外部 [`parse_dataset_file`]
/// 二选一）；`origin` 回填报告溯源（suite/seed/dataset.source，
/// 见 [`ReportOrigin`]）。serve 子进程 = 自身二进制（生产路径零漂移）；
/// 测试注入见 [`run_eval_with_bin`]。`data_dir`（--data-dir）给出时
/// 作为 serve 数据目录（跨臂复用预热库，跑完不删）；`warmup_secs` 见
/// [`warmup_encode_converge`]；`qa`（--qa-judge）见 [`eval_body`]。
#[allow(clippy::too_many_arguments)]
async fn run_eval(
    dataset: &Dataset,
    origin: &ReportOrigin,
    ks: &[usize],
    embedding: Option<(&str, &str)>,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
    sow: SowMode,
    transcript_channel_on: bool,
    bisect: &[String],
    retrieval_dump: Option<&Path>,
) -> Result<EvalReport> {
    let bin: PathBuf = std::env::current_exe().context("定位 lingtai 二进制")?;
    run_eval_with_bin(
        &bin,
        dataset,
        origin,
        ks,
        embedding,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa,
        sow,
        transcript_channel_on,
        bisect,
        retrieval_dump,
    )
    .await
}

/// [`run_eval`] 的二进制注入形态：serve 子进程路径由调用方
/// 给出——生产走 [`run_eval`]（current_exe）；单元测试内 current_exe 是
/// libtest 壳非 CLI，注入真二进制以复用同一评测全流程。
#[allow(clippy::too_many_arguments)]
async fn run_eval_with_bin(
    bin: &Path,
    dataset: &Dataset,
    origin: &ReportOrigin,
    ks: &[usize],
    embedding: Option<(&str, &str)>,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
    sow: SowMode,
    transcript_channel_on: bool,
    bisect: &[String],
    retrieval_dump: Option<&Path>,
) -> Result<EvalReport> {
    let work = tempfile::tempdir()?;
    // --data-dir 分派：给出时数据目录 = 该路径（不存在先建；跑完不删
    // ——cfg/log 仍走临时 work 照删，仅持久库不删）；缺省 work/data 临时
    // 态随 work 全清（零漂移）。**PG 形态（--pg-dsn，2026-11-25）**：库
    // 即 DSN 所指（持久性由 PG 库天然承载），serve 数据目录用临时态——
    // 评测库的生命周期与 sqlite --data-dir 不同，复用语义见 eval_body 的
    // PG 空库守卫（每臂独立 database）。
    let data_root = match (&data_dir, &pg_dsn) {
        (Some(p), _) => {
            std::fs::create_dir_all(p)
                .with_context(|| format!("创建 --data-dir 失败（{}）", p.display()))?;
            p.to_path_buf()
        }
        (None, Some(_)) => work.path().join("data"),
        (None, None) => work.path().join("data"),
    };
    let cfg_path = work.path().join("eval-serve.toml");
    let log_path = work.path().join("serve.log");
    let (mut child, backend) = spawn_serve(bin, &cfg_path, &log_path, |port| {
        Ok(std::fs::write(
            &cfg_path,
            serve_toml(&data_root, port, embedding, pg_dsn),
        )?)
    })
    .await?;
    let mode = match embedding {
        Some((_, m)) => format!("embedding({m})"),
        None => "bm25".to_string(),
    };
    let source = match origin {
        ReportOrigin::Synth { .. } => "synth",
        ReportOrigin::External { path, .. } => path.as_str(),
    };
    let res = eval_body_sow(
        &backend,
        dataset,
        source,
        ks,
        &mode,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa,
        sow,
        transcript_channel_on,
        bisect,
        retrieval_dump,
    )
    .await;
    shutdown_child(&mut child).await;
    let mut report = res?;
    match origin {
        ReportOrigin::Synth { suite, seed } => {
            report.suite = suite.clone();
            report.seed = *seed;
        }
        ReportOrigin::External { .. } => {
            report.suite = "external".to_string();
            report.seed = 0;
        }
    }
    // dataset.format 溯源键回填（装载格式串；suite 路径 None 键不
    // 出现）——与 suite/seed 同点的 ReportOrigin 回填面
    if let ReportOrigin::External { format, .. } = origin {
        report.dataset.format = format.clone();
    }
    Ok(report)
}

// ---- 表格输出 ----
