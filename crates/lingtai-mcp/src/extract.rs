//! 写入面原子化抽取（R4-D1，M102）：`memory_add` 长文本 → N 条自包含
//! 原子事实。**拆分非覆盖**（round3「只 ADD」哲学）——产物逐条走既有
//! pending/auto-approve 门，原文行不落库；解析失败/有效事实 <2 条由
//! 调用方回退原文单条（fail-open，`trigger_dropped` 先例哲学）。
//!
//! 配置缺省关（`[governance] extract_on_add = false`）= 零行为零漂移；
//! 注入经 [`crate::direct::DirectBackend::with_extractor`]（builder，
//! serve 组合根消费——query_rewriter 双重闸先例）。

use lingtai_llm::ChatClient;
use serde_json::Value;

/// 抽取阈值配置（`[governance]` extract_* 三键的运行态投影）。
#[derive(Debug, Clone)]
pub struct ExtractCfg {
    /// 触发下限：body 字符数（`chars().count()`，中文场景按字符）
    /// 低于此值原文直通不调 LLM。
    pub min_chars: usize,
    /// 单次抽取条目上限：LLM 返回超限截断前 N 条（话痨防御不报错）。
    pub max_items: usize,
}

/// 单条抽取产物（LLM JSON 数组元素投影；字段容错见 [`AddExtractor::extract`]）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedFact {
    pub body: String,
    pub title: Option<String>,
    /// 五型枚举串；未知/缺失 = None（调用方回退原 req.type_）。
    pub type_: Option<String>,
    pub tags: Vec<String>,
}

/// 写入面抽取器：持独立 ChatClient 实例（超时收紧由构造方负责——
/// query_rewriter 先例）；计量经 LlmMeter 进程级全局自动覆盖。
pub struct AddExtractor {
    chat: ChatClient,
    cfg: ExtractCfg,
}

impl AddExtractor {
    pub fn new(chat: ChatClient, cfg: ExtractCfg) -> Self {
        Self { chat, cfg }
    }

    /// 抽取门：body 字符数达 [`ExtractCfg::min_chars`] 才值得一次 LLM 调用。
    pub fn should_extract(&self, body: &str) -> bool {
        should_extract_chars(body, self.cfg.min_chars)
    }

    /// LLM 拆解长文本为原子事实。容错矩阵：非 JSON / JSON 非数组 →
    /// Err（调用方回退原文）；条目 body 空白丢弃；title 非 str → None；
    /// type 未知串 → None（调用方回退原 req.type_）；tags 非 str 元素
    /// 忽略；超 [`ExtractCfg::max_items`] 截断。
    pub async fn extract(&self, body: &str) -> anyhow::Result<Vec<ExtractedFact>> {
        let raw = self
            .chat
            .complete(EXTRACT_SYSTEM_PROMPT, &extract_user_prompt(body), 2048)
            .await?;
        parse_facts(&raw, self.cfg.max_items)
    }
}

const EXTRACT_SYSTEM_PROMPT: &str = "你是记忆库的原子事实抽取器。把输入文本拆解为若干条独立的原子事实，规则：\
每条事实自包含（不依赖其他条目即可理解）、可独立检索与验证、只陈述单一事实；\
不要改写事实内容，不要添加原文没有的信息，不要合并多个事实；\
输出严格的 JSON 数组，每个元素形如 {\"body\":\"事实正文\",\"title\":\"≤20字小标题\",\"type\":\"semantic|episodic|procedural|feedback|user\",\"tags\":[\"标签\"]}；\
type 按语义选：知识结论=semantic、事件经过=episodic、操作步骤=procedural、经验教训=feedback、用户偏好=user；\
只输出 JSON 数组，不要输出任何其他文字。";

/// 抽取门纯函数（[`AddExtractor::should_extract`] 委托面，测试直调）。
fn should_extract_chars(body: &str, min_chars: usize) -> bool {
    body.chars().count() >= min_chars
}

fn extract_user_prompt(body: &str) -> String {
    format!("请把以下文本拆解为原子事实：\n\n{body}")
}

/// 解析 LLM 输出 → 产物数组（纯函数便于测试；[`AddExtractor::extract`]
/// 容错矩阵的落点）。
fn parse_facts(raw: &str, max_items: usize) -> anyhow::Result<Vec<ExtractedFact>> {
    // LLM 可能裹 ```json 围栏——剥围栏后解析（audit verdict 同款宽容）
    let trimmed = raw.trim();
    let unfenced = strip_code_fence(trimmed);
    let arr: Value = serde_json::from_str(unfenced)
        .map_err(|e| anyhow::anyhow!("extract_on_add: 响应非合法 JSON：{e}"))?;
    let items = arr
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("extract_on_add: 响应非 JSON 数组"))?;
    let mut out = Vec::new();
    for item in items {
        if out.len() >= max_items {
            break;
        }
        // body 空白丢弃（无效条目不占名额面之外的事实位）
        let Some(body) = item
            .get("body")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        let type_ = item
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|t| {
                matches!(
                    t.as_str(),
                    "semantic" | "episodic" | "procedural" | "feedback" | "user"
                )
            });
        let tags = item
            .get("tags")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(ExtractedFact {
            body,
            title,
            type_,
            tags,
        });
    }
    Ok(out)
}

/// 剥 ```json ... ``` / ``` ... ``` 围栏（无围栏原样返回；置信度
/// 判定器同款复用）。
pub(crate) fn strip_code_fence(s: &str) -> &str {
    let Some(rest) = s.strip_prefix("```") else {
        return s;
    };
    // 首行语言标记（json/JSON/空）剥到行尾
    let rest = match rest.find('\n') {
        Some(i) => &rest[i + 1..],
        None => rest,
    };
    rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
}

/// 批量锚熵源：`extract-on-add:<8hex>`（同次 add 的 N 条反查键）。
/// 取 ULID **随机尾段 8 字符**（26 字符 = 10 时间位 + 16 随机位——前 8
/// 字符全在时间位，同毫秒必撞；尾 8 全在随机位，碰撞概率可忽略）。
pub(crate) fn extract_batch_anchor() -> String {
    let u = ulid::Ulid::new().to_string().to_lowercase();
    format!("extract-on-add:{}", &u[u.len() - 8..])
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- should_extract 门 ----

    #[test]
    fn should_extract_gates_on_char_count() {
        let min = 10;
        // 中文按字符计（10 汉字 = 10 chars，字节数 30）
        let zh = "一二三四五六七八九十";
        assert_eq!(zh.chars().count(), 10);
        assert!(should_extract_chars(zh, min));
        assert!(!should_extract_chars("短文本", min));
        assert!(!should_extract_chars("", min));
    }

    // ---- parse_facts 容错矩阵 ----

    #[test]
    fn parse_facts_happy_path() {
        let raw = r#"[{"body":"事实一","title":"标题","type":"semantic","tags":["a","b"]},
                      {"body":"事实二","type":"procedural","tags":[]}]"#;
        let facts = parse_facts(raw, 8).unwrap();
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0].body, "事实一");
        assert_eq!(facts[0].title.as_deref(), Some("标题"));
        assert_eq!(facts[0].type_.as_deref(), Some("semantic"));
        assert_eq!(facts[0].tags, vec!["a", "b"]);
        assert_eq!(facts[1].title, None);
        assert_eq!(facts[1].type_.as_deref(), Some("procedural"));
    }

    #[test]
    fn parse_facts_strips_code_fence() {
        let raw = "```json\n[{\"body\":\"围栏内事实\"}]\n```";
        let facts = parse_facts(raw, 8).unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].body, "围栏内事实");
    }

    #[test]
    fn parse_facts_rejects_non_json_and_non_array() {
        assert!(parse_facts("不是 JSON", 8).is_err());
        assert!(parse_facts("{\"body\":\"对象非数组\"}", 8).is_err());
        assert!(parse_facts("\"bare string\"", 8).is_err());
    }

    #[test]
    fn parse_facts_tolerates_field_faults() {
        // body 空白丢弃 / title 非串转 None / type 未知转 None /
        // tags 非 str 元素忽略 / tags 缺省空
        let raw = r#"[
            {"body":"   ","title":"无效条目"},
            {"body":"缺字段条目","title":42,"type":"mystery","tags":["ok",7,"fine"]},
            {"body":"全缺条目"}
        ]"#;
        let facts = parse_facts(raw, 8).unwrap();
        assert_eq!(facts.len(), 2, "空白 body 丢弃");
        assert_eq!(facts[0].body, "缺字段条目");
        assert_eq!(facts[0].title, None, "title 非串容错 None");
        assert_eq!(facts[0].type_, None, "type 未知容错 None");
        assert_eq!(facts[0].tags, vec!["ok", "fine"], "非 str 元素忽略");
        assert_eq!(facts[1].tags, Vec::<String>::new(), "tags 缺省空");
    }

    #[test]
    fn parse_facts_truncates_to_max_items() {
        let items: Vec<String> = (0..5).map(|i| format!(r#"{{"body":"事实{i}"}}"#)).collect();
        let raw = format!("[{}]", items.join(","));
        let facts = parse_facts(&raw, 3).unwrap();
        assert_eq!(facts.len(), 3, "超限截断前 N 条");
        assert_eq!(facts[2].body, "事实2");
    }

    #[test]
    fn parse_facts_empty_array_ok_caller_falls_back() {
        let facts = parse_facts("[]", 8).unwrap();
        assert!(facts.is_empty(), "空数组合法——调用方按 <2 条回退原文");
    }

    // ---- 批量锚 ----

    #[test]
    fn batch_anchor_shape_and_uniqueness() {
        let a = extract_batch_anchor();
        let b = extract_batch_anchor();
        assert!(a.starts_with("extract-on-add:"));
        assert_eq!(a.len(), "extract-on-add:".len() + 8);
        assert_ne!(a, b, "两次生成不撞（熵源充足）");
    }
}
