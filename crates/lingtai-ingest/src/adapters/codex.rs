//! Codex adapter（spec §5.4；OpenAI Codex CLI 公开 rollout 格式）。
//!
//! 源：`~/.codex/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`（逐行 JSON
//! 事件流，本机装了 CLI 但暂无历史——格式按公开 rollout 规范构造 fixture）：
//! - `{"type":"session_meta","payload":{"cwd":"/path",...}}`：头行，project =
//!   basename(cwd)；
//! - `{"type":"response_item","payload":{"type":"message","role":"user"|
//!   "assistant","content":[{"type":"input_text"|"output_text","text":...}]}}`：
//!   消息行——content part 只取 input_text/output_text；
//! - 其余（event_msg/response_output 等）跳过。
//!
//! session_key = 文件 stem；timestamp 必需（行级 RFC3339）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// Codex 适配器。
pub struct CodexAdapter;

impl AgentAdapter for CodexAdapter {
    fn agent(&self) -> &'static str {
        "codex"
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        dirs::home_dir()
            .map(|h| h.join(".codex/sessions"))
            .into_iter()
            .collect()
    }

    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> Result<Vec<SessionFile>> {
        // 结构：<root>/YYYY/MM/DD/rollout-*.jsonl（四层）——递归收集 rollout 文件
        let mut out = Vec::new();
        fn walk(dir: &Path, since: Option<std::time::SystemTime>, out: &mut Vec<SessionFile>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.filter_map(|e| e.ok()) {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, since, out);
                } else if p.extension().and_then(|x| x.to_str()) == Some("jsonl")
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("rollout-"))
                {
                    let Ok(md) = std::fs::metadata(&p) else {
                        continue;
                    };
                    let modified = md.modified().ok();
                    // since 与 mtime 全精度比较（--follow 水位线是亚秒级；整秒
                    // --since 的行为与旧的秒级截断等价）
                    if let (Some(s), Some(m)) = (since, modified)
                        && m < s
                    {
                        continue;
                    }
                    let mtime = modified
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    out.push(SessionFile {
                        rel_path: None,
                        path: p,
                        project: None,
                        mtime_secs: mtime,
                        size: md.len(),
                    });
                }
            }
        }
        walk(root, since, &mut out);
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let session_key = file
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "codex-session".to_string());
        let raw = std::fs::read_to_string(&file.path)?;
        let mut messages = Vec::new();
        let mut project = String::new();
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(payload) = v.get("payload") else {
                continue;
            };
            // 判别键在**顶层** type（session_meta / response_item / event_msg）；
            // payload.type 只在 response_item 行内细分（message / function_call…）
            match v.get("type").and_then(serde_json::Value::as_str) {
                Some("session_meta") => {
                    if let Some(cwd) = payload.get("cwd").and_then(serde_json::Value::as_str) {
                        project = Path::new(cwd)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "codex".to_string());
                    }
                }
                Some("response_item") => {
                    if payload.get("type").and_then(serde_json::Value::as_str) != Some("message") {
                        continue; // function_call / function_call_output / reasoning 等
                    }
                    let Some(ts) = v.get("timestamp").and_then(serde_json::Value::as_str) else {
                        continue;
                    };
                    let role = match payload.get("role").and_then(serde_json::Value::as_str) {
                        Some("user") => Role::User,
                        Some("assistant") => Role::Assistant,
                        _ => continue,
                    };
                    // content part 只取 input_text/output_text
                    let mut texts = Vec::new();
                    if let Some(serde_json::Value::Array(parts)) = payload.get("content") {
                        for p in parts {
                            let pt = p.get("type").and_then(serde_json::Value::as_str);
                            if matches!(pt, Some("input_text") | Some("output_text"))
                                && let Some(t) = p.get("text").and_then(serde_json::Value::as_str)
                            {
                                texts.push(t.to_string());
                            }
                        }
                    }
                    let text = texts.join("\n");
                    if text.trim().is_empty() {
                        continue;
                    }
                    messages.push((role, text, ts.to_string()));
                }
                _ => {} // event_msg / response_output / … 跳过
            }
        }
        let project = if project.is_empty() {
            file.project.clone().unwrap_or_else(|| "codex".to_string())
        } else {
            project
        };
        Ok(vec![RawSegment {
            session_key,
            project,
            messages,
            images: Vec::new(),
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;
    use std::sync::Arc;

    /// 公开 rollout 格式 fixture：session_meta 头 + response_item 消息
    /// （input_text / output_text part）+ 噪声行。
    const MINI: &str = r#"{"timestamp":"2026-11-20T08:00:00.000Z","type":"session_meta","payload":{"cwd":"/Users/x/codexproj","originator":"codex_cli_rs"}}
{"timestamp":"2026-11-20T08:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"codex 提问"}]}}
{"timestamp":"2026-11-20T08:00:05.000Z","type":"event_msg","payload":{"type":"agent_message_delta","delta":"流式增量不入语料"}}
{"timestamp":"2026-11-20T08:00:06.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"codex 回答"}]}}
"#;

    #[test]
    fn parses_rollout_format_recursively() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("2026/11/20");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("rollout-2026-11-20T08-00-00-abc.jsonl"), MINI).unwrap();
        std::fs::write(deep.join("other.jsonl"), "{}").unwrap(); // 非 rollout 前缀不计
        let ad: Arc<dyn AgentAdapter> = Arc::new(CodexAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1, "只认 rollout-* 前缀");
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(
            segs[0].project, "codexproj",
            "project = session_meta cwd basename"
        );
        assert_eq!(segs[0].messages.len(), 2, "event_msg 噪声行剥离");
        assert_eq!(
            segs[0].messages[0],
            (
                Role::User,
                "codex 提问".into(),
                "2026-11-20T08:00:01.000Z".into()
            )
        );
        assert_eq!(
            segs[0].messages[1],
            (
                Role::Assistant,
                "codex 回答".into(),
                "2026-11-20T08:00:06.000Z".into()
            )
        );
        assert!(registry("codex").is_ok());
        assert!(CodexAdapter.default_roots()[0].ends_with(".codex/sessions"));
    }
}
