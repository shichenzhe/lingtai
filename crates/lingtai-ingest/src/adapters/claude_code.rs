//! Claude Code adapter（spec §5.4）。
//!
//! 源：`~/.claude/projects/<项目目录编码>/*.jsonl`，逐行 JSON 事件流——
//! 只取 `type` ∈ {user, assistant} 行的 `message.content` 文本（string 直取；
//! parts 数组取 `type=="text"` 的 part 与 image part 的引用占位行——顶层
//! 与 tool_result 内的 image 均产 `[图片 sha256=… mime=…]` 占位，本体留源文件；
//! thinking/tool_use/mcp_* 及 tool_result 的 text 仍剥离）；`timestamp` 必需
//! （RFC3339 原串保真透传）；空文本跳过。
//! project = 首条消息 `cwd` 的目录名（取不到回落到文件父目录名——Claude Code
//! 的项目目录名是编码后的 cwd）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// Claude Code 适配器。
pub struct ClaudeCodeAdapter;

impl AgentAdapter for ClaudeCodeAdapter {
    fn agent(&self) -> &'static str {
        "claude-code"
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        dirs::home_dir()
            .map(|h| h.join(".claude/projects"))
            .into_iter()
            .collect()
    }

    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> Result<Vec<SessionFile>> {
        list_jsonl_dir(root, since)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let project = file.project.clone().unwrap_or_else(|| {
            file.path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "claude-code".to_string())
        });
        let session_key = file
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "session".to_string());
        let raw = std::fs::read_to_string(&file.path)?;
        Ok(vec![self.parse_text(&raw, &session_key, &project)])
    }
}

impl ClaudeCodeAdapter {
    /// 从 JSONL 文本解析（没有源文件的场合——session flush 转送存量待发文件）。
    pub fn parse_text(&self, raw: &str, session_key: &str, project: &str) -> RawSegment {
        let mut messages = Vec::new();
        let mut images = Vec::new();
        let mut first_cwd: Option<String> = None;
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue; // 坏行跳过（计数面归编排层日志）
            };
            let ty = v.get("type").and_then(serde_json::Value::as_str);
            let role = match ty {
                Some("user") => Role::User,
                Some("assistant") => Role::Assistant,
                _ => continue, // attachment/api-request/queue-operation/summary 等
            };
            let Some(ts) = v.get("timestamp").and_then(serde_json::Value::as_str) else {
                continue; // 缺 timestamp：时间保真链断，跳过不猜
            };
            // project：首条带 cwd 的消息行的目录名（项目目录名是编码后的 cwd，
            // 还原不回路径；消息里的 cwd 能）
            if first_cwd.is_none()
                && let Some(dir) = v.get("cwd").and_then(serde_json::Value::as_str)
                && let Some(name) = Path::new(dir).file_name()
            {
                first_cwd = Some(name.to_string_lossy().into_owned());
            }
            // 引用直传（快审 Minor-3）：免整行 content Value 克隆——图片重的
            // 会话里 base64 串可达 MB 级，克隆按行翻倍纯浪费。images 旁路
            // 收集（M102 R4-D2：解码字节随 RawSegment 回流编排层——占位行
            // 文本形态 M70 冻结不变）。
            let mut line_images = Vec::new();
            let text = v
                .get("message")
                .and_then(|m| m.get("content"))
                .map(|c| extract_parts(c, &mut line_images))
                .unwrap_or_default();
            images.extend(line_images);
            if text.trim().is_empty() {
                continue;
            }
            messages.push((role, text, ts.to_string()));
        }
        RawSegment {
            session_key: session_key.to_string(),
            project: first_cwd.unwrap_or_else(|| project.to_string()),
            messages,
            images,
        }
    }
}

/// `message.content` → 纯文本：string 直取；parts 数组按 part 形态取
/// [`part_line`]（多 part 换行拼接）；image part 解码成功时原料 push 进
/// `images`（字节旁路——文本只落占位行）。
fn extract_parts(
    content: &serde_json::Value,
    images: &mut Vec<crate::adapter::RawImage>,
) -> String {
    match content {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter_map(|p| part_line(p, images))
            .collect::<Vec<String>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 单个 part → 文本行：`text` 直取；`image` 产引用占位行
/// （指纹 = 解码后字节的 sha256）；`tool_result` 的 content 为 parts 数组时
/// 只扫其内 image（text 剥离）；其余（thinking/tool_use/mcp_*）
/// 剥离。
fn part_line(p: &serde_json::Value, images: &mut Vec<crate::adapter::RawImage>) -> Option<String> {
    match p.get("type").and_then(serde_json::Value::as_str)? {
        "text" => p
            .get("text")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        "image" => {
            let (line, img) = image_ref_line(p);
            if let Some(img) = img {
                images.push(img);
            }
            Some(line)
        }
        "tool_result" => {
            let lines: Vec<String> = p
                .get("content")
                .and_then(serde_json::Value::as_array)
                .map(|inner| {
                    inner
                        .iter()
                        .filter(|ip| {
                            ip.get("type").and_then(serde_json::Value::as_str) == Some("image")
                        })
                        .map(|ip| {
                            let (line, img) = image_ref_line(ip);
                            if let Some(img) = img {
                                images.push(img);
                            }
                            line
                        })
                        .collect()
                })
                .unwrap_or_default();
            if lines.is_empty() {
                None
            } else {
                Some(lines.join("\n"))
            }
        }
        _ => None,
    }
}

/// image part → (引用占位行, 图像原料)：`[图片 sha256=<64hex> mime=<m>
/// bytes=<n>]`。指纹对 base64 **解码后字节**算（内容指纹语义，跨源可比）；
/// 解码失败或 source 非 base64 形态 → `sha256=?` 退化（记存在不记指纹，
/// bytes 同省略；原料 None 不回流）。检索面不解码图片本体（占位行即
/// 普通文本）；原料经 RawSegment.images 回流编排层做 VLM 回填（M102）。
fn image_ref_line(p: &serde_json::Value) -> (String, Option<crate::adapter::RawImage>) {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let src = p.get("source");
    let mime = || {
        src.and_then(|s| s.get("media_type"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?")
    };
    let is_b64 = src
        .and_then(|s| s.get("type"))
        .and_then(serde_json::Value::as_str)
        == Some("base64");
    if !is_b64 {
        return (format!("[图片 sha256=? mime={}]", mime()), None);
    }
    let Some(data) = src
        .and_then(|s| s.get("data"))
        .and_then(serde_json::Value::as_str)
    else {
        return (format!("[图片 sha256=? mime={}]", mime()), None);
    };
    match base64::engine::general_purpose::STANDARD.decode(data) {
        Ok(bytes) => {
            let fp = Sha256::digest(&bytes);
            let img = crate::adapter::RawImage {
                sha256_hex: format!("{fp:x}"),
                mime: mime().to_string(),
                data_b64: data.to_string(),
            };
            (
                format!(
                    "[图片 sha256={:x} mime={} bytes={}]",
                    fp,
                    mime(),
                    bytes.len()
                ),
                Some(img),
            )
        }
        Err(_) => (format!("[图片 sha256=? mime={}]", mime()), None),
    }
}

/// 目录 → 会话文件清单（`.jsonl` 过滤、路径字典序、mtime/size 就绪）。
/// 兼容两层：root 直接含 .jsonl（指到项目目录）或 root 含项目子目录再含
/// .jsonl（root = projects 根——project 取子目录名）。目录缺失 = 空扫描
/// 非错误（root 候选逐个试，缺席属常态）。
pub(crate) fn list_jsonl_dir(
    root: &Path,
    since: Option<std::time::SystemTime>,
) -> Result<Vec<SessionFile>> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return Ok(out);
    };
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        if p.is_dir() {
            // 项目子目录一层：内层 .jsonl 计入（project = 子目录名）
            if let Ok(inner) = std::fs::read_dir(&p) {
                for ie in inner.filter_map(|ie| ie.ok()) {
                    if let Some(f) = jsonl_entry(&ie.path(), p.file_name(), since) {
                        out.push(f);
                    }
                }
            }
        } else if let Some(f) = jsonl_entry(&p, None, since) {
            out.push(f);
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path)); // 路径字典序 = 确定性会话序
    Ok(out)
}

/// 单路径 → SessionFile（非 .jsonl / since 之外 / 取不到元数据 → None）。
fn jsonl_entry(
    p: &Path,
    project_dir: Option<&std::ffi::OsStr>,
    since: Option<std::time::SystemTime>,
) -> Option<SessionFile> {
    if !p.is_file() || p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
        return None;
    }
    let md = std::fs::metadata(p).ok()?;
    let modified = md.modified().ok();
    // since 与 mtime 全精度比较（--follow 水位线是亚秒级；整秒
    // --since 的行为与旧的秒级截断等价）
    if let (Some(s), Some(m)) = (since, modified)
        && m < s
    {
        return None;
    }
    let mtime = modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some(SessionFile {
        rel_path: None,
        path: p.to_path_buf(),
        project: project_dir.map(|n| n.to_string_lossy().into_owned()),
        mtime_secs: mtime,
        size: md.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;
    use std::sync::Arc;

    /// 最小 jsonl 行集（自 convert_devlog tests 原样迁移）：user string
    /// content / assistant parts（text + thinking + tool_use + tool_result +
    /// mcp_tool_use）/ 非 user|assistant 行 / 空文本行——只留 2 条文本消息。
    const MINI: &str = r#"{"type":"queue-operation","timestamp":"2026-11-15T02:10:05.016Z"}
{"type":"user","timestamp":"2026-11-15T02:10:05.100Z","message":{"role":"user","content":"客户端存在的意义是什么？"}}
{"type":"assistant","timestamp":"2026-11-15T02:10:09.500Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"内部推理应剥离"},{"type":"text","text":"分层记忆的检索入口。"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}},{"type":"tool_result","content":"文件列表"},{"type":"mcp_tool_use","name":"graph"}]}}
{"type":"user","timestamp":"2026-11-15T02:11:00.000Z","message":{"role":"user","content":[{"type":"text","text":"   "}]}}
{"type":"summary","timestamp":"2026-11-15T02:12:00.000Z","summary":"会话摘要行不入语料"}
{"type":"user","message":{"role":"user","content":"缺 timestamp 应跳过"}}
not-json-at-all
"#;

    /// 含 image 的行集：1×1 PNG 已知向量（解码 70 字节，
    /// sha256=c414cd0e..ce77）——顶层 text+image / tool_result parts 内
    /// image（text 剥离）/ 坏 base64 退化 / source 非 base64 形态退化。
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    const PNG_SHA: &str = "c414cd0e204de974f73753c7e28d7638e7b3691bb8b1a2bab6b25bb7fed7ce77";

    #[test]
    fn image_parts_yield_reference_lines() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj-img");
        std::fs::create_dir_all(&proj).unwrap();
        let p = proj.join("sess-img.jsonl");
        std::fs::write(
            &p,
            format!(
                r#"{{"type":"user","timestamp":"2026-11-28T01:00:00.000Z","message":{{"role":"user","content":[{{"type":"text","text":"看这张架构图"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}}}]}}}}
{{"type":"user","timestamp":"2026-11-28T01:01:00.000Z","message":{{"role":"user","content":[{{"type":"tool_result","content":[{{"type":"text","text":"工具文本不入语料"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}}}]}}]}}}}"#
            ),
        )
        .unwrap();
        let ad: Arc<dyn AgentAdapter> = Arc::new(ClaudeCodeAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(
            segs[0].messages.len(),
            2,
            "两条消息都产出（第二条靠占位行非空）"
        );
        assert_eq!(
            segs[0].messages[0].1,
            format!("看这张架构图\n[图片 sha256={PNG_SHA} mime=image/png bytes=70]"),
            "顶层 image part → 占位引用行（指纹=解码字节 sha256）"
        );
        assert_eq!(
            segs[0].messages[1].1,
            format!("[图片 sha256={PNG_SHA} mime=image/png bytes=70]"),
            "tool_result 内 image → 占位行；tool_result text 仍剥离"
        );
    }

    #[test]
    fn bad_base64_and_non_base64_source_degrade() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj-deg");
        std::fs::create_dir_all(&proj).unwrap();
        let p = proj.join("sess-deg.jsonl");
        std::fs::write(
            &p,
            r#"{"type":"user","timestamp":"2026-11-28T02:00:00.000Z","message":{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"!!!"}}]}}
{"type":"user","timestamp":"2026-11-28T02:01:00.000Z","message":{"role":"user","content":[{"type":"image","source":{"type":"file","file_id":"file-123"}}]}}
{"type":"user","timestamp":"2026-11-28T02:02:00.000Z","message":{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png"}}]}}"#,
        )
        .unwrap();
        let ad: Arc<dyn AgentAdapter> = Arc::new(ClaudeCodeAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs[0].messages.len(), 3, "退化占位行仍非空 → 消息产出");
        assert_eq!(
            segs[0].messages[0].1, "[图片 sha256=? mime=image/png]",
            "坏 base64 → 指纹不可得占位"
        );
        assert_eq!(
            segs[0].messages[1].1, "[图片 sha256=? mime=?]",
            "source 非 base64 形态 → 同退化（无 media_type）"
        );
        assert_eq!(
            segs[0].messages[2].1, "[图片 sha256=? mime=image/png]",
            "base64 形态但 data 缺失 → 同退化（不得产空输入摘要指纹）"
        );
    }

    /// images 旁路（M102 R4-D2）：解码成功的 image part 原料随 RawSegment
    /// 回流（指纹 = 解码后字节 sha256）；退化行（坏 base64 / 非 b64 形态 /
    /// data 缺失）不产原料；纯文本会话恒空 vec。
    #[test]
    fn image_parts_carry_raw_images_sideband() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj-sb");
        std::fs::create_dir_all(&proj).unwrap();
        let p = proj.join("sess-sb.jsonl");
        std::fs::write(
            &p,
            format!(
                r#"{{"type":"user","timestamp":"2026-12-06T01:00:00.000Z","message":{{"role":"user","content":[{{"type":"text","text":"图一"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}}}]}}}}
{{"type":"user","timestamp":"2026-12-06T01:01:00.000Z","message":{{"role":"user","content":[{{"type":"tool_result","content":[{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}}}]}}]}}}}
{{"type":"user","timestamp":"2026-12-06T01:02:00.000Z","message":{{"role":"user","content":[{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"!!!"}}}}]}}}}
{{"type":"user","timestamp":"2026-12-06T01:03:00.000Z","message":{{"role":"user","content":"纯文本行"}}}}"#
            ),
        )
        .unwrap();
        let ad: Arc<dyn AgentAdapter> = Arc::new(ClaudeCodeAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs[0].images.len(), 2, "两处解码成功各回流一次");
        for img in &segs[0].images {
            assert_eq!(img.sha256_hex, PNG_SHA);
            assert_eq!(img.mime, "image/png");
            assert_eq!(img.data_b64, PNG_B64, "原料原样（标准 base64）");
        }
        // 纯文本对照：无图会话恒空
        let p2 = proj.join("sess-notext.jsonl");
        std::fs::write(
            &p2,
            r#"{"type":"user","timestamp":"2026-12-06T02:00:00.000Z","message":{"role":"user","content":"无图"}}"#,
        )
        .unwrap();
        let files2 = ad.list_sessions(dir.path(), None).unwrap();
        let f2 = files2.iter().find(|f| f.path == p2).unwrap();
        let segs2 = ad.parse(f2).unwrap();
        assert!(segs2[0].images.is_empty(), "纯文本会话零原料");
    }

    #[test]
    fn parses_text_only_and_strips_tool_thinking_parts() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj-x");
        std::fs::create_dir_all(&proj).unwrap();
        let p = proj.join("sess-a.jsonl");
        std::fs::write(&p, MINI).unwrap();
        let ad: Arc<dyn AgentAdapter> = Arc::new(ClaudeCodeAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, p);
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1, "单文件单段");
        assert_eq!(segs[0].session_key, "sess-a");
        assert_eq!(segs[0].project, "proj-x", "project = 父目录名");
        assert_eq!(segs[0].messages.len(), 2, "只留 2 条非空文本消息");
        assert_eq!(
            segs[0].messages[0],
            (
                Role::User,
                "客户端存在的意义是什么？".into(),
                "2026-11-15T02:10:05.100Z".into()
            )
        );
        assert_eq!(
            segs[0].messages[1],
            (
                Role::Assistant,
                "分层记忆的检索入口。".into(),
                "2026-11-15T02:10:09.500Z".into()
            ),
            "thinking/tool_use/tool_result/mcp_tool_use 全剥离，只留 text part"
        );
    }

    #[test]
    fn default_roots_point_at_claude_projects() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(ClaudeCodeAdapter);
        assert!(
            ad.default_roots()
                .iter()
                .any(|p| p.ends_with(".claude/projects"))
        );
    }

    #[test]
    fn missing_root_is_empty_scan_and_since_filters() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(ClaudeCodeAdapter);
        let files = ad
            .list_sessions(std::path::Path::new("/nonexistent/nowhere"), None)
            .unwrap();
        assert!(files.is_empty(), "缺目录 = 空扫描非错误");
        // since 过滤：未来时刻全滤掉
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.jsonl"), "{}").unwrap();
        let future = Some(std::time::SystemTime::now() + std::time::Duration::from_secs(3600));
        assert!(ad.list_sessions(dir.path(), future).unwrap().is_empty());
        let past = Some(std::time::SystemTime::now() - std::time::Duration::from_secs(3600));
        assert_eq!(ad.list_sessions(dir.path(), past).unwrap().len(), 1);
    }

    #[test]
    fn registry_serves_claude_code() {
        let ad = registry("claude-code").unwrap();
        assert_eq!(ad.agent(), "claude-code");
    }

    /// `parse_text` 与 `parse`（读文件）对同一份内容给出同一个原始段——
    /// session flush 转送存量待发文件时没有源文件，靠它走同一条解析。
    #[test]
    fn parse_text_matches_parse_on_the_same_content() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s1.jsonl");
        let raw = concat!(
            r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","cwd":"/w/lingtai","message":{"content":"hi"}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-12-13T01:00:05.000Z","message":{"content":"hello"}}"#,
            "\n",
            "not json\n",
        );
        std::fs::write(&p, raw).unwrap();
        let ad = ClaudeCodeAdapter;
        let file = SessionFile {
            path: p.clone(),
            project: Some("proj".into()),
            rel_path: None,
            mtime_secs: 0,
            size: 0,
        };
        let via_file = ad.parse(&file).unwrap();
        assert_eq!(via_file, vec![ad.parse_text(raw, "s1", "proj")]);
    }

    /// R3：project 取首条带 cwd 的 user / assistant 行的目录名（取不到再回落
    /// 到调用方给的值）；hook、命令行导入、serve 调度器三面从此同一个口径。
    #[test]
    fn project_comes_from_the_first_message_cwd() {
        let ad = ClaudeCodeAdapter;
        let raw = concat!(
            r#"{"type":"summary","summary":"t","cwd":"/w/other"}"#,
            "\n",
            r#"{"type":"user","cwd":"/w/java_h6/sub","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":"hi"}}"#,
            "\n",
            r#"{"type":"user","cwd":"/elsewhere","timestamp":"2026-12-13T01:00:01.000Z","message":{"content":"again"}}"#,
            "\n",
        );
        let seg = ad.parse_text(raw, "s", "-Users-w-java-h6");
        assert_eq!(
            seg.project, "sub",
            "取首条带 cwd 的 user/assistant 行的目录名，不是编码后的目录名"
        );
        let no_cwd =
            r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":"hi"}}"#;
        assert_eq!(
            ad.parse_text(no_cwd, "s", "fallback-dir").project,
            "fallback-dir",
            "没有 cwd 就回落"
        );
    }
}
