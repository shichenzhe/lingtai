//! 公共抽取层（spec §5.3）：脱敏 / 切段 / session_id / at——规则自 M35
//! `convert_devlog` 原样提升，所有 adapter 共用（adapter 只读懂各家格式，
//! 产出 [`RawMsg`] 消息流；切段与脱敏统一在此施加）。

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

/// 时间窗上限（分）：窗内消息距窗锚 ≥ 此值 → 开新窗。
pub const WINDOW_MINS: i64 = 30;
/// 条数窗上限：满此条数 → 下一条开新窗。
pub const WINDOW_MSGS: usize = 20;
/// 段 content 截断上限（chars，字符边界）——对齐 dream encode 送 LLM 的
/// `MAX_CONTENT_CHARS`。
pub const MAX_SEGMENT_CHARS: usize = 24_000;

// ---- 脱敏（正则组 + 命中计数） ----

/// 单条脱敏规则：名（计数键）+ 正则 + 替换模板（`$1` 组引用可用）。
struct RedactRule {
    name: &'static str,
    rx: regex::Regex,
    repl: &'static str,
}

/// 凭据形态清单（自 convert_devlog 迁移；顺序即应用顺序，命中计数按规则
/// 独立累计——跨规则重叠各计各的，计数是观测面不是去重面）。
fn redact_rules() -> Vec<RedactRule> {
    use regex::Regex;
    vec![
        // omlx 推理端点 Bearer 密钥（`*` 需转义）
        RedactRule {
            name: "omlx-key",
            rx: Regex::new(r"hd123\*pos").unwrap(),
            repl: "***",
        },
        // OpenAI 风格 API key（含 sk-dev/sk-test 占位形态）
        RedactRule {
            name: "api-key",
            rx: Regex::new(r"\bsk-[A-Za-z0-9_\-]+").unwrap(),
            repl: "sk-***",
        },
        // Bearer 凭据串（字符类含 +/=——base64 padding 与 JWT 分隔符在载荷内合法）
        RedactRule {
            name: "bearer",
            rx: Regex::new(r"(?i)bearer\s+[A-Za-z0-9_\-\.*+/=]{8,}").unwrap(),
            repl: "Bearer ***",
        },
        // postgres DSN 密码段（保 scheme+user+host 结构只抹密码；空用户名形态同抹）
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
        // AWS 访问键 ID
        RedactRule {
            name: "aws-akid",
            rx: Regex::new(r"AKIA[0-9A-Z]{16}").unwrap(),
            repl: "AKIA***",
        },
        // JWT 三段串
        RedactRule {
            name: "jwt",
            rx: Regex::new(r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+").unwrap(),
            repl: "***",
        },
    ]
}

/// 脱敏器：规则 + 逐规则命中计数（`hits` 供 [`IngestStats`] 汇总）。
pub struct Redactor {
    rules: Vec<RedactRule>,
    /// 逐规则累计命中数（跨整个导入/扫描轮）。
    pub hits: BTreeMap<&'static str, usize>,
}

impl Redactor {
    pub fn new() -> Redactor {
        let hits = redact_rules().into_iter().map(|r| (r.name, 0)).collect();
        Redactor {
            rules: redact_rules(),
            hits,
        }
    }

    /// 就地脱敏（返回脱敏后文本；逐规则命中数在**本次输入**上计数，规则间
    /// 替换互不污染计数面）。
    pub fn scrub(&mut self, text: &str) -> String {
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

impl Default for Redactor {
    fn default() -> Self {
        Self::new()
    }
}

// ---- 消息与切段 ----

/// 一条可入段的消息（adapter 产出；脱敏由编排层施加后进入切段）。
#[derive(Debug, Clone, PartialEq)]
pub struct RawMsg {
    pub user: bool,
    /// 原始 timestamp 串（RFC3339，保真透传进段 at）。
    pub ts_raw: String,
    pub ts: DateTime<Utc>,
    pub text: String,
}

/// 输出段（wire 形态——落库所需的四字段 + project/agent；owner 是服务端
/// 身份面、machine 由调用方统一 [`machine_name`] 注入，均不在此结构）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IngestSegment {
    pub session_id: String,
    pub project: String,
    pub agent: String,
    /// 窗首消息 timestamp 原串（RFC3339 保真透传——勿用当前墙钟）。
    pub at: String,
    pub content: String,
}

/// 导入/扫描统计（stdout 摘要；跳过项逐因计数，不静默丢数据）。
#[derive(Debug, Default, PartialEq)]
pub struct IngestStats {
    pub files: usize,
    pub messages: usize,
    pub skipped_files: usize,
    pub segments: usize,
    pub segments_truncated: usize,
    pub redacted: BTreeMap<&'static str, usize>,
    /// M82：内嵌图片描述成功数（docs agent + llm.vision 在场时的占位行
    /// 替换，含缓存命中；CLI 汇入 ImportReport）。
    pub images_described: usize,
    /// M82：图片描述失败数（fail-open 原行保留——读/解码/VLM 失败各因）。
    pub images_failed: usize,
}

impl std::fmt::Display for IngestStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let red: Vec<String> = self
            .redacted
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        write!(
            f,
            "files {} | messages {} | segments {} (truncated {}) | skipped files {} | redacted: {}",
            self.files,
            self.messages,
            self.segments,
            self.segments_truncated,
            self.skipped_files,
            red.join(" ")
        )
    }
}

/// 按字符边界截断（chars 计数，对齐 dream encode 的 truncate_chars 语义）。
pub fn truncate_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 单会话切段：30 分钟窗或 20 条消息先到者切（窗锚 = 窗首消息 ts；后续
/// 消息距锚 ≥30min 开新窗——即使条数未满）。段序 = 消息序（文件序）。
/// `session_key` 来源于 adapter（文件 stem 或库内 id）；`-wNNN` 后缀保每窗
/// 独立成行（capture upsert 键 = (owner, machine, session_id)，同键多窗
/// 段会互相 DELETE+INSERT 替换——后缀防互吃）。
/// M91 T7 起 thin 包装：切段本体在 [`segment_with_indices`]（段 ↔ 消息
/// 下标映射的公共层辅助，eval 段↔轮 gold 消费），本口签名/行为零改动。
pub fn segment_session(
    agent: &str,
    project: &str,
    session_key: &str,
    msgs: Vec<RawMsg>,
    st: &mut IngestStats,
) -> Vec<IngestSegment> {
    segment_with_indices(agent, project, session_key, msgs, st)
        .into_iter()
        .map(|(seg, _)| seg)
        .collect()
}

/// [`segment_session`] 的带下标形态（M91 T7）：每段随附**窗内消息下标集**
///（输入 `msgs` 的 0 起下标，段序保序）——切段消费方需要「段 ↔ 消息」
/// 映射时免重放外挂推算（eval 管线化播种的段↔轮 gold 判定：gold 轮 ∈
/// 段覆盖集即命中）。切段判定/截断/命名与 [`segment_session`] 同一实现
/// 单点（本函数是本体，后者是薄包装——两口行为由同源保证等价）。
pub fn segment_with_indices(
    agent: &str,
    project: &str,
    session_key: &str,
    msgs: Vec<RawMsg>,
    st: &mut IngestStats,
) -> Vec<(IngestSegment, Vec<usize>)> {
    let mut out: Vec<(IngestSegment, Vec<usize>)> = Vec::new();
    let mut win: Vec<(usize, &RawMsg)> = Vec::with_capacity(WINDOW_MSGS);
    let window = chrono::Duration::minutes(WINDOW_MINS);
    fn flush(
        agent: &str,
        project: &str,
        session_key: &str,
        win: &mut Vec<(usize, &RawMsg)>,
        out: &mut Vec<(IngestSegment, Vec<usize>)>,
        st: &mut IngestStats,
    ) {
        if win.is_empty() {
            return;
        }
        let mut content = win
            .iter()
            .map(|(_, m)| format!("{} {}", if m.user { "[U]" } else { "[A]" }, m.text))
            .collect::<Vec<_>>()
            .join("\n");
        if content.chars().count() > MAX_SEGMENT_CHARS {
            content = truncate_chars(&content, MAX_SEGMENT_CHARS);
            st.segments_truncated += 1;
        }
        let session_id = format!("{session_key}-w{:03}", out.len() + 1);
        out.push((
            IngestSegment {
                session_id,
                project: project.to_string(),
                agent: agent.to_string(),
                at: win[0].1.ts_raw.clone(),
                content,
            },
            // 窗内消息下标集（0 起输入序——段 ↔ 消息映射的事实体）
            win.iter().map(|(i, _)| *i).collect(),
        ));
        win.clear();
    }
    for (i, m) in msgs.iter().enumerate() {
        if let Some((_, anchor)) = win.first() {
            let span = m.ts.signed_duration_since(anchor.ts);
            if span >= window || win.len() >= WINDOW_MSGS {
                flush(agent, project, session_key, &mut win, &mut out, st);
            }
        }
        win.push((i, m));
    }
    flush(agent, project, session_key, &mut win, &mut out, st);
    out
}

/// machine 字段统一口径（spec §5.3）：`hostname -s`（修正 convert_devlog
/// 曾错填 agent 名的旧口径；取不到时兜底常量，绝不留空串入键）。
pub fn machine_name() -> String {
    std::process::Command::new("hostname")
        .arg("-s")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown-host".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(ts: &str, user: bool, text: &str) -> RawMsg {
        RawMsg {
            user,
            ts_raw: ts.to_string(),
            ts: DateTime::parse_from_rfc3339(ts)
                .unwrap()
                .with_timezone(&Utc),
            text: text.to_string(),
        }
    }

    /// 十二规则中实测高频六规则：逐规则命中抹除 + 计数 + DSN 保结构。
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

    /// 四条保险形态（GitHub PAT / Slack / GitLab PAT / Google key）+ DSN
    /// 空用户名 + Bearer base64 padding 载荷。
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
    /// 各段 at = 窗首消息 ts 原串；agent/project 由调用方注入段上。
    #[test]
    fn segmentation_cuts_on_time_window() {
        let msgs = vec![
            mk("2026-11-15T02:00:00Z", true, "m"),
            mk("2026-11-15T02:29:59Z", true, "m"),
            mk("2026-11-15T02:30:00Z", true, "m"), // 距锚恰好 30min → 新窗
        ];
        let mut st = IngestStats::default();
        let segs = segment_session("pi", "myproj", "sess-t", msgs, &mut st);
        assert_eq!(segs.len(), 2, "30min 边界（≥）开新窗");
        assert_eq!(segs[0].at, "2026-11-15T02:00:00Z");
        assert_eq!(segs[1].at, "2026-11-15T02:30:00Z", "新窗锚 = 边界消息 ts");
        assert_eq!(segs[0].session_id, "sess-t-w001");
        assert_eq!(segs[1].session_id, "sess-t-w002");
        assert_eq!(segs[0].agent, "pi");
        assert_eq!(segs[0].project, "myproj");
    }

    /// 条数切：第 21 条消息开新窗（时间未到 30min）；角色前缀逐条标注。
    #[test]
    fn segmentation_cuts_on_message_count() {
        let msgs: Vec<RawMsg> = (0..21)
            .map(|i| {
                let ts = format!("2026-11-15T02:{:02}:{:02}Z", i / 60, i % 60);
                mk(&ts, i % 2 == 0, &format!("m{i}"))
            })
            .collect();
        let mut st = IngestStats::default();
        let segs = segment_session("codex", "p", "sess-c", msgs, &mut st);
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
        let msgs = vec![mk("2026-11-15T02:00:00Z", true, &long)];
        let mut st = IngestStats::default();
        let segs = segment_session("pi", "p", "sess-x", msgs, &mut st);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].content.chars().count(), MAX_SEGMENT_CHARS);
        assert!(segs[0].content.starts_with("[U] "), "前缀在截断后保留");
        assert!(
            segs[0].content.ends_with('字'),
            "字符边界不劈字（尾字符完整）"
        );
        assert_eq!(st.segments_truncated, 1);
    }

    /// 段四字段由调用方注入（machine/owner 不在段上——machine 统一
    /// machine_name()，见 spec §5.3 口径修正）；machine_name 非空。
    #[test]
    fn segment_machine_agent_project_are_caller_supplied() {
        let msgs = vec![mk("2026-11-15T02:00:00Z", true, "m")];
        let mut st = IngestStats::default();
        let segs = segment_session("codex", "myproj", "s1", msgs, &mut st);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].session_id, "s1-w001");
        assert_eq!(segs[0].at, "2026-11-15T02:00:00Z");
        assert_eq!(segs[0].content, "[U] m");
        assert!(!machine_name().is_empty(), "hostname -s 非空兜底");
    }

    /// M91 T7：带下标形态的段 ↔ 消息映射——三轮两窗切（时间窗），各段
    /// 随附窗内消息下标集（0 起输入序，段序保序）；与 [`segment_session`]
    /// 薄包装同源等价（段字段逐一相等）。
    #[test]
    fn segment_with_indices_maps_windows_to_message_indices() {
        let msgs = vec![
            mk("2026-11-15T02:00:00Z", true, "m0"),
            mk("2026-11-15T02:10:00Z", false, "m1"),
            mk("2026-11-15T02:40:00Z", true, "m2"), // 距锚 40min → 新窗
        ];
        let mut st = IngestStats::default();
        let idx_segs = segment_with_indices("eval", "synth", "k", msgs, &mut st);
        assert_eq!(idx_segs.len(), 2, "40min 跨窗切成两段");
        assert_eq!(idx_segs[0].1, vec![0, 1], "段 1 覆盖轮 0/1");
        assert_eq!(idx_segs[1].1, vec![2], "段 2 覆盖轮 2");
        assert_eq!(idx_segs[0].0.session_id, "k-w001");
        assert_eq!(idx_segs[1].0.session_id, "k-w002");
        // 与薄包装同源等价：同输入下段字段逐一相等
        let msgs2 = vec![
            mk("2026-11-15T02:00:00Z", true, "m0"),
            mk("2026-11-15T02:10:00Z", false, "m1"),
            mk("2026-11-15T02:40:00Z", true, "m2"),
        ];
        let mut st2 = IngestStats::default();
        let plain = segment_session("eval", "synth", "k", msgs2, &mut st2);
        let idx_plain: Vec<IngestSegment> = idx_segs.into_iter().map(|(seg, _)| seg).collect();
        assert_eq!(plain, idx_plain, "两口切段行为同源等价");
    }
}
