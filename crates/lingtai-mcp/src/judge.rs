//! 写入面置信度判定：客户端自报的 `confidence` 不采信——判定器在场取
//! 模型判定分，缺席取缺省 [`DEFAULT_ADD_CONFIDENCE`]；判定失败由调用方
//! fail-closed（留待审、不自动批）。
//!
//! 配置缺省开（`[governance] judge_confidence`，需 `[llm.chat]` 在场）；
//! 注入经 [`crate::direct::DirectBackend::with_judge`]（extractor 同款
//! builder）。端口是 trait——测试注入确定性判定器，不依赖真模型；模型
//! 判定器的提示词 / 解析行为证据见 docs/testing.md。

use lingtai_llm::ChatClient;

/// 无判定器 / 判定失败时的落库置信度（写入面既有缺省值）。
pub const DEFAULT_ADD_CONFIDENCE: f64 = 0.5;

/// 判定输入：待写入记忆的类型 / 标题 / 正文。
#[derive(Debug, Clone, Copy)]
pub struct JudgeInput<'a> {
    pub type_: &'a str,
    pub title: Option<&'a str>,
    pub body: &'a str,
}

/// 置信度判定端口：写入面落库前求置信度（0..=1）。Err = 判定失败，
/// 调用方 fail-closed。
#[async_trait::async_trait]
pub trait ConfidenceJudge: Send + Sync {
    async fn judge(&self, input: &JudgeInput<'_>) -> anyhow::Result<f64>;
}

/// 送判正文上限（字符数）：超长正文截断送判——置信度看表述可靠性，
/// 前段足以下判，避免长文本的整段 token 开销。
const JUDGE_INPUT_MAX_CHARS: usize = 4000;

/// 判定调用输出 token 上限：正文只有一个小 JSON 对象，余量留给思维链
/// 模型的推理 token——它计入输出上限，挤占后正文被截断、判定失败。
const JUDGE_MAX_TOKENS: u32 = 4096;

/// 模型判定器：持独立 ChatClient 实例（超时收紧由构造方负责——
/// AddExtractor 先例）。
pub struct LlmConfidenceJudge {
    chat: ChatClient,
}

impl LlmConfidenceJudge {
    pub fn new(chat: ChatClient) -> Self {
        Self { chat }
    }
}

#[async_trait::async_trait]
impl ConfidenceJudge for LlmConfidenceJudge {
    /// 容错矩阵：裸数值 / `{"confidence": 数值}`（数值串亦可）/ 带代码
    /// 围栏的上述形态 → 分值（越界钳 [0,1]）；其余输出 → Err。
    async fn judge(&self, input: &JudgeInput<'_>) -> anyhow::Result<f64> {
        let raw = self
            .chat
            .complete(
                JUDGE_SYSTEM_PROMPT,
                &judge_user_prompt(input),
                JUDGE_MAX_TOKENS,
            )
            .await?;
        parse_score(&raw)
    }
}

/// 经共享判定槽求置信度：槽内无判定器 → 缺省分（与无判定器的新增写入
/// 同语义）；判定器在场取其分，其失败连根因上抛（告警由调用方打）。
pub(crate) async fn slot_judge(
    slot: &crate::direct::JudgeSlot,
    input: &JudgeInput<'_>,
) -> anyhow::Result<f64> {
    match crate::direct::slot_take(slot) {
        Some(judge) => judge.judge(input).await,
        None => Ok(DEFAULT_ADD_CONFIDENCE),
    }
}

const JUDGE_SYSTEM_PROMPT: &str = "你是记忆库的置信度评估器。评估给定记忆内容的可靠程度，输出 0 到 1 之间的置信度（保留两位小数）。\
评分只看文本本身：\n\
- 0.90–1.00：明确的事实或结论，表述具体、自洽、可直接验证；\n\
- 0.70–0.89：内容具体且大概率成立，只是没有给出处或细节——缺依据不等于不可信，不要因此降到 0.70 以下；\n\
- 0.50–0.69：说话人自己标记了不确定性——推测、传闻或条件（如「据说」「可能」「听某人说」「如果是 A 就 B」；supposedly、probably、may、might、rumor 同判）；\n\
- 0.30–0.49：主观判断、情绪化或贬损性表述（如「难用」「烂」「灾难」，或「大家都觉得」「人人都抱怨」这类无来源的群体声称）、来源不明；叙事里混有这类无法核验的主观成分时同样降到这一档；\n\
- 0.00–0.29：自相矛盾、明显错误或无法理解。自相矛盾指同一条内对同一事实给出互斥的说法（哪怕其余部分写得再具体），属硬伤，整条按此档计。\n\
内容重要或写得好不等于可信；空泛、含糊、绝对化的断言应降低评分。\
只输出一个 JSON 对象，形如 {\"confidence\": 0.75}，不要输出其他文字。";

fn judge_user_prompt(input: &JudgeInput<'_>) -> String {
    let mut body: String = input.body.chars().take(JUDGE_INPUT_MAX_CHARS).collect();
    if input.body.chars().count() > JUDGE_INPUT_MAX_CHARS {
        body.push_str("\n……（正文过长，已截断）");
    }
    let title = input
        .title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("无");
    format!("记忆类型：{}\n标题：{}\n正文：\n{body}", input.type_, title)
}

/// 解析模型输出 → 置信度分（纯函数便于测试）。严格式：只认裸数值与
/// 带 `confidence` 键的 JSON 对象——话痨 / 拒答文本一律 Err（调用方
/// fail-closed），不做「抓第一个数字」的宽松猜测。
fn parse_score(raw: &str) -> anyhow::Result<f64> {
    let unfenced = crate::extract::strip_code_fence(raw.trim());
    let num = |v: &serde_json::Value| -> Option<f64> {
        match v {
            serde_json::Value::Number(n) => n.as_f64(),
            serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    };
    let score = match serde_json::from_str::<serde_json::Value>(unfenced) {
        Ok(serde_json::Value::Number(n)) => n
            .as_f64()
            .filter(|x| x.is_finite())
            .ok_or_else(|| anyhow::anyhow!("confidence judge: 非有限数值"))?,
        Ok(serde_json::Value::Object(o)) => o
            .get("confidence")
            .and_then(num)
            .filter(|x| x.is_finite())
            .ok_or_else(|| anyhow::anyhow!("confidence judge: 响应缺 confidence 数值键"))?,
        Ok(_) | Err(_) => anyhow::bail!("confidence judge: 响应不是数值或 JSON 对象"),
    };
    Ok(score.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn parse_score_accepts_bare_json_and_fenced_forms() {
        assert!(close(parse_score("0.83").unwrap(), 0.83));
        assert!(close(parse_score(" 0.7\n").unwrap(), 0.7));
        assert!(close(parse_score(r#"{"confidence": 0.91}"#).unwrap(), 0.91));
        assert!(
            close(parse_score(r#"{"confidence": "0.4"}"#).unwrap(), 0.4),
            "数值串"
        );
        assert!(
            close(
                parse_score("```json\n{\"confidence\": 0.66}\n```").unwrap(),
                0.66
            ),
            "带围栏"
        );
    }

    #[test]
    fn parse_score_clamps_out_of_range() {
        assert_eq!(parse_score("1.2").unwrap(), 1.0);
        assert_eq!(parse_score("-0.3").unwrap(), 0.0);
    }

    #[test]
    fn parse_score_rejects_non_numeric_output() {
        for bad in [
            "抱歉，我无法判断这条记忆。",
            r#"{"score": 0.8}"#,
            r#"{"confidence": "高"}"#,
            r#""0.8""#,
            "[0.8]",
            "",
        ] {
            assert!(parse_score(bad).is_err(), "{bad:?} 应报错");
        }
    }

    #[test]
    fn user_prompt_carries_fields_and_truncates_long_body() {
        let long = "字".repeat(5000);
        let input = JudgeInput {
            type_: "semantic",
            title: Some(" 网关超时 "),
            body: &long,
        };
        let prompt = judge_user_prompt(&input);
        assert!(prompt.contains("记忆类型：semantic"));
        assert!(prompt.contains("标题：网关超时"), "标题去首尾空白");
        assert!(prompt.contains("已截断"), "超长正文标注截断");
        assert!(prompt.contains(&"字".repeat(4000)));
        assert!(!prompt.contains(&"字".repeat(4001)), "截断在上限处");
        // 无标题回落「无」；短正文不截断
        let short = judge_user_prompt(&JudgeInput {
            type_: "episodic",
            title: None,
            body: "短正文",
        });
        assert!(short.contains("标题：无"));
        assert!(!short.contains("已截断"));
    }

    // —— 真模型多采样矩阵门（不入常规测试跑；取数用法见 docs/testing.md
    //    的置信度判定多采样矩阵小节）——

    /// 门条目行：`tests/fixtures/judge-gate-items.jsonl` 的数据行（首行是
    /// 计划头，按「有无 id 键」区分）。
    #[derive(Debug, serde::Deserialize)]
    struct GateItem {
        id: String,
        lang: String,
        band: u8,
        #[serde(rename = "type")]
        type_: String,
        #[serde(default)]
        title: Option<String>,
        body: String,
    }

    /// 条目集结构守卫：入库的门条目必须良构——计划头给每档每语种的
    /// 目标条数，数据行字段合法、id 唯一、条数达标。真模型取数前的机械前置。
    #[test]
    fn judge_gate_items_fixture_is_well_formed() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("judge-gate-items.jsonl");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("条目集文件应存在：{}：{e}", path.display()));
        let mut lines = raw.lines();
        let header: serde_json::Value =
            serde_json::from_str(lines.next().expect("首行（计划头）存在")).expect("计划头是 JSON");
        let per_band = header.get("per_band").expect("计划头带 per_band");
        let targets: std::collections::HashMap<&str, usize> = ["zh", "en"]
            .into_iter()
            .map(|lang| {
                (
                    lang,
                    per_band
                        .get(lang)
                        .and_then(|v| v.as_u64())
                        .unwrap_or_else(|| panic!("计划头 per_band.{lang} 应为条数数字"))
                        as usize,
                )
            })
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut counts: std::collections::HashMap<(String, u8), usize> =
            std::collections::HashMap::new();
        for (idx, line) in lines.enumerate() {
            let lineno = idx + 2;
            let item: GateItem = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("第 {lineno} 行应是完整条目：{e}"));
            assert!(!item.id.trim().is_empty(), "第 {lineno} 行 id 非空");
            assert!(
                seen.insert(item.id.clone()),
                "id 唯一：{}（第 {lineno} 行）",
                item.id
            );
            assert!(
                matches!(item.lang.as_str(), "zh" | "en"),
                "lang ∈ {{zh, en}}：{}（第 {lineno} 行）",
                item.id
            );
            assert!(
                (1..=5).contains(&item.band),
                "band ∈ 1..=5：{}（第 {lineno} 行）",
                item.id
            );
            assert!(
                !item.type_.trim().is_empty(),
                "type 非空：{}（第 {lineno} 行）",
                item.id
            );
            let body_chars = item.body.chars().count();
            assert!(
                !item.body.trim().is_empty() && body_chars <= 4000,
                "body 非空且 ≤ 4000 字符：{}（{body_chars} 字符，第 {lineno} 行）",
                item.id
            );
            *counts.entry((item.lang, item.band)).or_default() += 1;
        }
        for lang in ["zh", "en"] {
            for band in 1..=5u8 {
                let want = targets[lang];
                let got = counts.get(&(lang.to_owned(), band)).copied().unwrap_or(0);
                assert!(
                    got >= want,
                    "{lang} 档 {band} 条数 {got} 应不小于目标 {want}"
                );
            }
        }
    }

    /// 真模型多采样矩阵门：走生产同款取分路径（`ChatClient` +
    /// [`LlmConfidenceJudge`]）对条目集逐条逐次采样，一行一条 JSON 追加写
    /// OUT；`Err` 原样入行不重试（fail-closed 比例本身就是读数）。
    #[tokio::test]
    #[ignore = "真模型门：需 LINGTAI_JUDGE_GATE_* 环境变量与可达模型，用法见 docs/testing.md"]
    async fn confidence_judge_behavior_matrix() {
        let base_url = std::env::var("LINGTAI_JUDGE_GATE_BASE_URL").ok();
        let model = std::env::var("LINGTAI_JUDGE_GATE_MODEL").ok();
        let items_path = std::env::var("LINGTAI_JUDGE_GATE_ITEMS").ok();
        let out_path = std::env::var("LINGTAI_JUDGE_GATE_OUT").ok();
        let samples = std::env::var("LINGTAI_JUDGE_GATE_SAMPLES")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok());
        let (Some(base_url), Some(model), Some(items_path), Some(out_path), Some(samples)) =
            (base_url, model, items_path, out_path, samples)
        else {
            eprintln!("skip-warn: LINGTAI_JUDGE_GATE_* 环境变量未配齐，门钩子不跑");
            return;
        };
        let enable_thinking = match std::env::var("LINGTAI_JUDGE_GATE_THINKING").ok().as_deref() {
            Some("off") => Some(false),
            _ => None,
        };
        let api_key = std::env::var("LINGTAI_JUDGE_GATE_API_KEY")
            .ok()
            .filter(|s| !s.is_empty());
        let cfg = lingtai_llm::ChatCfg {
            base_url,
            model,
            api_key,
            enable_thinking,
            timeout_secs: Some(300),
        };
        let chat = lingtai_llm::ChatClient::new(&cfg).expect("构造 ChatClient");
        let judge = LlmConfidenceJudge::new(chat);
        let raw = std::fs::read_to_string(&items_path).expect("读门条目集");
        let items: Vec<GateItem> = raw
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| {
                let v: serde_json::Value = serde_json::from_str(line).expect("条目集行是 JSON");
                v.get("id")?; // 计划头行没有 id 键，跳过
                Some(serde_json::from_value::<GateItem>(v).expect("条目行反序列化"))
            })
            .collect();
        assert!(!items.is_empty(), "门条目集为空");
        use std::io::Write as _;
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&out_path)
            .unwrap_or_else(|e| panic!("打开 OUT 文件 {out_path}：{e}"));
        let total = items.len() as u32 * samples;
        let mut done: u32 = 0;
        for item in &items {
            for sample in 1..=samples {
                let input = JudgeInput {
                    type_: &item.type_,
                    title: item.title.as_deref(),
                    body: &item.body,
                };
                let started = std::time::Instant::now();
                let (ok, score, error) = match judge.judge(&input).await {
                    Ok(s) => (true, Some(s), None),
                    Err(e) => {
                        let msg: String = format!("{e:#}").chars().take(200).collect();
                        (false, None, Some(msg))
                    }
                };
                let millis = started.elapsed().as_millis() as u64;
                let row = serde_json::json!({
                    "id": item.id,
                    "lang": item.lang,
                    "band": item.band,
                    "sample": sample,
                    "ok": ok,
                    "score": score,
                    "error": error,
                    "millis": millis,
                });
                writeln!(out, "{row}").expect("写 OUT 行");
                out.flush().expect("刷 OUT");
                done += 1;
                if done.is_multiple_of(10) {
                    eprintln!("[judge-gate] {done}/{total} 次调用完成");
                }
            }
        }
        eprintln!("[judge-gate] 全部 {total} 次调用完成，OUT={out_path}");
    }
}
