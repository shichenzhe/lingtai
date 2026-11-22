//! Claude Code 会话 jsonl → transcripts dataset JSON（M35 devpipeline
//! Task 2 自举采集器，cargo example 形态，不进 CI）：
//!
//! ```bash
//! cargo run -p lingtai-cli --example convert_devlog -- <jsonl目录> <out.json>
//! # 产物逐段喂：scripts/devlog-bootstrap.sh（capture payload.at 时间保真）
//! ```
//!
//! ## 输入（现场实测 2026-11-22：8 会话 / 348MB / 12270 条 user|assistant 行）
//!
//! `~/.claude/projects/<dir>/*.jsonl`——逐行 JSON，字段路径（小样本探查）：
//! - `type`：`user` / `assistant` 之外（attachment/api-request/queue-operation
//!   …）整行跳过；
//! - `message.content`：string 或 parts 数组——**只取 `type=="text"` 的
//!   part.text**（剥离 thinking / tool_use / tool_result / mcp_tool_use /
//!   mcp_tool_result——工具往返与思考链不是会话语义正文）；
//! - `timestamp`：RFC3339（事件时间——M35-T1 起 transcripts.at 是检索
//!   时间上下文与 `lt:t:` 指针日期面的事实源，本脚本透传窗首消息原串，
//!   **绝不用当前墙钟**）。
//!
//! ## 脱敏（正则组 + 命中计数，stderr 摘要）
//!
//! 凭据形态从会话实际出现整理（2026-11-22 全量扫描）：`hd123*pos`
//! （omlx 推理端点密钥，374 处）、`sk-` 前缀 API key、`Bearer <token>`
//! 串、postgres/postgresql DSN 密码段（1157 处，保留 scheme+user+host
//! 结构只抹密码；空用户名形态 `://:pass@` 同抹）、AWS AKIA 访问键、
//! JWT 三段；另有四条零实测命中的保险形态（T2 评审 F6：GitHub PAT /
//! Slack / GitLab PAT / Google key——语料一旦混入即命中，成本低收益稳）。
//! 替换后语料仍保留上下文结构（DSN → `postgresql://user:***@host`）。
//!
//! ## 切段（窗语义）
//!
//! 按会话（jsonl 文件）+ 时间窗聚合：**每 30 分钟窗或 20 条消息，先到
//! 者切**——窗以首条消息 timestamp 为锚，后续消息距锚 ≥30min 开新窗；
//! 窗内满 20 条开新窗。段 content = 消息拼接（`[U] `/`[A] ` 角色前缀，
//! 换行连接），段内超 24k chars 按字符边界截断（对齐 dream encode 的
//! `MAX_CONTENT_CHARS = 24_000` 送 LLM 上限——更长前缀也会被 encode 截）。
//!
//! ## 输出与 session_id 口径（对存储语义的现场裁定）
//!
//! `[{"owner":"default","machine":"claude-code","session_id":…,"at":…,
//! "content":…}]`。**session_id = `<文件名去扩展>-w<NNN>`（窗序号零填
//! 3 位）**，非裸文件名：capture 的 upsert 键 = (owner, machine,
//! session_id)（M2-2 服务端去重，M18 起 owner 入键）——同 session_id 的
//! 多窗段会互相 DELETE+INSERT 替换（且 Rewrite 触发旧段记忆软失效），
//! 语料会被自己吃掉；`-wNNN` 后缀保每窗独立成行，stem 保留可溯会话。
//!
//! 未知字段一律忽略（serde_json::Value 手取，保守不炸；坏行/缺 timestamp
//! 行逐因计数跳过，不静默丢数据——stderr 摘要可见）。

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use regex::Regex;

/// 窗时长上限（分）：窗内消息距窗锚 ≥ 此值 → 开新窗。
const WINDOW_MINS: i64 = 30;
/// 窗消息条数上限：满此条数 → 下一条开新窗。
const WINDOW_MSGS: usize = 20;
/// 段 content 截断上限（chars，字符边界）——对齐 dream encode 送 LLM 的
/// `MAX_CONTENT_CHARS`（lingtai-dream encode.rs）。
const MAX_SEGMENT_CHARS: usize = 24_000;

// ---- 脱敏正则组（内置常量清单；命中计数进 Stats） ----

/// 单条脱敏规则：名（计数键）+ 正则 + 替换模板（`$1` 组引用可用）。
struct RedactRule {
    name: &'static str,
    rx: Regex,
    repl: &'static str,
}

/// 凭据形态清单（会话实际出现整理，见文件头）。顺序即应用顺序；命中
/// 计数按规则独立累计（跨规则重叠各计各的——计数是观测面不是去重面）。
fn redact_rules() -> Vec<RedactRule> {
    vec![
        // omlx 推理端点 Bearer 密钥（实测 374 处；`*` 需转义）
        RedactRule {
            name: "omlx-key",
            rx: Regex::new(r"hd123\*pos").unwrap(),
            repl: "***",
        },
        // OpenAI 风格 API key（含 sk-dev/sk-test 占位形态——占位也无语料价值）
        RedactRule {
            name: "api-key",
            rx: Regex::new(r"\bsk-[A-Za-z0-9_\-]+").unwrap(),
            repl: "sk-***",
        },
        // Bearer 凭据串（Authorization 头 / 文档示例里的随形密钥；字符类
        // 含 +/=——base64 padding 与 JWT 分隔符在 Bearer 载荷内合法）
        RedactRule {
            name: "bearer",
            rx: Regex::new(r"(?i)bearer\s+[A-Za-z0-9_\-\.*+/=]{8,}").unwrap(),
            repl: "Bearer ***",
        },
        // postgres DSN 密码段（实测 1157 处；保 scheme+user+host 结构只抹
        // 密码；user 段 `*` 量词——空用户名形态 `://:pass@` 同抹）
        RedactRule {
            name: "dsn-password",
            rx: Regex::new(r"(?i)\b((?:postgres|postgresql)://[^/\s:@]*):([^@\s]+)@").unwrap(),
            repl: "$1:***@",
        },
        // GitHub PAT（ghp_/gho_/ghu_/ghs_/ghr_ 前缀 + 20 位以上载荷）
        RedactRule {
            name: "github-pat",
            rx: Regex::new(r"gh[pousr]_[A-Za-z0-9]{20,}").unwrap(),
            repl: "ghp_***",
        },
        // Slack token（xoxb-/xoxp-/xoxa-/xoxr-/xoxs- 前缀）
        RedactRule {
            name: "slack-token",
            rx: Regex::new(r"xox[baprs]-[A-Za-z0-9\-]{10,}").unwrap(),
            repl: "xox-***",
        },
        // GitLab PAT（glpat- 前缀）
        RedactRule {
            name: "gitlab-pat",
            rx: Regex::new(r"glpat-[A-Za-z0-9_\-]{20,}").unwrap(),
            repl: "glpat-***",
        },
        // Google API key（AIza 前缀 + 30 位以上载荷）
        RedactRule {
            name: "google-key",
            rx: Regex::new(r"AIza[0-9A-Za-z_\-]{30,}").unwrap(),
            repl: "AIza***",
        },
        // AWS 访问键 ID（实测 24 处）
        RedactRule {
            name: "aws-akid",
            rx: Regex::new(r"AKIA[0-9A-Z]{16}").unwrap(),
            repl: "AKIA***",
        },
        // JWT 三段串（实测 2 处）
        RedactRule {
            name: "jwt",
            rx: Regex::new(r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+").unwrap(),
            repl: "***",
        },
    ]
}

/// 脱敏器：规则 + 逐规则命中计数（borrow 侧 `hits` 供 Stats 汇总）。
struct Redactor {
    rules: Vec<RedactRule>,
    hits: BTreeMap<&'static str, usize>,
}

impl Redactor {
    fn new() -> Redactor {
        let hits = redact_rules().into_iter().map(|r| (r.name, 0)).collect();
        Redactor {
            rules: redact_rules(),
            hits,
        }
    }

    /// 就地脱敏（返回脱敏后文本；逐规则命中数累计进 `hits`——在**本次
    /// 输入**上计数，规则间替换互不污染计数面）。
    fn scrub(&mut self, text: &str) -> String {
        let mut out = text.to_string();
        for rule in &self.rules {
            let hits = rule.rx.find_iter(text).count();
            if hits > 0 {
                out = rule.rx.replace_all(&out, rule.repl).into_owned();
                *self.hits.entry(rule.name).or_insert(0) += hits;
            }
        }
        out
    }
}

// ---- jsonl 解析 ----

/// 一条可入段的消息（已脱敏、非空文本）。
struct Msg {
    user: bool,
    /// 原始 timestamp 串（RFC3339，保真透传进段 at）
    ts_raw: String,
    ts: DateTime<Utc>,
    text: String,
}

/// `message.content` → 纯文本：string 直取；parts 数组只取 `type=="text"`
/// 的 `text` 字段（thinking/tool_use/tool_result/mcp_* 全剥离——见文件头）。
fn extract_text(content: &serde_json::Value) -> String {
    match content {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter_map(|p| {
                if p.get("type").and_then(serde_json::Value::as_str) == Some("text") {
                    p.get("text").and_then(serde_json::Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<&str>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 单文件（= 单会话）解析：逐行取 type==user/assistant 的文本消息并脱敏。
/// 坏行/缺 timestamp/空文本逐因计数（观测面，不静默）。
fn parse_session(path: &Path, redactor: &mut Redactor, st: &mut Stats) -> Result<Vec<Msg>> {
    let raw = std::fs::read_to_string(path).with_context(|| format!("读取 {}", path.display()))?;
    let mut msgs = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let v: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                st.skipped_bad_line += 1;
                continue;
            }
        };
        let ty = v.get("type").and_then(serde_json::Value::as_str);
        if !matches!(ty, Some("user") | Some("assistant")) {
            st.skipped_other_type += 1;
            continue;
        }
        let Some(ts_raw) = v
            .get("timestamp")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            st.skipped_no_timestamp += 1;
            continue;
        };
        let Ok(ts) = DateTime::parse_from_rfc3339(&ts_raw).map(|t| t.with_timezone(&Utc)) else {
            st.skipped_bad_timestamp += 1;
            continue;
        };
        let content = v
            .get("message")
            .and_then(|m| m.get("content"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let text = extract_text(&content);
        if text.trim().is_empty() {
            st.skipped_blank_text += 1;
            continue;
        }
        let text = redactor.scrub(&text);
        msgs.push(Msg {
            user: ty == Some("user"),
            ts_raw,
            ts,
            text,
        });
    }
    Ok(msgs)
}

// ---- 切段 ----

/// 输出段（dataset JSON 的 wire 形态——brief 五字段）。
#[derive(Debug, serde::Serialize, PartialEq)]
struct OutSegment {
    owner: &'static str,
    machine: &'static str,
    session_id: String,
    /// 窗首消息 timestamp 原串（RFC3339 保真透传——勿用当前墙钟）
    at: String,
    content: String,
}

/// 按字符边界截断（chars 计数，对齐 dream encode 的 truncate_chars 语义）。
fn truncate_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 单会话切段：30 分钟窗或 20 条消息先到者切（窗锚 = 窗首消息 ts；
/// 后续消息距锚 ≥30min 开新窗——即使条数未满）。段序 = 消息序（文件序）。
fn segment_session(stem: &str, msgs: Vec<Msg>, st: &mut Stats) -> Vec<OutSegment> {
    let mut out = Vec::new();
    let mut win: Vec<&Msg> = Vec::with_capacity(WINDOW_MSGS);
    let window = chrono::Duration::minutes(WINDOW_MINS);
    let flush = |win: &mut Vec<&Msg>, out: &mut Vec<OutSegment>, st: &mut Stats| {
        if win.is_empty() {
            return;
        }
        let mut content = win
            .iter()
            .map(|m| format!("{} {}", if m.user { "[U]" } else { "[A]" }, m.text))
            .collect::<Vec<_>>()
            .join("\n");
        if content.chars().count() > MAX_SEGMENT_CHARS {
            content = truncate_chars(&content, MAX_SEGMENT_CHARS);
            st.segments_truncated += 1;
        }
        // 段 id：<stem>-w<NNN>（upsert 键语义裁定，见文件头）
        let session_id = format!("{stem}-w{:03}", out.len() + 1);
        out.push(OutSegment {
            owner: "default",
            machine: "claude-code",
            session_id,
            at: win[0].ts_raw.clone(),
            content,
        });
        win.clear();
    };
    for m in &msgs {
        if let Some(anchor) = win.first() {
            let span = m.ts.signed_duration_since(anchor.ts);
            if span >= window || win.len() >= WINDOW_MSGS {
                flush(&mut win, &mut out, st);
            }
        }
        win.push(m);
    }
    flush(&mut win, &mut out, st);
    out
}

// ---- 统计 ----

/// 转换统计（stderr 摘要；跳过项逐因计数，不静默丢数据）。
#[derive(Debug, Default, PartialEq)]
struct Stats {
    files: usize,
    messages: usize,
    skipped_bad_line: usize,
    skipped_other_type: usize,
    skipped_no_timestamp: usize,
    skipped_bad_timestamp: usize,
    skipped_blank_text: usize,
    segments: usize,
    segments_truncated: usize,
    redacted: BTreeMap<&'static str, usize>,
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let red: Vec<String> = self
            .redacted
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        write!(
            f,
            "files {} | messages {} | segments {} (truncated {}) | skipped: bad-line {} \
             other-type {} no-timestamp {} bad-timestamp {} blank-text {} | redacted: {}",
            self.files,
            self.messages,
            self.segments,
            self.segments_truncated,
            self.skipped_bad_line,
            self.skipped_other_type,
            self.skipped_no_timestamp,
            self.skipped_bad_timestamp,
            self.skipped_blank_text,
            red.join(" ")
        )
    }
}

/// 目录 → dataset JSON（确定性：文件名字典序 = 会话序，段序 = 文件内序）。
fn convert_dir(dir: &Path) -> Result<(Vec<OutSegment>, Stats)> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("读取目录 {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("目录无 .jsonl 文件：{}", dir.display());
    }
    let mut redactor = Redactor::new();
    let mut st = Stats::default();
    let mut out = Vec::new();
    for f in &files {
        let stem = f
            .file_stem()
            .and_then(|s| s.to_str())
            .context("文件名非 UTF-8")?
            .to_string();
        let msgs = parse_session(f, &mut redactor, &mut st)?;
        st.files += 1;
        st.messages += msgs.len();
        out.extend(segment_session(&stem, msgs, &mut st));
    }
    st.segments = out.len();
    st.redacted = redactor.hits;
    Ok((out, st))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        bail!(
            "用法：cargo run -p lingtai-cli --example convert_devlog -- <jsonl目录> <out.json>（输入输出口径见文件头注释）"
        );
    }
    let (segments, stats) = convert_dir(Path::new(&args[1]))?;
    if segments.is_empty() {
        bail!(
            "转换结果为空（messages {} / segments {}）——检查输入目录是否为 Claude Code 会话 jsonl",
            stats.messages,
            stats.segments
        );
    }
    let out = serde_json::to_string_pretty(&segments)? + "\n";
    std::fs::write(&args[2], out).with_context(|| format!("写入 {}", args[2]))?;
    eprintln!("{stats}");
    eprintln!("written {} -> {}", args[1], args[2]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小 jsonl 行集：user string content / assistant parts（text +
    /// thinking + tool_use + tool_result + mcp_tool_use）/ 非 user|assistant
    /// 行 / 空文本行——只留 2 条文本消息。
    const MINI: &str = r#"{"type":"queue-operation","timestamp":"2026-11-15T02:10:05.016Z"}
{"type":"user","timestamp":"2026-11-15T02:10:05.100Z","message":{"role":"user","content":"客户端存在的意义是什么？"}}
{"type":"assistant","timestamp":"2026-11-15T02:10:09.500Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"内部推理应剥离"},{"type":"text","text":"分层记忆的检索入口。"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}},{"type":"tool_result","content":"文件列表"},{"type":"mcp_tool_use","name":"graph"}]}}
{"type":"user","timestamp":"2026-11-15T02:11:00.000Z","message":{"role":"user","content":[{"type":"text","text":"   "}]}}
{"type":"summary","timestamp":"2026-11-15T02:12:00.000Z","summary":"会话摘要行不入语料"}
{"type":"user","message":{"role":"user","content":"缺 timestamp 应跳过"}}
not-json-at-all
"#;

    fn parse_mini() -> (Vec<Msg>, Stats) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sess-a.jsonl");
        std::fs::write(&p, MINI).unwrap();
        let mut red = Redactor::new();
        let mut st = Stats::default();
        let msgs = parse_session(&p, &mut red, &mut st).unwrap();
        st.redacted = red.hits;
        (msgs, st)
    }

    #[test]
    fn parses_text_only_and_strips_tool_thinking_parts() {
        let (msgs, st) = parse_mini();
        assert_eq!(msgs.len(), 2, "只留 2 条非空文本消息：{st:?}");
        assert!(msgs[0].user, "首条是 user");
        assert_eq!(msgs[0].text, "客户端存在的意义是什么？");
        assert!(!msgs[1].user, "次条是 assistant");
        assert_eq!(
            msgs[1].text, "分层记忆的检索入口。",
            "thinking/tool_use/tool_result/mcp_tool_use 全剥离，只留 text part"
        );
        assert_eq!(msgs[0].ts_raw, "2026-11-15T02:10:05.100Z", "ts 原串保真");
        // 跳过计数：坏行 1 + queue-operation 1 + summary 1 + 空文本 1 +
        // 缺 timestamp 1
        assert_eq!(st.skipped_bad_line, 1);
        assert_eq!(st.skipped_other_type, 2);
        assert_eq!(st.skipped_no_timestamp, 1);
        assert_eq!(st.skipped_blank_text, 1);
    }

    #[test]
    fn redaction_hits_each_rule_and_counts() {
        let mut red = Redactor::new();
        let text = "key hd123*pos and sk-abc123XYZ plus Bearer hd123*pos; \
                    dsn postgresql://lingtai:lingtai@127.0.0.1:15432/lingtai_test and \
                    plain postgres://u:secret@db host; AKIA6KXJSKKNFOCF7G4B and \
                    jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.SflKxwRJSMeKKF2QT4";
        let out = red.scrub(text);
        assert!(!out.contains("hd123*pos"), "omlx key 抹除：{out}");
        assert!(!out.contains("sk-abc123XYZ"), "api key 抹除：{out}");
        assert!(!out.contains("Bearer hd123"), "bearer 串抹除：{out}");
        assert!(
            out.contains("postgresql://lingtai:***@127.0.0.1:15432/lingtai_test"),
            "DSN 保结构只抹密码：{out}"
        );
        assert!(
            out.contains("postgres://u:***@db"),
            "postgres 短 scheme 同款：{out}"
        );
        assert!(
            !out.contains("AKIA6KXJSKKNFOCF7G4B"),
            "AWS akid 抹除：{out}"
        );
        assert!(!out.contains("eyJhbGciOiJIUzI1NiJ9."), "JWT 抹除：{out}");
        assert_eq!(
            red.hits["omlx-key"], 2,
            "hd123*pos 两处（裸串 + Bearer 内）"
        );
        assert_eq!(red.hits["api-key"], 1);
        assert_eq!(red.hits["bearer"], 1);
        assert_eq!(red.hits["dsn-password"], 2);
        assert_eq!(red.hits["aws-akid"], 1);
        assert_eq!(red.hits["jwt"], 1);
    }

    /// T2 评审 F6：四条保险形态（GitHub PAT / Slack / GitLab PAT /
    /// Google key）+ DSN 空用户名 + Bearer base64 padding 载荷。
    #[test]
    fn redaction_covers_insurance_shapes_and_empty_dsn_user() {
        let mut red = Redactor::new();
        let text = "ghp_16C7e42F29RETRO3356f2C0f66B7fd9edB0E3f60A \
                    xoxb-123456789012-1234567890123-abcdefabcdef \
                    glpat-AbCdEfGhIjKlMnOpQrStUv \
                    AIzaSyA1bC2dE3fG4hI5jK6lM7nO8pQ9rS0tU1v \
                    empty-user postgresql://:secretword@db.internal:5432/x \
                    base64 Bearer YWJjZGVmZ2hpamtsbW4=";
        let out = red.scrub(text);
        assert!(!out.contains("ghp_16C7e42F"), "GitHub PAT 抹除：{out}");
        assert!(
            !out.contains("xoxb-123456789012"),
            "Slack token 抹除：{out}"
        );
        assert!(!out.contains("glpat-AbCdEfGh"), "GitLab PAT 抹除：{out}");
        assert!(!out.contains("AIzaSyA1bC2d"), "Google key 抹除：{out}");
        assert!(
            out.contains("postgresql://:***@db.internal:5432/x"),
            "空用户名 DSN 同抹密码段：{out}"
        );
        assert!(
            !out.contains("YWJjZGVmZ2hpamtsbW4="),
            "base64 padding 载荷抹除：{out}"
        );
        assert_eq!(red.hits["github-pat"], 1);
        assert_eq!(red.hits["slack-token"], 1);
        assert_eq!(red.hits["gitlab-pat"], 1);
        assert_eq!(red.hits["google-key"], 1);
        assert_eq!(red.hits["dsn-password"], 1);
        assert_eq!(red.hits["bearer"], 1);
    }

    /// 时间窗切：距窗锚 ≥30min 的消息开新窗（即使条数远未满 20）；
    /// 各段 at = 窗首消息 ts 原串。
    #[test]
    fn segmentation_cuts_on_time_window() {
        let mk = |ts: &str| Msg {
            user: true,
            ts_raw: ts.to_string(),
            ts: DateTime::parse_from_rfc3339(ts)
                .unwrap()
                .with_timezone(&Utc),
            text: "m".into(),
        };
        let msgs = vec![
            mk("2026-11-15T02:00:00Z"),
            mk("2026-11-15T02:29:59Z"),
            mk("2026-11-15T02:30:00Z"), // 距锚恰好 30min → 新窗
        ];
        let mut st = Stats::default();
        let segs = segment_session("sess-t", msgs, &mut st);
        assert_eq!(segs.len(), 2, "30min 边界（≥）开新窗");
        assert_eq!(segs[0].at, "2026-11-15T02:00:00Z");
        assert_eq!(segs[1].at, "2026-11-15T02:30:00Z", "新窗锚 = 边界消息 ts");
        assert_eq!(segs[0].session_id, "sess-t-w001");
        assert_eq!(segs[1].session_id, "sess-t-w002");
    }

    /// 条数切：第 21 条消息开新窗（时间未到 30min）；角色前缀逐条标注。
    #[test]
    fn segmentation_cuts_on_message_count() {
        let msgs: Vec<Msg> = (0..21)
            .map(|i| Msg {
                user: i % 2 == 0,
                ts_raw: format!("2026-11-15T02:{:02}:{:02}Z", i / 60, i % 60),
                ts: DateTime::parse_from_rfc3339(&format!(
                    "2026-11-15T02:{:02}:{:02}Z",
                    i / 60,
                    i % 60
                ))
                .unwrap()
                .with_timezone(&Utc),
                text: format!("m{i}"),
            })
            .collect();
        let mut st = Stats::default();
        let segs = segment_session("sess-c", msgs, &mut st);
        assert_eq!(segs.len(), 2, "满 20 条先于时间窗切");
        let l0: Vec<&str> = segs[0].content.lines().collect();
        assert_eq!(l0.len(), 20);
        assert_eq!(l0[0], "[U] m0", "user 前缀 [U]");
        assert_eq!(l0[1], "[A] m1", "assistant 前缀 [A]");
        assert_eq!(segs[1].content, "[U] m20", "第 21 条独占新窗");
    }

    /// 段内截断：>24k chars 按字符边界截到上限并计数（对齐 encode 上限）。
    #[test]
    fn segment_truncates_at_char_boundary() {
        let long = "字".repeat(30_000);
        let msgs = vec![Msg {
            user: true,
            ts_raw: "2026-11-15T02:00:00Z".into(),
            ts: DateTime::parse_from_rfc3339("2026-11-15T02:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            text: long,
        }];
        let mut st = Stats::default();
        let segs = segment_session("sess-x", msgs, &mut st);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].content.chars().count(), MAX_SEGMENT_CHARS);
        assert!(segs[0].content.starts_with("[U] "), "前缀在截断后保留");
        assert!(
            segs[0].content.ends_with('字'),
            "字符边界不劈字（尾字符完整）"
        );
        assert_eq!(st.segments_truncated, 1);
    }

    /// 目录级集成：文件名字典序、stem 入 session_id、wire 五字段齐。
    #[test]
    fn convert_dir_emits_dataset_wire() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("b-sess.jsonl"),
            r#"{"type":"user","timestamp":"2026-11-16T08:00:00Z","message":{"role":"user","content":"B 会话"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("a-sess.jsonl"),
            r#"{"type":"assistant","timestamp":"2026-11-15T01:00:00Z","message":{"role":"assistant","content":[{"type":"text","text":"A 会话第一段"},{"type":"text","text":"续"}]}}
{"type":"user","timestamp":"2026-11-15T09:00:00Z","message":{"role":"user","content":"八小时后新窗"}}"#,
        )
        .unwrap();
        let (segs, st) = convert_dir(dir.path()).unwrap();
        assert_eq!(st.files, 2);
        assert_eq!(segs.len(), 3, "a 两窗 + b 一窗");
        // 文件名字典序：a-sess 先
        assert_eq!(segs[0].session_id, "a-sess-w001");
        assert_eq!(segs[1].session_id, "a-sess-w002");
        assert_eq!(segs[2].session_id, "b-sess-w001");
        assert_eq!(segs[0].at, "2026-11-15T01:00:00Z");
        assert_eq!(
            segs[0].content, "[A] A 会话第一段\n续",
            "多 text part 换行拼接"
        );
        assert_eq!(segs[1].at, "2026-11-15T09:00:00Z");
        // wire 形态锁五字段
        let json = serde_json::to_value(&segs).unwrap();
        assert_eq!(json[0]["owner"], "default");
        assert_eq!(json[0]["machine"], "claude-code");
    }
}
