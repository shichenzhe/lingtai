//! skill 投影渲染——gen 落盘 / skill_read 工具 / skills 供给面 / hooks
//! 会话注入四通道**逐字节同源**的单点。

use rmcp::model::ErrorData;

use super::MemoryDto;

// ---- skill 投影渲染（自 lingtai-cli gen.rs 迁入——gen 落盘与
// skill_read 运行时直读两通道**逐字节同源**的单点，跨 crate 引用即锁）----

/// procedural 记忆的标题行来源：title 在场取 title；
/// 缺席取 body 首行。换行/连续空白归一为单空格（display_title 同款注入
/// 防御口径）。**不截断**——description 才有 300 字符上限，正文标题保留
/// 自然长度（spec：截断仅施于 description）。
pub fn skill_headline(m: &MemoryDto) -> String {
    let raw = match m.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_string(),
        None => m.body.lines().next().unwrap_or("").trim().to_string(),
    };
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// description 截断上限（字符数）：agentskills.io 规范建议 <500、
/// frontmatter 总量上限 1024——取 300 留足 name+定界余量（spec）。
const SKILL_DESCRIPTION_MAX_CHARS: usize = 300;

/// SKILL.md description：headline 同源（title 优先/
/// body 首行兜底）截 300 字符。description 是客户端 skill 路由的触发依据。
pub fn skill_description(m: &MemoryDto) -> String {
    let h = skill_headline(m);
    let mut s: String = h.chars().take(SKILL_DESCRIPTION_MAX_CHARS).collect();
    if h.chars().count() > SKILL_DESCRIPTION_MAX_CHARS {
        s.push('…');
    }
    s
}

/// 单条 procedural 记忆 → SKILL.md 全文。frontmatter 恰
/// 两键 `name`/`description`（agentskills.io 开放标准必填集，扩展键 v1
/// 不加）；name = `lingtai-<id>`（小写 ULID 天然满足 [a-z0-9-] 合法域）；
/// 正文 = 标题 + body + 溯源尾注（沿 gen 条目惯例）。body 在 frontmatter
/// 之后，内嵌 `---` 行无 YAML 定界语义，不额外转义（消费方只解析首块）。
pub fn render_skill_md(m: &MemoryDto) -> String {
    // description 过模板转义：JSON 字符串是 YAML 双引号合法
    // 子集——render_cursor_rule 同款先例；防原文破解析与提示注入。
    // body 在 frontmatter 后无定界语义，不转义。
    let desc = serde_json::to_string(&skill_description(m)).unwrap_or_else(|_| "\"\"".into());
    format!(
        "---\nname: lingtai-{id}\ndescription: {desc}\n---\n\n# {title}\n\n{body}\n\n> 来源: {id} ｜ scope: {scope} ｜ confidence: {conf}\n",
        id = m.id,
        title = skill_headline(m),
        body = m.body.trim(),
        scope = m.scope,
        conf = m.confidence,
    )
}

/// skill 名 → 记忆 id：剥可选 `lingtai-` 前缀后按 id 合法域防御
/// （与 gen write_skill_dirs 同款口径——空/路径分隔符/相对段/非
/// [a-z0-9] 一律 invalid_params；服务端异常数据不得借 name 越出）。
pub(crate) fn skill_name_to_id(name: &str) -> Result<String, ErrorData> {
    let id = name.strip_prefix("lingtai-").unwrap_or(name);
    if id.is_empty()
        || id.contains(['/', '\\'])
        || id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(ErrorData::invalid_params(
            format!("非法 skill name（不能解析为记忆 id）: {name:?}"),
            None,
        ));
    }
    Ok(id.to_string())
}

/// TTL 过期判定（skill_read 的行级门——get 单条直取不滤过期，
/// 与目录面缺省隐身互为镜像）：expires_at 在场且时刻已过 →
/// true；畸形串 fail-open（不因坏数据把永续行误判隐身）。
pub(crate) fn skill_row_expired(m: &MemoryDto) -> bool {
    m.expires_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|t| t.with_timezone(&chrono::Utc) <= chrono::Utc::now())
}

/// skill 目录行渲染（hooks 会话注入用）：每条 active procedural
/// 一行 `lingtai-<id>：<description>`——name+description 与 SKILL.md
/// frontmatter 同源（路由触发对）；空集 → 空串。末行不带换行（沿 index
/// 视图原文契约，注入方自行定界）。
pub fn render_skill_catalog(mems: &[MemoryDto]) -> String {
    mems.iter()
        .map(|m| format!("lingtai-{}：{}", m.id, skill_description(m)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// （spec §六）到期目录行渲染（hooks 会话注入用）：每条已触发
/// 未 ack 的提醒一行 `lingtai-<id>：<body 首行>（due <trigger_at>）`——
/// **body 首行**（spec §六原文：与 skill 目录的 title 优先不同，提醒目录
/// 直取正文首行）；多行 body 截首行、行内连续空白归一单空格
/// （[`skill_headline`] 同款注入防御口径）。空集 → 空串（hook 契约
/// 零噪音——`[ -n "$due_list" ]` 门恒关）。末行不带换行（沿 index
/// 视图原文契约，注入方自行定界）。`trigger_at` 由 [`MemoryBackend::
/// list_due`] 的谓词保证在场（防御形态：缺席渲空串不炸）。
pub fn render_due_catalog(mems: &[MemoryDto]) -> String {
    mems.iter()
        .map(|m| {
            // split_whitespace 天然跳过首尾空白（clippy trim_split_whitespace）
            let head = m
                .body
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                "lingtai-{}：{}（due {}）",
                m.id,
                head,
                m.trigger_at.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
