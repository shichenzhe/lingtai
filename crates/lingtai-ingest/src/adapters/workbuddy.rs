//! WorkBuddy adapter（五家 stub 之首落地，2026-11-24 用户提供格式情报）。
//!
//! 源：`~/.workbuddy/projects/<projectKey>/<sessionId>.jsonl`；引擎
//! codebuddy-lite 兼容两套 config 目录名（`workbuddy` / `codebuddy`）→
//! 双根探测。目录布局与 Claude Code 逐一同构（同一 cwd 路径折叠算法：
//! `[/\:]` → `-`、折叠连续 `-`、去首尾；元数据层在
//! `~/.workbuddy/workbuddy.db` SQLite，ingest 不消费——正文即 jsonl）。
//!
//! **行格式假设（待样本实证）**：JSONL 行结构与 Claude Code 同构
//! （`type` ∈ {user,assistant} + `message.content` + `timestamp`，
//! parts 数组只取 text）——依据：引擎对标 + 路径体系逐一同构；本机
//! 无样本（用户未用过）。假设若偏，解析产 0 消息（宽容忍语义同其他
//! 家），样本到位后按实际行结构校正此处。解析逻辑委托
//! [`ClaudeCodeAdapter`]（组合复用，行为逐字节一致）。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, SessionFile};
use crate::adapters::claude_code::ClaudeCodeAdapter;

/// WorkBuddy 适配器：发现层（双根）+ 解析层（委托 Claude Code 同构解析）。
pub struct WorkBuddyAdapter(ClaudeCodeAdapter);

impl Default for WorkBuddyAdapter {
    fn default() -> Self {
        Self(ClaudeCodeAdapter)
    }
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
        self.0.list_sessions(root, since)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        self.0.parse(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;
    use std::sync::Arc;

    /// 行结构按 Claude Code 同构假设构造（fixture 非真样本——真样本到
    /// 位后若结构有出入，此测试随解析层一并校正）。
    const MINI: &str = r#"{"type":"user","timestamp":"2026-11-24T01:00:00.000Z","message":{"role":"user","content":"WorkBuddy 的采集样例问题"}}
{"type":"assistant","timestamp":"2026-11-24T01:00:05.000Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"剥离"},{"type":"text","text":"同构解析的应答。"}]}}
{"type":"summary","timestamp":"2026-11-24T01:01:00.000Z","summary":"不入语料"}
"#;

    /// 发现层：项目子目录（折叠路径形态）+ jsonl → SessionFile 带 project。
    #[test]
    fn discovers_project_subdir_sessions() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(WorkBuddyAdapter::default());
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("Users-hjx-workspace-demo");
        std::fs::create_dir_all(&proj).unwrap();
        let p = proj.join("sess-wb1.jsonl");
        std::fs::write(&p, MINI).unwrap();

        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].project.as_deref(),
            Some("Users-hjx-workspace-demo")
        );

        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].session_key, "sess-wb1");
        assert_eq!(segs[0].messages.len(), 2, "user + assistant(text) 各一");
        assert_eq!(segs[0].messages[1].1, "同构解析的应答。");
    }

    /// 双根：.workbuddy 与 .codebuddy 的 projects 都在候选。
    #[test]
    fn default_roots_cover_both_config_dir_names() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(WorkBuddyAdapter::default());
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
        let ad: Arc<dyn AgentAdapter> = Arc::new(WorkBuddyAdapter::default());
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
