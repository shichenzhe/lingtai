//! skill 投影渲染——原生 skills 供给面（`[mcp] skills_supply` 开关）与
//! hook 目录（Skill 目录、到期目录）的渲染单点。

use rmcp::model::ErrorData;

use super::MemoryDto;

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

/// 单条 procedural 记忆 → SKILL.md 全文。frontmatter 恰两键 `name`/`description`
/// （agentskills.io 开放标准必填集，扩展键不加）；name = `lingtai-<id>`（小写
/// ULID 天然满足 [a-z0-9-] 合法域）；正文 = 标题 + body + 溯源尾注。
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
/// （空/路径分隔符/相对段/非 [a-z0-9] 一律 invalid_params；服务端异常
/// 数据不得借 name 越出）。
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

/// TTL 过期判定——供给面的过期门（与 `lingtai skills` 列表同口径）：
/// expires_at 在场且时刻已过 → true；畸形串 fail-open（不因坏数据把
/// 永续行误判隐身）。
pub(crate) fn skill_row_expired(m: &MemoryDto) -> bool {
    m.expires_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|t| t.with_timezone(&chrono::Utc) <= chrono::Utc::now())
}

/// skill 目录行渲染（会话启动 hook 用）：每条 active procedural
/// 一行 `<id>：<description>`——行首直接给 `memory_get` 能用的记忆 id，
/// description 与 SKILL.md frontmatter 同源（路由触发对）；空集 → 空串。
/// 末行不带换行，注入方自行定界。
pub fn render_skill_catalog(mems: &[MemoryDto]) -> String {
    mems.iter()
        .map(|m| format!("{}：{}", m.id, skill_description(m)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 到期目录行渲染（会话启动 hook 用）：每条已触发未 ack 的提醒一行
/// `<id>：<body 首行>（due <trigger_at>）`——直取正文首行、多行截首行，行首
/// 给 `memory_get` / `reminder_ack` 能用的记忆 id；空集 → 空串，末行不带换行。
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
                "{}：{}（due {}）",
                m.id,
                head,
                m.trigger_at.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
