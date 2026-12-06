//! Gemini CLI adapter（spec §5.4/§12；公开格式 + 宽容忍策略）。
//!
//! 源：`~/.gemini/tmp/<hash>/`——每 hash 目录一个会话。会话主文件名随版本
//! 漂移（chats / checkpoint 形态各异），按 spec §12 裁定：**取目录内最大
//! .json 文件**为会话源，取不到计空扫描。消息形状按 Google generative AI
//! 惯例探测：`{"history|messages":[{"role":"user"|"model","parts":[
//! {"text":"..."}]}]}`（role "model" 归一为 assistant；逐条时间字段缺失时
//! mtime 兜底——vscdb 同款裁定）。
//!
//! 本机未装 Gemini CLI：fixture 按公开格式构造，实机验证递延（spec §12）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};
use crate::adapters::vscdb::ts_of;

/// Gemini CLI 适配器。
pub struct GeminiCliAdapter;

impl AgentAdapter for GeminiCliAdapter {
    fn agent(&self) -> &'static str {
        "gemini-cli"
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        dirs::home_dir()
            .map(|h| h.join(".gemini/tmp"))
            .into_iter()
            .collect()
    }

    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> Result<Vec<SessionFile>> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(root) else {
            return Ok(out); // 未装 = 空扫描
        };
        for e in rd.filter_map(|e| e.ok()) {
            let dir = e.path();
            if !dir.is_dir() {
                continue;
            }
            // 最大 .json = 会话源（无候选跳过该 hash 目录）
            let Some((chat, md)) = largest_json(&dir) else {
                continue;
            };
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if let Some(s) = since {
                let m = std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime);
                if m < s {
                    continue;
                }
            }
            out.push(SessionFile {
                rel_path: None,
                path: chat,
                project: None, // hash 目录无项目信息，parse 兜底 "gemini-cli"
                mtime_secs: mtime,
                size: md.len(),
            });
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let session_key = file
            .path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "gemini-session".to_string());
        let raw = std::fs::read_to_string(&file.path)?;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Ok(Vec::new()); // 非 JSON 主文件（版本漂移）= 空扫描
        };
        let fallback_ts = chrono::DateTime::from_timestamp(file.mtime_secs as i64, 0)
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();
        let list = v
            .get("history")
            .or_else(|| v.get("messages"))
            .and_then(serde_json::Value::as_array);
        let Some(list) = list else {
            return Ok(Vec::new()); // 形状不识别 = 空扫描
        };
        let mut messages = Vec::new();
        for item in list {
            let role = match item.get("role").and_then(serde_json::Value::as_str) {
                Some("user") => Role::User,
                Some("model") | Some("assistant") => Role::Assistant, // "model" 归一
                _ => continue,
            };
            let mut texts = Vec::new();
            if let Some(serde_json::Value::Array(parts)) = item.get("parts") {
                for p in parts {
                    if let Some(t) = p.get("text").and_then(serde_json::Value::as_str) {
                        texts.push(t.to_string());
                    }
                }
            }
            let text = texts.join("\n");
            if text.trim().is_empty() {
                continue;
            }
            let ts = item
                .get("timestamp")
                .or_else(|| item.get("createTime"))
                .and_then(ts_of)
                .unwrap_or_else(|| fallback_ts.clone());
            messages.push((role, text, ts));
        }
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![RawSegment {
            session_key,
            project: file
                .project
                .clone()
                .unwrap_or_else(|| "gemini-cli".to_string()),
            messages,
            images: Vec::new(),
        }])
    }
}

/// 目录内最大的 .json 文件（会话主文件最大者裁定）+ 其元数据。
fn largest_json(dir: &Path) -> Option<(std::path::PathBuf, std::fs::Metadata)> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("json"))
        .filter_map(|p| std::fs::metadata(&p).ok().map(|md| (p, md)))
        .max_by_key(|(_, md)| md.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;
    use std::sync::Arc;

    /// 公开格式 fixture：history 数组（user/model 角色 + parts.text）。
    const MINI: &str = r#"{"history":[
{"role":"user","parts":[{"text":"gemini 提问"}]},
{"role":"model","parts":[{"text":"gemini 回答第一段"},{"text":"续"}]}
]}"#;

    #[test]
    fn parses_history_and_picks_largest_json() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("abc123hash");
        std::fs::create_dir_all(&h).unwrap();
        std::fs::write(h.join("chats.json"), MINI).unwrap();
        std::fs::write(h.join("tiny.json"), "{}").unwrap(); // 更小，不被选中
        let ad: Arc<dyn AgentAdapter> = Arc::new(GeminiCliAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].path.ends_with("chats.json"), "最大 json 被选中");
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].session_key, "abc123hash");
        assert_eq!(segs[0].project, "gemini-cli");
        assert_eq!(segs[0].messages.len(), 2);
        assert_eq!(
            segs[0].messages[0],
            (
                Role::User,
                "gemini 提问".into(),
                files[0].mtime_to_rfc3339()
            )
        );
        assert_eq!(
            segs[0].messages[1],
            (
                Role::Assistant,
                "gemini 回答第一段\n续".into(),
                files[0].mtime_to_rfc3339()
            ),
            "role=model 归一 assistant；多 part 换行拼接；缺时间 mtime 兜底"
        );
        assert!(registry("gemini-cli").is_ok());
        assert!(GeminiCliAdapter.default_roots()[0].ends_with(".gemini/tmp"));
    }

    /// 测试帮手：mtime → RFC3339（与实现同式，消除测试内重复三行）。
    trait MtimeTs {
        fn mtime_to_rfc3339(&self) -> String;
    }
    impl MtimeTs for SessionFile {
        fn mtime_to_rfc3339(&self) -> String {
            chrono::DateTime::from_timestamp(self.mtime_secs as i64, 0)
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        }
    }
}
