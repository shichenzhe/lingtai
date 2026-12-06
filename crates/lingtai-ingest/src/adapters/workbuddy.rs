//! WorkBuddy adapter（2026-11-26 真样本实证校正：专用解析替换 claude_code
//! 同构假设——原假设实测 74 会话 0 消息）。
//!
//! 源：`~/.workbuddy/projects/<projectKey>/<sessionId>.jsonl`；引擎
//! codebuddy-lite 兼容两套 config 目录名（`workbuddy` / `codebuddy`）→
//! 双根探测。元数据层在 `~/.workbuddy/workbuddy.db` SQLite，ingest 不
//! 消费——正文即 jsonl（`.file-rollback.ndjson` / `.meta.json` 非 .jsonl
//! 后缀天然不收）。
//!
//! **行格式（2026-11-26 真样本实证）**：行级 `type` ∈ {message,
//! function_call, function_call_result, file-history-snapshot,
//! ai-title, …}——只取 `type=="message"` 行，其余跳过（同 claude_code
//! 的 attachment 等跳过口径）。message 行结构与 Claude Code **不同构**
//! （`role`/`content` 均在顶层，非 `message.content` 嵌套）：
//! `{"id":"…","timestamp":1789310125828,"type":"message","role":"user",
//! "status":"completed","content":[{"type":"input_text","text":"…"}]}`
//! - role ∈ {user, assistant}（顶层 `role` 键；其余角色跳过）；
//! - content parts **白名单**收取：user 侧 `input_text`、assistant 侧
//!   `output_text` / `text`（多 part 换行拼接）；`reasoning_text` /
//!   `reasoning`（thinking 面）与其余 type 一并剥除；
//! - `timestamp` 是**毫秒数字**（非 RFC3339 字符串）→ RFC3339（Millis
//!   精度 UTC Z）入消息元组；缺失/非毫秒数字跳过该行不猜；
//! - project 取目录名、session_key 取文件 stem（同现状）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};
use crate::adapters::claude_code::list_jsonl_dir;

/// WorkBuddy 适配器：发现层（双根）+ 解析层（真样本口径专用解析）。
pub struct WorkBuddyAdapter;

/// ms epoch → RFC3339（Millis 精度，UTC Z；越界/非法 = None，调用方
/// 跳过该行不猜）。
fn ms_to_rfc3339(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

impl AgentAdapter for WorkBuddyAdapter {
    fn agent(&self) -> &'static str {
        "workbuddy"
    }

    /// 双根：`~/.workbuddy/projects` 与 `~/.codebuddy/projects`（引擎
    /// codebuddy-lite 兼容两套 config 目录名；缺席 = 空扫描非错误）。
    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        let mut roots = Vec::new();
        if let Some(h) = dirs::home_dir() {
            roots.push(h.join(".workbuddy/projects"));
            roots.push(h.join(".codebuddy/projects"));
        }
        roots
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
                .unwrap_or_else(|| "workbuddy".to_string())
        });
        let session_key = file
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "session".to_string());
        let raw = std::fs::read_to_string(&file.path)?;
        let mut messages = Vec::new();
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue; // 坏行跳过（计数面归编排层日志）
            };
            if v.get("type").and_then(serde_json::Value::as_str) != Some("message") {
                continue; // function_call/function_call_result/ai-title/file-history-snapshot 等
            }
            let Some(ts) = v
                .get("timestamp")
                .and_then(serde_json::Value::as_i64)
                .and_then(ms_to_rfc3339)
            else {
                continue; // 缺失/非毫秒数字（如 RFC3339 字符串）：时间保真链断，跳过不猜
            };
            let role = match v.get("role").and_then(serde_json::Value::as_str) {
                Some("user") => Role::User,
                Some("assistant") => Role::Assistant,
                _ => continue,
            };
            // content parts 白名单：input_text（user）/ output_text、text
            //（assistant）收取；reasoning_text/reasoning 等其余剥除
            let mut texts = Vec::new();
            if let Some(serde_json::Value::Array(parts)) = v.get("content") {
                for p in parts {
                    let pt = p.get("type").and_then(serde_json::Value::as_str);
                    if matches!(pt, Some("input_text") | Some("output_text") | Some("text")) {
                        if let Some(t) = p.get("text").and_then(serde_json::Value::as_str) {
                            texts.push(t.to_string());
                        }
                    }
                }
            }
            let text = texts.join("\n");
            if text.trim().is_empty() {
                continue;
            }
            messages.push((role, text, ts));
        }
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
    use crate::adapter::{Role, registry};
    use std::sync::Arc;

    /// 行格式 fixture（2026-11-26 真样本**结构**逐字段仿真，内容自拟——
    /// 不含用户会话原文）：message 行 user/assistant 各一（assistant 行内
    /// reasoning_text 剥除 + output_text/text 合并）、缺 timestamp 行、
    /// 字符串 timestamp 行（旧假设陷阱——只收毫秒数字）、未知 part 剥除
    /// 行、function_call / function_call_result / ai-title /
    /// file-history-snapshot 跳过行、坏 JSON 行；两个不同毫秒值锁转换。
    const MINI: &str = r#"{"id":"wb-1","timestamp":1789310125828,"type":"message","role":"user","status":"completed","content":[{"type":"input_text","text":"样本提问一。"}]}
{"id":"wb-2","timestamp":1789310199000,"type":"message","role":"assistant","status":"completed","content":[{"type":"reasoning_text","text":"内部推理应剥除"},{"type":"output_text","text":"样本应答甲。"},{"type":"text","text":"样本补充乙。"}]}
{"id":"wb-3","type":"message","role":"user","status":"completed","content":[{"type":"input_text","text":"缺 timestamp 应跳过"}]}
{"id":"wb-4","timestamp":"2026-09-13T14:35:25.828Z","type":"message","role":"user","status":"completed","content":[{"type":"input_text","text":"字符串 timestamp 不猜跳过"}]}
{"id":"wb-5","timestamp":1789310126800,"type":"message","role":"user","status":"completed","content":[{"type":"unknown_part","text":"未知 part 剥除"}]}
{"id":"wb-6","timestamp":1789310126900,"type":"function_call","name":"shell","arguments":"{\"cmd\":\"ls\"}"}
{"id":"wb-7","timestamp":1789310126901,"type":"function_call_result","status":"success","result":"文件清单"}
{"id":"wb-8","timestamp":1789310127200,"type":"ai-title","title":"样本会话标题"}
{"id":"wb-9","timestamp":1789310127300,"type":"file-history-snapshot","files":[]}
not-json-at-all
"#;

    /// 发现层（项目子目录 + jsonl → SessionFile 带 project）+ 解析层
    /// （真样本口径：只取 type=="message" 行，role/content 顶层键）。
    #[test]
    fn discovers_and_parses_message_rows_with_ms_timestamps() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(WorkBuddyAdapter);
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("Users-demo-WorkBuddy-2026-10-01-10-00-00");
        std::fs::create_dir_all(&proj).unwrap();
        let p = proj.join("sess-wb1.jsonl");
        std::fs::write(&p, MINI).unwrap();

        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].project.as_deref(),
            Some("Users-demo-WorkBuddy-2026-10-01-10-00-00")
        );

        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].session_key, "sess-wb1");
        assert_eq!(
            segs[0].project, "Users-demo-WorkBuddy-2026-10-01-10-00-00",
            "project = 父目录名"
        );
        assert_eq!(
            segs[0].messages.len(),
            2,
            "仅 2 条 message 行成消息（缺 timestamp/坏行/非 message 行全跳过）"
        );
        assert_eq!(
            segs[0].messages[0],
            (
                Role::User,
                "样本提问一。".into(),
                "2026-09-13T14:35:25.828Z".into()
            ),
            "毫秒 1789310125828 → RFC3339 Millis UTC"
        );
        assert_eq!(
            segs[0].messages[1],
            (
                Role::Assistant,
                "样本应答甲。\n样本补充乙。".into(),
                "2026-09-13T14:36:39.000Z".into()
            ),
            "reasoning_text 剥除；output_text+text 换行合并；毫秒 1789310199000 转换正确"
        );
    }

    /// 双根：.workbuddy 与 .codebuddy 的 projects 都在候选。
    #[test]
    fn default_roots_cover_both_config_dir_names() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(WorkBuddyAdapter);
        let roots = ad.default_roots();
        assert!(
            roots.iter().any(|p| p.ends_with(".workbuddy/projects")),
            "{roots:?}"
        );
        assert!(
            roots.iter().any(|p| p.ends_with(".codebuddy/projects")),
            "{roots:?}"
        );
    }

    /// 缺根空扫描（两根常缺席——用户未用过即此态）。
    #[test]
    fn missing_roots_are_empty_scans() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(WorkBuddyAdapter);
        assert!(
            ad.list_sessions(std::path::Path::new("/nonexistent/wb"), None)
                .unwrap()
                .is_empty()
        );
    }

    /// registry：workbuddy 不再报"等待样本"，返回本 adapter。
    #[test]
    fn registry_serves_workbuddy() {
        let ad = registry("workbuddy").unwrap();
        assert_eq!(ad.agent(), "workbuddy");
        assert!(
            ad.default_roots()
                .iter()
                .any(|p| p.ends_with(".workbuddy/projects"))
        );
    }
}
