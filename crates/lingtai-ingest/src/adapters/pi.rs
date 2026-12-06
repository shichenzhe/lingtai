//! Pi adapter（spec §5.4；格式 2026-11-23 本机实测采样）。
//!
//! 源：`~/.pi/agent/sessions/<cwd 路径编码目录>/<ts>_<uuid>.jsonl`——逐行
//! JSON 事件流（v3）：
//! - `{"type":"session",...,"timestamp":...,"cwd":"/path"}`：会话头，project
//!   = basename(cwd)（缺头行兜底 "pi"）；
//! - `{"type":"message","timestamp":...,"message":{"role":"user"|"assistant",
//!   "content":[{"type":"text","text":"..."}]}}`：消息事件——content parts
//!   只取 `type=="text"`（与 Claude Code 的 parts 形状同构）；
//! - 其余事件（model_change/thinking_level_change/…）跳过。
//!
//! session_key = 文件 stem（`<ts>_<uuid>`）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// Pi 适配器。
pub struct PiAdapter;

impl AgentAdapter for PiAdapter {
    fn agent(&self) -> &'static str {
        "pi"
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        dirs::home_dir()
            .map(|h| h.join(".pi/agent/sessions"))
            .into_iter()
            .collect()
    }

    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> Result<Vec<SessionFile>> {
        // 结构：<root>/<cwd编码目录>/<ts>_<uuid>.jsonl——复用两层发现，
        // project 在 parse 阶段从 session 头行 cwd 取（更准）。
        crate::adapters::claude_code::list_jsonl_dir(root, since)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let session_key = file
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "pi-session".to_string());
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
            match v.get("type").and_then(serde_json::Value::as_str) {
                Some("session") => {
                    // 头行：cwd 的 basename 即项目名（一次写入；后写覆盖属异常容忍）
                    if let Some(cwd) = v.get("cwd").and_then(serde_json::Value::as_str) {
                        project = Path::new(cwd)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "pi".to_string());
                    }
                }
                Some("message") => {
                    let Some(ts) = v.get("timestamp").and_then(serde_json::Value::as_str) else {
                        continue;
                    };
                    let Some(m) = v.get("message") else { continue };
                    let role = match m.get("role").and_then(serde_json::Value::as_str) {
                        Some("user") => Role::User,
                        Some("assistant") => Role::Assistant,
                        _ => continue,
                    };
                    let text = parts_text(m.get("content"));
                    if text.trim().is_empty() {
                        continue;
                    }
                    messages.push((role, text, ts.to_string()));
                }
                _ => {} // model_change / thinking_level_change / … 跳过
            }
        }
        let project = if project.is_empty() {
            file.project.clone().unwrap_or_else(|| "pi".to_string())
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

/// content parts 数组 → 纯文本（只取 `type=="text"` 的 `text`，换行拼接；
/// string 形态直取——宽容忍）。
fn parts_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(parts)) => parts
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;
    use std::sync::Arc;

    /// 实测采样形状（2026-11-23，~/.pi 真会话）：session 头 + 两条消息
    /// 事件 + 噪声事件；content parts 只取 text。
    const MINI: &str = r#"{"type":"session","version":3,"id":"019f","timestamp":"2026-07-04T08:59:27.106Z","cwd":"/Users/hjx/workspace/lab"}
{"type":"model_change","id":"feeb","parentId":null,"timestamp":"2026-07-04T08:59:27.277Z","provider":"omlx-anthropic","modelId":"Qwen3.6-27B-4bit"}
{"type":"message","id":"a1","parentId":null,"timestamp":"2026-07-04T09:00:01.476Z","message":{"role":"user","content":[{"type":"text","text":"pi 会话第一个问题"}]}}
{"type":"message","id":"a2","parentId":"a1","timestamp":"2026-07-04T09:00:05.000Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"剥离"},{"type":"text","text":"pi 会话回答。"}]}}
{"type":"thinking_level_change","id":"e9","timestamp":"2026-07-04T08:59:27.510Z"}
"#;

    #[test]
    fn parses_pi_event_stream() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("--Users-hjx-workspace-lab--");
        std::fs::create_dir_all(&sub).unwrap();
        let p = sub.join("2026-07-04T08-59-27-106Z_019f.jsonl");
        std::fs::write(&p, MINI).unwrap();
        let ad: Arc<dyn AgentAdapter> = Arc::new(PiAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].session_key, "2026-07-04T08-59-27-106Z_019f");
        assert_eq!(
            segs[0].project, "lab",
            "project = session 头 cwd 的 basename"
        );
        assert_eq!(segs[0].messages.len(), 2);
        assert_eq!(
            segs[0].messages[0],
            (
                Role::User,
                "pi 会话第一个问题".into(),
                "2026-07-04T09:00:01.476Z".into()
            )
        );
        assert_eq!(
            segs[0].messages[1],
            (
                Role::Assistant,
                "pi 会话回答。".into(),
                "2026-07-04T09:00:05.000Z".into()
            )
        );
    }

    #[test]
    fn default_roots_and_registry() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(PiAdapter);
        assert!(
            ad.default_roots()
                .iter()
                .any(|p| p.ends_with(".pi/agent/sessions"))
        );
        assert_eq!(registry("pi").unwrap().agent(), "pi");
    }
}
