//! `lingtai memory import` 的格式解析器族（纯解析无网络；入库
//! 编排归 `commands/memories/import_mem/mod.rs`）。
//!
//! 五格式（spec §2）+ auto 嗅探（spec §1 嗅探序，逐文件独立判定）：
//! - **mirror**：灵台 `memory_md`/OKF 条目（frontmatter
//!   `type/scope/tags(JSON 数组)/sources(JSON)` 无损映射 + body）；
//! - **cursor-rules**：`.cursor/rules/*.mdc`（frontmatter `description`/
//!   `globs`→tags；globs 逗号/空格分隔串或数组两形都吃）；
//! - **windsurf**：`.windsurf/rules/*.md`（frontmatter `trigger`/
//!   `description`→tags）；
//! - **clinerules/自由 md**：按 `## ` 拆条，`### ` 归并不拆，
//!   无 `## ` 整文件一条（title=文件名 stem）；
//! - **agents-md**：自家 generate 产物往返——头部 `> scope: <s>｜共 N 条` 行
//!   → scope 缺省；`## 规则（semantic）`/`## 流程（procedural）`/项目节
//!   → type/scope 映射（对齐 generate `render_agents_md` 实际输出：项目节是
//!   `##` 级兄弟节、无类型后缀 → mtype 沿父节）；节内 `### <title>` 拆条；
//!   `> 来源: <ULID>` 尾注行剥离记 extra_sources；L0 摘要节与交接单节
//!   跳过。
//!
//! 全族公共尾步：body、title 与 tags 过 [`Redactor`] 十条凭据正则
//! （他牌文件可能含 secret）；mtime 与 source 键构造（`import:<fmt>:<rel>
//! #<n>`）归 T3 编排层。
//!
//! frontmatter 为手写简易解析（零新依赖）：行级 `key: value`，
//! 支持引号串剥离与 JSON 数组形（serde_json——crate 既有依赖，非新增）；
//! 嵌套/多行 YAML 不支持，遇不支持形跳过该键不炸（边界）。

use std::path::Path;

use anyhow::{Context, Result};
use lingtai_ingest::extract::Redactor;
use lingtai_types::text::truncate_chars_ellipsis;

// ---- 公共面（T3 编排消费） ----

/// 导入格式（`--format` 值；flag 名是对外契约）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    /// 逐文件嗅探（混合目录合法）
    Auto,
    /// 灵台 memory_md/OKF 条目（frontmatter type/scope/tags/sources）
    Mirror,
    /// .cursor/rules/*.mdc（frontmatter description/globs）
    #[value(name = "cursor-rules")]
    CursorRules,
    /// .windsurf/rules/*.md（frontmatter trigger/description）
    Windsurf,
    /// .clinerules 与自由 markdown（`## ` 拆条族，嗅探兜底）
    Clinerules,
    /// 自家 generate 产物往返（AGENTS.md）
    #[value(name = "agents-md")]
    AgentsMd,
    /// mem0 平台导出 JSON 数组（无冻结官方 schema，按宽容矩阵解析）
    #[value(name = "mem0")]
    Mem0,
    /// OpenMemory UI 导出（mem0 格式超集，仅 source 键前缀区分）
    #[value(name = "openmemory")]
    OpenMemory,
}

/// 解析产物：一条待导入记忆（T3 编排消费）。`mtime` 与 source 键不在
/// 解析层构造——归 T3；body/title 已过 Redactor。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedEntry {
    /// 标题（mirror=frontmatter `title`/首 `# `；cursor/windsurf=首 `# ` 或
    /// description 截断；clinerules=`## ` 标题文本或文件名 stem；
    /// agents-md=`### ` 行）
    pub title: String,
    /// 正文（mirror/cursor/windsurf=围栏后全文；clinerules=节内容含下属
    /// `###`；agents-md=条目内容、来源行已剥离）
    pub body: String,
    /// scope（mirror=frontmatter；agents-md=节映射/头部缺省；其余 None
    /// → T3 显式覆盖或服务端缺省）
    pub scope: Option<String>,
    /// 记忆类型（避让 `type` 关键字；None → T3 缺省 semantic，spec §1）
    pub mtype: Option<String>,
    /// 标签（mirror=frontmatter `tags`；cursor=globs；windsurf=trigger+
    /// description；clinerules=frontmatter tags 并入每条）
    pub tags: Vec<String>,
    /// 附加 sources（mirror frontmatter `sources` / agents-md `> 来源:`
    /// 尾注——保留溯源）
    pub extra_sources: Vec<String>,
    /// TTL 过期时刻（**仅本家 mirror 格式**读 frontmatter
    /// `expires:`——export 逃生舱语义闭环；他牌格式无此概念恒 None=永续）。
    pub expires_at: Option<String>,
    /// 到期触发时刻（spec §三；**仅本家 mirror 格式**读
    /// frontmatter `trigger_at:`——与 expires_at 同族的逃生舱闭环键；
    /// 他牌格式无此概念恒 None=普通记忆）。
    pub trigger_at: Option<String>,
    /// 触发记账（仅本家 mirror 读 `fired_at:`——导入还原
    /// 已触发状态，导入后不重复触发；他牌恒 None）。
    pub fired_at: Option<String>,
    /// 业务发生时间（仅本家 mirror 读 `occurred_at:`——导出侧只在发生
    /// 时间 ≠ 创建时间时写键；经 upsert 请求体透传，归一在写入面）。
    pub occurred_at: Option<String>,
    /// 置顶位（仅本家 mirror 读 `pinned:`——导出侧只在置顶时写键；经
    /// upsert 请求体透传）。缺席 → None（不改动既有行的置顶位）。
    pub pinned: Option<bool>,
}

// ---- 嗅探 + 分派（spec §1） ----

/// spec §1 嗅探序（逐文件独立判定，混合目录合法）：`.mdc` 扩展名 →
/// cursor-rules；路径含 `.windsurf/` → windsurf；路径含 `.clinerules` →
/// clinerules；正文含 `## 规则（semantic）` 或 `## 流程（procedural）`
/// 节头 → agents-md；frontmatter `type:` 值为合法记忆类型 → mirror；
/// trim 后 JSON 数组且首元素含 str 型 `memory` 键 → mem0（M103 尾步，
/// 兜底前不抢判）；其余 → clinerules（自由拆条族兜底）。
pub fn sniff(path: &Path, content: &str) -> Format {
    // 嗅探序固定（spec §1），逐臂短路
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mdc"))
    {
        return Format::CursorRules;
    }
    let p = path.to_string_lossy();
    if p.contains(".windsurf/") {
        return Format::Windsurf;
    }
    if p.contains(".clinerules") {
        return Format::Clinerules;
    }
    if content
        .lines()
        .any(|l| matches!(l.trim(), "## 规则（semantic）" | "## 流程（procedural）"))
    {
        return Format::AgentsMd;
    }
    if let (Some(fm_raw), _) = split_frontmatter(content) {
        let fm = parse_frontmatter(fm_raw);
        if fm_str(&fm, "type").is_some_and(is_legal_memory_type) {
            return Format::Mirror;
        }
    }
    if sniffs_as_mem0(content) {
        return Format::Mem0;
    }
    Format::Clinerules
}

/// mem0/OpenMemory 嗅探（M103）：trim 后 JSON 数组且首元素含 str 型
/// `memory` 键——宽容判定（非 JSON / 非数组 / 键缺失即 false 不抢判）。
fn sniffs_as_mem0(content: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(content.trim()) else {
        return false;
    };
    let Some(arr) = v.as_array() else {
        return false;
    };
    arr.first()
        .and_then(|e| e.get("memory"))
        .is_some_and(serde_json::Value::is_string)
}

/// 读文件 + 按格式分派解析（Auto 先嗅探）；全族公共尾步 = body/title/tags
/// 过 [`Redactor`]（他牌文件可能含 secret；title/tags 同过是
/// 纵深：标题来自 heading/description、tags 来自 frontmatter，同可能夹带
/// 凭据）。mtime 不在此层（T3）。
pub fn parse_file(path: &Path, fmt: Format) -> Result<Vec<ParsedEntry>> {
    parse_file_with_format(path, fmt).map(|(_, es)| es)
}

/// [`parse_file`] 的解析格式回传形（T3 编排消费：source 键
/// `import:<fmt>:<rel>#<n>` 需要逐文件**实际命中**的格式名——auto 嗅探
/// 逐文件独立判定）。显式格式下原样回传。
pub fn parse_file_with_format(path: &Path, fmt: Format) -> Result<(Format, Vec<ParsedEntry>)> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("读取导入文件 {} 失败", path.display()))?;
    // Auto 先嗅探（逐文件独立判定——混合目录合法）
    let fmt = match fmt {
        Format::Auto => sniff(path, &content),
        f => f,
    };
    let mut entries = match fmt {
        Format::Mirror => parse_mirror(path, &content)?,
        Format::CursorRules => parse_cursor_rules(path, &content)?,
        Format::Windsurf => parse_windsurf(path, &content)?,
        Format::Clinerules => parse_clinerules(path, &content)?,
        Format::AgentsMd => parse_agents_md(path, &content)?,
        // OpenMemory 与 Mem0 同构超集——同走一个解析器（R-M103-8），
        // source 键前缀由 fmt_key_name 区分
        Format::Mem0 | Format::OpenMemory => parse_mem0(path, &content)?,
        // 上面已归一，不会到达
        Format::Auto => unreachable!("Auto 已嗅探归一"),
    };
    let mut redactor = Redactor::new();
    for e in &mut entries {
        e.body = redactor.scrub(&e.body);
        e.title = redactor.scrub(&e.title);
        e.tags = e.tags.iter().map(|t| redactor.scrub(t)).collect();
    }
    Ok((fmt, entries))
}

/// Format → source 键用的 kebab 名（与 `--format` flag 值同形：小写中划线）。
pub fn fmt_key_name(f: Format) -> &'static str {
    match f {
        Format::Mirror => "mirror",
        Format::CursorRules => "cursor-rules",
        Format::Windsurf => "windsurf",
        Format::Clinerules => "clinerules",
        Format::AgentsMd => "agents-md",
        Format::Mem0 => "mem0",
        Format::OpenMemory => "openmemory",
        // 键名只在嗅探归一后的实际格式上取用
        Format::Auto => "auto",
    }
}

// ---- mem0 / OpenMemory 导出（M103，R4-E4） ----

/// mem0 平台 / OpenMemory UI 导出解析（无冻结官方 schema——宽容矩阵，
/// agents-md 往返解析同哲学）：
/// - 顶层须 JSON 数组（否则显式 format 时报错；嗅探已前置排除）；
/// - body = `memory` str 字段（缺失/非串/空白 → 丢弃该条）；
/// - scope：`user_id` 非空且安全段 → `personal:<uid>`（租户语义对齐
///   transcripts owner 惯例）；`run_id` 兜底；均空/不安全 → None（落
///   服务端缺省 personal:default）；
/// - metadata.type 五型内才认（否则 None → T3 缺省 semantic）；
///   metadata.tags str 数组宽容；
/// - title = body 截断（description 截断同口径 300 chars——mem0 无标题
///   概念）；created_at 不消费（M59 家族先例：导入不伪造时间保真）。
fn parse_mem0(path: &Path, content: &str) -> Result<Vec<ParsedEntry>> {
    let v: serde_json::Value = serde_json::from_str(content.trim())
        .with_context(|| format!("mem0/OpenMemory 导出须为 JSON：{}", path.display()))?;
    let arr = v.as_array().ok_or_else(|| {
        anyhow::anyhow!("mem0/OpenMemory 导出顶层须为 JSON 数组：{}", path.display())
    })?;
    let mut out = Vec::new();
    for item in arr {
        let Some(body) = item
            .get("memory")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        let uid = ["user_id", "run_id"].iter().find_map(|k| {
            item.get(*k)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && is_safe_scope_segment(s))
        });
        let scope = uid.map(|u| format!("personal:{u}"));
        let meta = item.get("metadata");
        let mtype = meta
            .and_then(|m| m.get("type"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .filter(|t| is_legal_memory_type(t));
        let tags = meta
            .and_then(|m| m.get("tags"))
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(ParsedEntry {
            title: truncate_chars_ellipsis(&body, DESCRIPTION_TITLE_MAX_CHARS),
            body,
            scope,
            mtype,
            tags,
            extra_sources: Vec::new(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        });
    }
    Ok(out)
}

/// scope 段安全性（mem0 uid 落 scope 前的保守过滤——非法字符不猜测
/// 转义，直接降级缺省；服务端还有形状校验兜底）：非空、无空白/控制
/// 字符、无路径分隔与 `..`。
fn is_safe_scope_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && !s.contains(['/', '\\'])
        && s != ".."
        && !s.contains("..")
}

// ---- frontmatter 简易解析 ----

/// frontmatter 值：标量（引号已剥离）或字符串列表（JSON 数组形）。
#[derive(Debug, Clone, PartialEq)]
enum FmValue {
    Str(String),
    List(Vec<String>),
}

/// 拆 frontmatter 围栏：文件首行为 `---` 才视为有；返回 (围栏内文本,
/// 围栏后正文)。无围栏或围栏未闭合 → (None, 原文)（未闭合不视为
/// frontmatter——防把正文误截）。
///
/// 行推进按**实际字节宽度**（行内容 + 真实行尾 `\n`/`\r\n`/EOF）精确前进：
/// `str::lines()` 剥 `\r` 而 LF 计宽会让 off 每 CRLF 行漂 1 字节——偏移
/// 错位（正文吃进围栏残字）乃至非字符边界 slice panic（T3 第 0 步
/// Important-1 修复）。CRLF 文件的围栏内文本保留 `\r` 行尾，由
/// [`parse_frontmatter`] 的 `lines()` 天然剥离。
fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    // 首行必须是纯围栏 `---`（"----" 等不误判）
    if !matches!(content.lines().next(), Some(f) if f.trim() == "---") {
        return (None, content);
    }
    let bytes = content.as_bytes();
    // 首行后无换行 = 单行文件（只有围栏行，无闭合）→ 不视为 frontmatter
    let Some(nl) = bytes.iter().position(|&b| b == b'\n') else {
        return (None, content);
    };
    let fm_start = nl + 1;
    let mut off = fm_start;
    while off < bytes.len() {
        // 当前行实际字节区间 [off, line_end)：\n 或 EOF 截止（\r 归入行内容）
        let line_end = bytes[off..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |i| off + i);
        let line = &content[off..line_end];
        if line.trim() == "---" {
            let fm = &content[fm_start..off];
            let body = if line_end < bytes.len() {
                &content[line_end + 1..]
            } else {
                ""
            };
            return (Some(fm), body);
        }
        off = (line_end + 1).min(bytes.len());
    }
    // 未闭合围栏：不视为 frontmatter，整文当正文（防误截内容）
    (None, content)
}

/// 行级 `key: value` 简易解析：
/// - 值支持裸标量 / 引号串（单双引号剥离，不处理转义）/ JSON 数组形
///   （serde_json 解析 `Vec<String>`——crate 既有依赖）；
/// - 缩进行（嵌套 YAML）/ 无 `:` 分隔符行 / 空值 / 数组解析失败 →
///   跳过该键不炸（嵌套/多行不支持——边界）。
fn parse_frontmatter(fm: &str) -> Vec<(String, FmValue)> {
    let mut out = Vec::new();
    for line in fm.lines() {
        // 缩进行 = 嵌套块内容 → 跳过（不支持形的主体）
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue; // 无分隔符行（正文混入/多行值）跳过
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        if let Some(v) = parse_fm_value(v.trim()) {
            out.push((key.to_string(), v));
        }
    }
    out
}

/// 单值解析：JSON 数组形 / 引号串剥离 / 裸标量；不支持形 → None（跳过）。
fn parse_fm_value(v: &str) -> Option<FmValue> {
    if v.is_empty() {
        return None; // 空值 = 嵌套块父键（`nested:`）→ 不支持，跳过
    }
    if v.starts_with('[') {
        // JSON 数组形（`["a","b"]`）；解析失败（未闭合/非串元素）→ 跳过
        return serde_json::from_str::<Vec<String>>(v)
            .ok()
            .map(FmValue::List);
    }
    let mut chars = v.chars();
    let (first, last) = (chars.next()?, chars.last()?);
    if v.len() >= 2 && (first == '"' || first == '\'') && first == last {
        // 引号串剥离（首尾同引号；转义序列不处理——边界）。
        // len>=2 守卫：单引号字符防区间反转。
        return Some(FmValue::Str(v[1..v.len() - 1].to_string()));
    }
    Some(FmValue::Str(v.to_string()))
}

/// 取首个命中键的标量值（列表形不降级取用——调用方语义要标量）。
fn fm_str<'a>(fm: &'a [(String, FmValue)], key: &str) -> Option<&'a str> {
    fm.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            FmValue::Str(s) => Some(s.as_str()),
            FmValue::List(_) => None,
        })
}

/// 取键的列表值：JSON 数组形原样；非空标量视为单元素（容忍手工单值）。
fn fm_list(fm: &[(String, FmValue)], key: &str) -> Vec<String> {
    fm.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| match v {
            FmValue::List(xs) => xs.clone(),
            FmValue::Str(s) if !s.is_empty() => vec![s.clone()],
            FmValue::Str(_) => Vec::new(),
        })
        .unwrap_or_default()
}

// ---- 各格式解析器 ----

/// mirror：frontmatter `type/scope/tags(JSON 数组)/sources(JSON)` 无损
/// 映射 + body；`title` frontmatter 键或首个 `# ` 标题，再退文件名 stem。
/// 缺/非法 `type` → 报错（Auto 路径 sniff 已保证不达；显式 mirror 的
/// 负样例）。
fn parse_mirror(path: &Path, content: &str) -> Result<Vec<ParsedEntry>> {
    let (fm_raw, body) = split_frontmatter(content);
    let fm = parse_frontmatter(fm_raw.unwrap_or(""));
    let mtype = fm_str(&fm, "type")
        .filter(|t| is_legal_memory_type(t))
        .map(str::to_string)
        .context(
            "mirror 格式要求 frontmatter `type:` 为合法记忆类型\
             （episodic|semantic|procedural|feedback|user）",
        )?;
    let scope = fm_str(&fm, "scope")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let tags = fm_list(&fm, "tags");
    let extra_sources = fm_list(&fm, "sources");
    let title = fm_str(&fm, "title")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or_else(|| first_h1(body))
        .unwrap_or_else(|| stem_of(path));
    // frontmatter 时间键读回（expires / prospective 两键同族）：非空即透传
    //（归一在写入面单点收口〔Lingtai::add / serve
    // upsert〕；本家导出值已归一，往返保形）
    let ts_field = |key: &str| {
        fm_str(&fm, key)
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(str::to_string)
    };
    // 本家导出的 `expires:` 读回（TTL 逃生舱闭环）
    let expires_at = ts_field("expires");
    // `trigger_at:`/`fired_at:` 读回（prospective 逃生舱
    // 闭环——fired 状态一并还原）
    let trigger_at = ts_field("trigger_at");
    let fired_at = ts_field("fired_at");
    let occurred_at = ts_field("occurred_at");
    // `pinned:` 读回：本家导出只在置顶时写 `true`；缺席或其它取值 → None
    let pinned = match fm_str(&fm, "pinned").map(str::trim) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    };
    Ok(vec![ParsedEntry {
        title,
        body: body.trim().to_string(),
        scope,
        mtype: Some(mtype),
        tags,
        extra_sources,
        expires_at,
        trigger_at,
        fired_at,
        occurred_at,
        pinned,
    }])
}

/// cursor-rules：frontmatter `description`（title 前缀参考）/`globs`
/// （逗号或空格分隔串或数组两形都吃）→ tags；body 即 content。
fn parse_cursor_rules(path: &Path, content: &str) -> Result<Vec<ParsedEntry>> {
    let (fm_raw, body) = split_frontmatter(content);
    let fm = parse_frontmatter(fm_raw.unwrap_or(""));
    let tags = fm
        .iter()
        .find(|(k, _)| k == "globs")
        .map(|(_, v)| match v {
            FmValue::List(xs) => xs.clone(),
            FmValue::Str(s) => s
                .split([',', ' ', '\t'])
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect(),
        })
        .unwrap_or_default();
    let description = fm_str(&fm, "description")
        .map(str::trim)
        .filter(|d| !d.is_empty());
    Ok(vec![ParsedEntry {
        title: rule_title(body, description, path),
        body: body.trim().to_string(),
        scope: None,
        mtype: None,
        tags,
        extra_sources: Vec::new(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }])
}

/// windsurf：frontmatter `trigger`/`description` → tags；title 同 cursor。
fn parse_windsurf(path: &Path, content: &str) -> Result<Vec<ParsedEntry>> {
    let (fm_raw, body) = split_frontmatter(content);
    let fm = parse_frontmatter(fm_raw.unwrap_or(""));
    // spec §2：两键都作标签面（trigger 是路由语义，description 是触发说明）
    let mut tags = Vec::new();
    for key in ["trigger", "description"] {
        if let Some(v) = fm_str(&fm, key).map(str::trim).filter(|v| !v.is_empty()) {
            tags.push(v.to_string());
        }
    }
    let description = fm_str(&fm, "description")
        .map(str::trim)
        .filter(|d| !d.is_empty());
    Ok(vec![ParsedEntry {
        title: rule_title(body, description, path),
        body: body.trim().to_string(),
        scope: None,
        mtype: None,
        tags,
        extra_sources: Vec::new(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }])
}

/// clinerules/自由 md：按 `## ` 拆条（title=标题文本、
/// body=节内容含下属 `###`）；无 `##` 整文件一条（title=文件名 stem）；
/// frontmatter 若有则其 tags 并入每条。首个 `## ` 之前的前言丢弃（拆条
/// 语义面=各 `## ` 节——边界记录）。
fn parse_clinerules(path: &Path, content: &str) -> Result<Vec<ParsedEntry>> {
    let (fm_raw, body) = split_frontmatter(content);
    let shared_tags = fm_raw
        .map(parse_frontmatter)
        .map(|fm| fm_list(&fm, "tags"))
        .unwrap_or_default();
    let sections = split_md_sections(body, "## ");
    if sections.is_empty() {
        return Ok(vec![ParsedEntry {
            title: stem_of(path),
            body: body.trim().to_string(),
            scope: None,
            mtype: None,
            tags: shared_tags,
            extra_sources: Vec::new(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        }]);
    }
    Ok(sections
        .into_iter()
        .map(|(title, sec_body)| ParsedEntry {
            title,
            body: sec_body.trim().to_string(),
            scope: None,
            mtype: None,
            tags: shared_tags.clone(),
            extra_sources: Vec::new(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .collect())
}

/// agents-md（自家 generate 产物往返，对齐 `render_agents_md` 实际输出）：
/// 头部 `> scope: <s> ｜ 共 N 条` → scope 缺省（`all scopes` 视为无）；
/// `##` 级节序 = 规则（semantic）→ 项目：<p>（兄弟节、无类型后缀，mtype
/// 沿父节）→ 流程（procedural）→ 项目共享规则/流程：<slug>（带类型
/// 后缀）→ 交接单（跳过）；节内 `### <title>` 拆条，`> 来源:` 尾注剥离。
fn parse_agents_md(_path: &Path, content: &str) -> Result<Vec<ParsedEntry>> {
    let default_scope = content.lines().find_map(|l| {
        let s = l.trim().strip_prefix("> scope: ")?;
        let s = s.split(" ｜ ").next().unwrap_or(s).trim();
        // generate 无 scope 时写 "all scopes"——非真 scope，导入侧不设
        (!s.is_empty() && s != "all scopes").then(|| s.to_string())
    });
    let mut entries = Vec::new();
    let mut cur_mtype: Option<String> = None;
    for (heading, sec_body) in split_md_sections(content, "## ") {
        // L0 摘要节与交接单节跳过（非记忆条目；spec §2）——mtype 也不动
        if heading.starts_with("最近会话摘要") || heading.starts_with("发给我的活跃交接单")
        {
            continue;
        }
        // 节头带 （semantic）/（procedural） 后缀则定类型；无后缀（项目节）
        // 沿父节。未知节（用户手改）也进拆条——保内容优先，类型沿用当前
        if let Some(t) = section_mtype(&heading) {
            cur_mtype = Some(t);
        }
        let scope_override = section_scope(&heading);
        for (title, entry_body) in split_md_sections(&sec_body, "### ") {
            let (body, extra_sources) = strip_source_notes(&entry_body);
            entries.push(ParsedEntry {
                title,
                body,
                scope: scope_override.clone().or_else(|| default_scope.clone()),
                mtype: cur_mtype.clone(),
                tags: Vec::new(),
                extra_sources,
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            });
        }
    }
    Ok(entries)
}

// ---- 通用 markdown 切分小件 ----

/// 按行首（容忍缩进）标题前缀（`## ` / `### `）拆节：返回 (标题文本,
/// 节内容逐行)。更深一级的同族行（拆 `## ` 时的 `### `——前缀后下一字符
/// 是 `#` 不匹配带空格前缀）不构成边界、归并进节；首个边界行之前的前言
/// 丢弃；空前缀标题行视为正文（结构噪声）。
fn split_md_sections(body: &str, prefix: &str) -> Vec<(String, String)> {
    debug_assert!(prefix == "## " || prefix == "### ");
    let mut out: Vec<(String, String)> = Vec::new();
    for line in body.lines() {
        if let Some(title) = line.trim_start().strip_prefix(prefix) {
            let title = title.trim();
            if !title.is_empty() {
                out.push((title.to_string(), String::new()));
                continue;
            }
        }
        if let Some((_, acc)) = out.last_mut() {
            acc.push_str(line);
            acc.push('\n');
        }
    }
    out
}

/// 文件首个 `# ` 标题行（去前缀去空白）；无/空 → None（与 import 的 title 提取
/// 同款口径）。
fn first_h1(body: &str) -> Option<String> {
    body.lines()
        .find(|l| {
            let t = l.trim_start();
            t == "#" || t.starts_with("# ")
        })
        .map(|l| l.trim_start().trim_start_matches('#').trim().to_string())
        .filter(|t| !t.is_empty())
}

/// 文件名 stem（无扩展名基名）；无 stem 兜底整路径串。
fn stem_of(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// cursor/windsurf 共用 title：首 `# ` 标题 > description 截断 > 文件名
/// stem（spec §2：description 仅作 body 无 `# ` 标题时的 title 参考）。
fn rule_title(body: &str, description: Option<&str>, path: &Path) -> String {
    first_h1(body)
        .or_else(|| description.map(|d| truncate_chars_ellipsis(d, DESCRIPTION_TITLE_MAX_CHARS)))
        .unwrap_or_else(|| stem_of(path))
}

/// description 截断为 title 的上限（chars）——目录行与供给面共用的
/// skill_description 的 300 字同口径（截断哲学：description 才截断）。
const DESCRIPTION_TITLE_MAX_CHARS: usize = 300;

/// 合法记忆类型判定（lingtai-types 单一事实源：episodic|semantic|
/// procedural|feedback|user）。
fn is_legal_memory_type(s: &str) -> bool {
    lingtai_types::model::MemoryType::from_str(s.trim()).is_ok()
}

/// agents-md 节头类型后缀（generate 形：`## 规则（semantic）` /
/// `## 项目共享流程：x（procedural）`）；无后缀（`## 项目：<p>`）→ None
/// （沿父节）。
fn section_mtype(heading: &str) -> Option<String> {
    if heading.ends_with("（semantic）") {
        Some("semantic".into())
    } else if heading.ends_with("（procedural）") {
        Some("procedural".into())
    } else {
        None
    }
}

/// agents-md 节头 scope 映射：`## 项目：<p>` / `## 项目共享规则|流程：
/// <slug>（…）` → `project:<p>`（spec §2；三段 personal scope 的 owner
/// 段有意丢弃——round-trip 落 project scope）。
fn section_scope(heading: &str) -> Option<String> {
    for prefix in ["项目共享规则：", "项目共享流程：", "项目："] {
        if let Some(rest) = heading.strip_prefix(prefix) {
            let p = rest
                .strip_suffix("（semantic）")
                .or_else(|| rest.strip_suffix("（procedural）"))
                .unwrap_or(rest)
                .trim();
            if !p.is_empty() {
                return Some(format!("project:{p}"));
            }
        }
    }
    None
}

/// 剥离 `> 来源: <ULID>` 尾注行 → (正文, sources)。generate 的来源行是条目
/// 末行，按行前缀剥离（正文中间出现同前缀行也剥——该前缀是 generate 专属
/// 溯源标记，不是内容面）。
fn strip_source_notes(body: &str) -> (String, Vec<String>) {
    const PREFIX: &str = "> 来源: ";
    let mut sources = Vec::new();
    let mut kept = String::new();
    for line in body.lines() {
        if let Some(s) = line.trim().strip_prefix(PREFIX) {
            let s = s.trim();
            if !s.is_empty() {
                sources.push(s.to_string());
                continue;
            }
        }
        kept.push_str(line);
        kept.push('\n');
    }
    (kept.trim().to_string(), sources)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // ---- sniff 逐臂（spec §1 嗅探序六例 + 优先级） ----

    #[test]
    fn sniff_mdc_extension_is_cursor_rules_and_wins_over_path_features() {
        // 第一臂优先：.mdc 压过 .windsurf/ 路径特征与 mirror frontmatter
        assert_eq!(
            sniff(Path::new(".windsurf/rules/x.mdc"), "正文"),
            Format::CursorRules
        );
        assert_eq!(
            sniff(Path::new("rules/x.mdc"), "---\ntype: semantic\n---\n正文"),
            Format::CursorRules
        );
    }

    #[test]
    fn sniff_windsurf_path() {
        assert_eq!(
            sniff(Path::new(".windsurf/rules/deploy.md"), "正文"),
            Format::Windsurf
        );
    }

    #[test]
    fn sniff_clinerules_path() {
        assert_eq!(
            sniff(Path::new("proj/.clinerules/main.md"), "正文"),
            Format::Clinerules
        );
        assert_eq!(
            sniff(Path::new("proj/.clinerules"), "正文"),
            Format::Clinerules
        );
    }

    #[test]
    fn sniff_agents_md_section_headers() {
        let md = "# LingTai Agent Memories\n> scope: all scopes ｜ 共 1 条\n\n## 规则（semantic）\n\n（无）\n";
        assert_eq!(sniff(Path::new("AGENTS.md"), md), Format::AgentsMd);
        assert_eq!(
            sniff(Path::new("a.md"), "## 流程（procedural）\n"),
            Format::AgentsMd
        );
    }

    #[test]
    fn sniff_mirror_legal_frontmatter_type() {
        assert_eq!(
            sniff(
                Path::new("memories/x.md"),
                "---\ntype: procedural\n---\n\n正文\n"
            ),
            Format::Mirror
        );
    }

    #[test]
    fn sniff_plain_md_falls_back_to_clinerules() {
        assert_eq!(
            sniff(Path::new("notes/x.md"), "# 标题\n正文"),
            Format::Clinerules
        );
        // frontmatter 有 type 但值非法 → 不误判 mirror，落兜底
        assert_eq!(
            sniff(Path::new("notes/y.md"), "---\ntype: blog\n---\n正文"),
            Format::Clinerules
        );
    }

    // ---- mirror ----

    /// memory_md 产状（export.rs `memory_md` 同形：confidence/status/
    /// created/modified 不消费，其余无损映射）。
    const MIRROR_MD: &str = "---\ntype: semantic\nscope: personal:hjx\nconfidence: 0.8\n\
status: active\ntags: [\"rust\", \"cli\"]\nsources: [\"lt:t:01AAAA\"]\n\
created: 2026-11-27T00:00:00Z\nmodified: 2026-11-27T01:00:00Z\n---\n\n\
# 镜像标题\n\n镜像正文。\n";

    #[test]
    fn mirror_maps_all_frontmatter_fields() {
        let es = parse_mirror(Path::new("export/personal_hjx/01ABC.md"), MIRROR_MD).unwrap();
        assert_eq!(es.len(), 1);
        let e = &es[0];
        assert_eq!(e.mtype.as_deref(), Some("semantic"));
        assert_eq!(e.scope.as_deref(), Some("personal:hjx"));
        assert_eq!(e.tags, vec!["rust", "cli"]);
        assert_eq!(e.extra_sources, vec!["lt:t:01AAAA"]);
        // 无 title 键 → 首 `# ` 标题（memory_md 不写 title 键，标题来自 body）
        assert_eq!(e.title, "镜像标题");
        assert_eq!(e.body, "# 镜像标题\n\n镜像正文。");
    }

    #[test]
    fn mirror_title_key_then_heading_then_stem() {
        let with_key = "---\ntype: user\ntitle: 显式标题\n---\n\n# 被遮蔽\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), with_key).unwrap();
        assert_eq!(es[0].title, "显式标题");

        let no_heading = "---\ntype: episodic\n---\n\n纯正文无标题\n";
        let es = parse_mirror(Path::new("01ABC.md"), no_heading).unwrap();
        assert_eq!(es[0].title, "01ABC", "无 title 键且无 # 标题 → 文件名 stem");
    }

    #[test]
    fn mirror_missing_or_illegal_type_is_error() {
        // sniff 已保证 Auto 路径必有合法 type；显式 --format mirror 的
        // 缺/非法 type 是负样例 → 明确报错
        let no_type = "---\nscope: personal:hjx\n---\n\n正文\n";
        assert!(parse_mirror(Path::new("x.md"), no_type).is_err());
        let bad_type = "---\ntype: blog\n---\n\n正文\n";
        assert!(parse_mirror(Path::new("x.md"), bad_type).is_err());
    }

    /// M96（T2，spec §三）：mirror 读回 prospective 两键（export 逃生舱
    /// 闭环——`trigger_at:`/`fired_at:` 与 `expires:` 同族，仅本家格式
    /// 有此概念；fired 状态一并还原，导入后不重复触发）。
    #[test]
    fn mirror_reads_prospective_fields() {
        let md = "---\ntype: semantic\nscope: personal:hjx\n\
                   trigger_at: 2026-12-05T00:00:00.000000000Z\n\
                   fired_at: 2026-12-05T00:01:00.000000000Z\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), md).unwrap();
        assert_eq!(
            es[0].trigger_at.as_deref(),
            Some("2026-12-05T00:00:00.000000000Z")
        );
        assert_eq!(
            es[0].fired_at.as_deref(),
            Some("2026-12-05T00:01:00.000000000Z")
        );
        // 缺席 → None（他牌格式/旧版导出零漂移）
        let legacy = "---\ntype: episodic\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), legacy).unwrap();
        assert_eq!(es[0].trigger_at, None);
        assert_eq!(es[0].fired_at, None);
    }

    /// mirror 读回发生时间（export 逃生舱闭环——仅与创建时间不同时导出的
    /// 可选键）；缺席 → None（他牌格式 / 旧导出零漂移）。
    #[test]
    fn mirror_reads_occurred_at() {
        let md = "---\ntype: semantic\nscope: personal:hjx\n\
                      occurred_at: 2024-03-12T01:00:00.000000000Z\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), md).unwrap();
        assert_eq!(
            es[0].occurred_at.as_deref(),
            Some("2024-03-12T01:00:00.000000000Z")
        );
        let legacy = "---\ntype: episodic\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), legacy).unwrap();
        assert_eq!(es[0].occurred_at, None, "旧导出不带该键");
    }

    /// mirror 读回置顶位（仅本家导出在置顶时写 `pinned: true`）；缺席或
    /// 其它取值 → None（旧导出零漂移）。
    #[test]
    fn mirror_reads_pinned() {
        let md = "---\ntype: semantic\nscope: personal:hjx\npinned: true\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), md).unwrap();
        assert_eq!(es[0].pinned, Some(true));
        let legacy = "---\ntype: episodic\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), legacy).unwrap();
        assert_eq!(es[0].pinned, None, "旧导出不带该键");
        // 手改 mirror 写 `pinned: false` → 显式取消（导出侧不产这个取值）
        let off = "---\ntype: semantic\nscope: personal:hjx\npinned: false\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), off).unwrap();
        assert_eq!(es[0].pinned, Some(false));
    }

    // ---- cursor-rules ----

    #[test]
    fn cursor_rules_globs_array_and_split_forms() {
        // 数组形（generate 曾产出的往返形 + 官方 .mdc 形——导入侧照读）
        let array_form = "---\ndescription: \"Rust 规则\"\n\
globs: [\"**/*.rs\", \"Cargo.toml\"]\n---\n\n# Rust 约定\n\n正文\n";
        let es = parse_cursor_rules(Path::new(".cursor/rules/rust.mdc"), array_form).unwrap();
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].title, "Rust 约定");
        assert_eq!(es[0].tags, vec!["**/*.rs", "Cargo.toml"]);
        assert_eq!(es[0].mtype, None);
        assert_eq!(es[0].scope, None);

        // 逗号分隔串形
        let comma_form = "---\ndescription: 通用\nglobs: **/*.rs, **/*.ts\n---\n\n正文无标题\n";
        let es = parse_cursor_rules(Path::new("general.mdc"), comma_form).unwrap();
        assert_eq!(es[0].tags, vec!["**/*.rs", "**/*.ts"]);
        // 无 `# ` 标题 → description 作 title
        assert_eq!(es[0].title, "通用");

        // 空白分隔串形
        let space_form = "---\ndescription: d\nglobs: *.md *.txt\n---\n\n# t\n\nb\n";
        let es = parse_cursor_rules(Path::new("s.mdc"), space_form).unwrap();
        assert_eq!(es[0].tags, vec!["*.md", "*.txt"]);
    }

    #[test]
    fn cursor_rules_title_falls_back_to_truncated_description() {
        let long_desc = "D".repeat(305);
        let md = format!("---\ndescription: {long_desc}\n---\n\n正文\n");
        let es = parse_cursor_rules(Path::new("r.mdc"), &md).unwrap();
        // 300 字 + 省略号（skill_description 同口径）
        assert_eq!(es[0].title.chars().count(), 301);
        assert!(es[0].title.starts_with('D'));
        assert!(es[0].title.ends_with('…'));
    }

    // ---- windsurf ----

    #[test]
    fn windsurf_trigger_and_description_to_tags() {
        let md = "---\ntrigger: always_on\ndescription: 部署守则\n---\n\n# 部署标题\n\n正文\n";
        let es = parse_windsurf(Path::new(".windsurf/rules/deploy.md"), md).unwrap();
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].title, "部署标题");
        assert_eq!(es[0].tags, vec!["always_on", "部署守则"]);
    }

    // ---- clinerules / 自由 md ----

    #[test]
    fn clinerules_splits_on_h2_and_merges_h3() {
        let md = "# 总标题\n\n前言被丢弃。\n\n## 构建规范\n\n构建正文。\n\n\
### 子节甲\n\n子节正文。\n\n## 测试规范\n\n测试正文。\n";
        let es = parse_clinerules(Path::new("CLAUDE.md"), md).unwrap();
        assert_eq!(es.len(), 2);
        assert_eq!(es[0].title, "构建规范");
        // `### ` 归并进节（不单独拆，R-M59-2）
        assert_eq!(es[0].body, "构建正文。\n\n### 子节甲\n\n子节正文。");
        assert_eq!(es[1].title, "测试规范");
        assert_eq!(es[1].body, "测试正文。");
        assert_eq!(es[0].mtype, None);
        assert_eq!(es[0].scope, None);
    }

    #[test]
    fn clinerules_whole_file_without_h2_is_single_entry_titled_by_stem() {
        let md = "# 单条\n\n整文件正文。\n";
        let es = parse_clinerules(Path::new("notes/rule.md"), md).unwrap();
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].title, "rule");
        assert_eq!(es[0].body, "# 单条\n\n整文件正文。");
    }

    #[test]
    fn clinerules_frontmatter_tags_merge_into_every_entry() {
        let md = "---\ndescription: 杂项\ntags: [\"公共\"]\n---\n\n## 甲\n\nA\n\n## 乙\n\nB\n";
        let es = parse_clinerules(Path::new("x.md"), md).unwrap();
        assert_eq!(es.len(), 2);
        assert!(es.iter().all(|e| e.tags == vec!["公共"]));
    }

    // ---- agents-md（对齐 generate render_agents_md 实际输出结构） ----

    /// generate 全形样例：头部 scope 行 + L0 摘要节（跳过）+ 规则节 + 项目节
    /// （`##` 级兄弟节、无类型后缀）+ 流程节 + 交接单节（跳过）。
    const AGENTS_MD: &str = "\
# LingTai Agent Memories
> scope: personal:hjx ｜ 共 3 条

## 最近会话摘要（L0·未经审核）

L0 摘要（跳过）。

## 规则（semantic）

### 规则甲

规则甲正文。

> 来源: 01AAAAAAAAAAAAAAAAAAAAAAAA

## 项目：demo

### 项目内规则

项目正文。

> 来源: 01BBBBBBBBBBBBBBBBBBBBBBBB

## 流程（procedural）

### 流程乙

流程正文。

> 来源: 01CCCCCCCCCCCCCCCCCCCCCCCC

## 发给我的活跃交接单

### 对端工作位

- 单据: HD-1
- state: pending
";

    #[test]
    fn agents_md_sections_map_type_scope_and_strip_sources() {
        let es = parse_agents_md(Path::new("AGENTS.md"), AGENTS_MD).unwrap();
        assert_eq!(es.len(), 3);
        // 规则节：头部行 scope 缺省 + semantic
        assert_eq!(
            (
                es[0].title.as_str(),
                es[0].mtype.as_deref(),
                es[0].scope.as_deref()
            ),
            ("规则甲", Some("semantic"), Some("personal:hjx"))
        );
        assert_eq!(es[0].body, "规则甲正文。");
        assert_eq!(es[0].extra_sources, vec!["01AAAAAAAAAAAAAAAAAAAAAAAA"]);
        assert!(!es[0].body.contains("来源"));
        // 项目节：scope=project:<p>，mtype 沿父节（semantic）
        assert_eq!(
            (
                es[1].title.as_str(),
                es[1].mtype.as_deref(),
                es[1].scope.as_deref()
            ),
            ("项目内规则", Some("semantic"), Some("project:demo"))
        );
        assert_eq!(es[1].extra_sources, vec!["01BBBBBBBBBBBBBBBBBBBBBBBB"]);
        // 流程节
        assert_eq!(
            (
                es[2].title.as_str(),
                es[2].mtype.as_deref(),
                es[2].scope.as_deref()
            ),
            ("流程乙", Some("procedural"), Some("personal:hjx"))
        );
        // L0 摘要节与交接单节跳过（其文本/条目不进产物）
        assert!(es.iter().all(|e| {
            !e.body.contains("L0 摘要") && !e.body.contains("HD-1") && e.title != "对端工作位"
        }));
    }

    #[test]
    fn agents_md_project_shared_sections_carry_type_and_scope() {
        // M44 项目共享两节（generate 实际输出面）：标题自带类型后缀 + slug
        let md = "\
# LingTai Agent Memories
> scope: personal:hjx ｜ 共 2 条

## 规则（semantic）

（无）

## 项目共享规则：demo（semantic）

### 共享规则

共享正文。

> 来源: 01DDDDDDDDDDDDDDDDDDDDDDDD

## 项目共享流程：demo（procedural）

### 共享流程

流程正文。

> 来源: 01EEEEEEEEEEEEEEEEEEEEEEEE
";
        let es = parse_agents_md(Path::new("AGENTS.md"), md).unwrap();
        assert_eq!(es.len(), 2);
        assert_eq!(
            (es[0].mtype.as_deref(), es[0].scope.as_deref()),
            (Some("semantic"), Some("project:demo"))
        );
        assert_eq!(
            (es[1].mtype.as_deref(), es[1].scope.as_deref()),
            (Some("procedural"), Some("project:demo"))
        );
    }

    // ---- frontmatter 简易解析边界（R-M59-5） ----

    #[test]
    fn frontmatter_scalar_quoted_array_and_unsupported_forms() {
        let fm = "type: semantic\n\
scope: 'personal: hjx'\n\
title: \"带引号标题\"\n\
tags: [\"a\", \"b\"]\n\
nested:\n  - 嵌套不支持\n\
broken: [未闭合\n\
no_colon_line\n";
        let kv = parse_frontmatter(fm);
        assert_eq!(fm_str(&kv, "type"), Some("semantic"));
        // 单/双引号剥离（值内冒号完好）
        assert_eq!(fm_str(&kv, "scope"), Some("personal: hjx"));
        assert_eq!(fm_str(&kv, "title"), Some("带引号标题"));
        assert_eq!(fm_list(&kv, "tags"), vec!["a", "b"]);
        // 不支持形：跳过不炸（键缺席，而非 panic）
        assert_eq!(fm_str(&kv, "nested"), None);
        assert_eq!(fm_list(&kv, "broken"), Vec::<String>::new());
    }

    #[test]
    fn frontmatter_missing_fence_is_plain_body() {
        let (fm, body) = split_frontmatter("正文无围栏\n---\n第二段\n");
        assert_eq!(fm, None);
        assert_eq!(body, "正文无围栏\n---\n第二段\n");
        // 未闭合围栏：整文当正文（防误截）
        let (fm, body) = split_frontmatter("---\ntype: semantic\n正文被围栏吞了\n");
        assert_eq!(fm, None);
        assert_eq!(body, "---\ntype: semantic\n正文被围栏吞了\n");
    }

    // ---- T3 第 0 步修复锁（T2 审查两 Important） ----

    /// Important-1：CRLF frontmatter 字节漂移。旧实现 `off += line.len() + 1`
    /// 按 LF 计宽推进，而 `str::lines()` 已剥 `\r`——每个 CRLF 行漂 1 字节，
    /// 闭合围栏处正文偏移错位（吃进围栏残字）。3 行中文样例锁基础正确性。
    #[test]
    fn frontmatter_crlf_three_lines_with_chinese_tail_parses_correctly() {
        let md = "---\r\ntype: semantic\r\nscope: personal:hjx\r\n标签: 中文值\r\n---\r\nCRLF 正文段。\r\n";
        let es = parse_mirror(Path::new("crlf.md"), md).unwrap();
        assert_eq!(es[0].mtype.as_deref(), Some("semantic"));
        assert_eq!(es[0].scope.as_deref(), Some("personal:hjx"));
        assert_eq!(es[0].body, "CRLF 正文段。", "CRLF 围栏后正文偏移须精确");
        // 围栏内键值也须完好（漂移会啃掉 frontmatter 尾字节）
        let (fm_raw, _) = split_frontmatter(md);
        let fm = parse_frontmatter(fm_raw.unwrap());
        assert_eq!(fm_str(&fm, "标签"), Some("中文值"));
    }

    /// Important-1 续：漂移随行数累积，多字节结尾行上 off 可落进字符内部 →
    /// 非字符边界 slice panic（修复前 14 行中文 CRLF frontmatter 实测 panic）。
    #[test]
    fn frontmatter_crlf_many_multibyte_lines_do_not_panic() {
        let mut md = String::from("---\r\n");
        for i in 0..14 {
            md.push_str(&format!("键{i:02}: 中文值\r\n"));
        }
        md.push_str("---\r\n尾段正文。\r\n");
        let (fm_raw, body) = split_frontmatter(&md);
        let fm_raw = fm_raw.expect("闭合围栏应识别");
        assert_eq!(body, "尾段正文。\r\n");
        assert_eq!(fm_str(&parse_frontmatter(fm_raw), "键07"), Some("中文值"));
    }

    /// Important-2：frontmatter tags 与 body/title 同过 Redactor（R-M59-6
    /// 纵深——他牌文件的 tags 同可能夹凭据）。
    #[test]
    fn parse_file_redacts_frontmatter_tags() {
        let dir = tempfile::tempdir().unwrap();
        let md =
            "---\ntags: [\"sk-1234567890abcdef1234\", \"正常标签\"]\n---\n\n## 甲\n\n正文一段。\n";
        let p = dir.path().join("tagged.md");
        std::fs::write(&p, md).unwrap();
        let es = parse_file(&p, Format::Auto).unwrap();
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].tags, vec!["sk-***", "正常标签"], "tags 须已脱敏");
    }

    // ---- parse_file（盘上文件 + Auto 嗅探 + Redactor 公共尾步） ----

    #[test]
    fn parse_file_sniffs_auto_and_redacts_secrets() {
        let dir = tempfile::tempdir().unwrap();
        // 自由 md 形：`## ` 标题与正文都带 sk- 凭据（R-M59-6：body 与
        // title 都过 Redactor）
        let md = "## 部署密钥 sk-1234567890abcdef1234\n\n正文含 sk-9876543210abcdef9876。\n";
        let p = dir.path().join("rule.md");
        std::fs::write(&p, md).unwrap();
        let es = parse_file(&p, Format::Auto).unwrap();
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].title, "部署密钥 sk-***");
        assert_eq!(es[0].body, "正文含 sk-***。");
    }

    #[test]
    fn parse_file_reads_mirror_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("01ABC.md");
        std::fs::write(&p, MIRROR_MD).unwrap();
        let es = parse_file(&p, Format::Mirror).unwrap();
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].mtype.as_deref(), Some("semantic"));
        assert_eq!(es[0].scope.as_deref(), Some("personal:hjx"));
    }

    #[test]
    fn parse_file_missing_file_is_error() {
        assert!(parse_file(Path::new("/nonexistent/x.md"), Format::Auto).is_err());
    }

    // ---- mem0 / OpenMemory（M103 R4-E4） ----

    /// mem0 导出产状样例（宽容矩阵覆盖面：user_id/metadata.type/tags/
    /// 空白 memory/缺 uid）。
    const MEM0_JSON: &str = r#"[
        {"id":"m1","memory":"用户偏好暗色主题","user_id":"alice",
         "metadata":{"type":"preference","tags":["ui","theme"]},
         "created_at":"2026-01-01T00:00:00Z"},
        {"id":"m2","memory":"部署流程：先跑全量测试再合并","user_id":"bob",
         "metadata":null},
        {"id":"m3","memory":"   ","user_id":"alice"},
        {"memory":"无 id 条目（OpenMemory 超集冗余键吸收）","memory_id":"om1",
         "event":"ADD"}
    ]"#;

    #[test]
    fn mem0_happy_path_maps_fields_with_tolerant_fallbacks() {
        let es = parse_mem0(Path::new("export/mem0.json"), MEM0_JSON).unwrap();
        assert_eq!(es.len(), 3, "空白 memory 丢弃，其余三条保留");
        let e = &es[0];
        assert_eq!(e.body, "用户偏好暗色主题");
        assert_eq!(e.scope.as_deref(), Some("personal:alice"));
        // metadata.type "preference" 非五型 → None（T3 缺省 semantic）
        assert_eq!(e.mtype, None);
        assert_eq!(e.tags, vec!["ui", "theme"]);
        // title = body 截断（无标题概念）
        assert_eq!(e.title, "用户偏好暗色主题");
        // metadata:null 宽容 → mtype/tags 缺省
        assert_eq!(es[1].mtype, None);
        assert!(es[1].tags.is_empty());
        assert_eq!(es[1].scope.as_deref(), Some("personal:bob"));
        // OpenMemory 超集条目（无 user_id/run_id）→ scope None 落服务端缺省
        assert_eq!(es[2].scope, None);
    }

    #[test]
    fn mem0_illegal_or_unsafe_uids_degrade_to_default() {
        let raw = r#"[
            {"memory":"a 条目正文","user_id":""},
            {"memory":"b 条目正文","user_id":"../etc"},
            {"memory":"c 条目正文","user_id":"has space"},
            {"memory":"d 条目正文","run_id":"run-42"}
        ]"#;
        let es = parse_mem0(Path::new("m.json"), raw).unwrap();
        assert_eq!(es.len(), 4);
        assert_eq!(es[0].scope, None, "空 uid → 缺省");
        assert_eq!(es[1].scope, None, "路径段 uid 不安全 → 缺省");
        assert_eq!(es[2].scope, None, "含空白 uid 不安全 → 缺省");
        assert_eq!(
            es[3].scope.as_deref(),
            Some("personal:run-42"),
            "run_id 兜底"
        );
    }

    #[test]
    fn mem0_top_level_shape_errors() {
        assert!(parse_mem0(Path::new("a.json"), "不是 JSON").is_err());
        assert!(parse_mem0(Path::new("b.json"), r#"{"memory":"对象非数组"}"#).is_err());
    }

    #[test]
    fn sniff_mem0_json_array_with_memory_key() {
        assert_eq!(
            sniff(Path::new("export/dump.json"), MEM0_JSON),
            Format::Mem0,
            "JSON 数组 + 首元素 str memory 键"
        );
        // 非 mem0 JSON 数组不抢判（无 memory 键 → 兜底 clinerules）
        assert_eq!(
            sniff(Path::new("x.json"), r#"[{"body":"别的格式"}]"#),
            Format::Clinerules
        );
    }

    #[test]
    fn openmemory_dispatches_to_same_parser_with_distinct_key_prefix() {
        let es = parse_file_with_format(Path::new("om.json"), Format::OpenMemory).unwrap_err();
        // OpenMemory 与 mem0 同解析器——此处文件不存在即读盘错（分发臂可达即证）
        let _ = es;
        let tmp = std::env::temp_dir().join("lingtai-m103-openmemory-test.json");
        std::fs::write(&tmp, MEM0_JSON).unwrap();
        let (fmt, es) = parse_file_with_format(&tmp, Format::OpenMemory).unwrap();
        assert_eq!(fmt, Format::OpenMemory);
        assert_eq!(es.len(), 3);
        assert_eq!(fmt_key_name(Format::OpenMemory), "openmemory");
        assert_eq!(fmt_key_name(Format::Mem0), "mem0");
        let _ = std::fs::remove_file(&tmp);
    }
}
