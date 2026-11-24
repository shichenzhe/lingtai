//! Qoder adapter（三家 stub 之首落地，2026-11-24 用户提供官方格式文档）。
//!
//! 源（官方文档口径，国内/国际双版同构）：
//! - `~/.qoder-cn/projects/<项目路径处理名>/<session-id>.jsonl`（对话正文）
//! - `~/.qoder/projects/<项目路径处理名>/<session-id>.jsonl`（国际版）
//! - 配置目录可被环境变量覆盖：`QODERCN_CONFIG_DIR` / `QODER_CONFIG_DIR`
//!   （设则取 `<其值>/projects`）
//! - `<session-id>/state.json`（会话状态目录）——发现层天然跳过（只收
//!   `.jsonl` 文件；同名会话目录走 is_dir 分支不产出）。
//!
//! **行格式假设（待真样本实证）**：JSONL 行结构与 Claude Code 同构
//! （`type` ∈ {user,assistant} + `message.content` + `timestamp`）——
//! 依据：目录体系与 claude_code 逐一同构（projects/处理路径/sid.jsonl
//! 双层）。解析委托 [`ClaudeCodeAdapter`]（组合复用）。本机无样本，
//! 假设若偏则采空可观测（宽容忍语义），真样本到位后校正此处。

use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, SessionFile};
use crate::adapters::claude_code::ClaudeCodeAdapter;

/// Qoder 适配器：发现层（双版双根 + env 覆盖）+ 解析层（委托同构解析）。
pub struct QoderAdapter(ClaudeCodeAdapter);

impl Default for QoderAdapter {
    fn default() -> Self {
        Self(ClaudeCodeAdapter)
    }
}

/// 国内版配置目录：`QODERCN_CONFIG_DIR` 覆盖，缺省 `~/.qoder-cn`。
fn cn_config_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("QODERCN_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".qoder-cn")))
}

/// 国际版配置目录：`QODER_CONFIG_DIR` 覆盖，缺省 `~/.qoder`。
fn intl_config_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("QODER_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".qoder")))
}

impl AgentAdapter for QoderAdapter {
    fn agent(&self) -> &'static str {
        "qoder"
    }

    /// 双根：国内版与国际版的 `projects/`（env 覆盖各自配置目录；
    /// 缺席 = 空扫描非错误）。
    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        let mut roots = Vec::new();
        if let Some(d) = cn_config_dir() {
            roots.push(d.join("projects"));
        }
        if let Some(d) = intl_config_dir() {
            roots.push(d.join("projects"));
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

    /// 行结构按 Claude Code 同构假设构造（真样本到位后如有出入，此
    /// 测试随解析层一并校正）。
    const MINI: &str = r#"{"type":"user","timestamp":"2026-11-24T05:00:00.000Z","message":{"role":"user","content":"qoder 的采集样例问题"}}
{"type":"assistant","timestamp":"2026-11-24T05:00:06.000Z","message":{"role":"assistant","content":[{"type":"text","text":"同构解析的应答。"}]}}
{"type":"summary","timestamp":"2026-11-24T05:01:00.000Z","summary":"不入语料"}
"#;

    /// 发现层：项目子目录下 .jsonl 收、同名会话目录（state.json 容器）
    /// 不产出。
    #[test]
    fn discovers_jsonl_skips_state_dirs() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(QoderAdapter::default());
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("Users-hjx-workspace-demo");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sess-q1.jsonl"), MINI).unwrap();
        // 同名会话目录 + state.json：不得干扰发现与解析
        let state_dir = proj.join("sess-q1");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join("state.json"), "{\"status\":\"done\"}").unwrap();

        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1, "只收 .jsonl，state 目录不产出");
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].session_key, "sess-q1");
        assert_eq!(segs[0].messages.len(), 2);
        assert_eq!(segs[0].messages[1].1, "同构解析的应答。");
    }

    /// 双根缺省形态与 env 覆盖（单函数顺序断言——env 全局态，避免与
    /// 其他测试并行竞态；edition 2024 的 set_var 是 unsafe，测试内可控）。
    #[test]
    fn default_roots_cover_cn_and_intl_with_env_override() {
        unsafe {
            std::env::remove_var("QODERCN_CONFIG_DIR");
            std::env::remove_var("QODER_CONFIG_DIR");
        }
        let ad: Arc<dyn AgentAdapter> = Arc::new(QoderAdapter::default());
        let roots = ad.default_roots();
        assert!(
            roots.iter().any(|p| p.ends_with(".qoder-cn/projects")),
            "{roots:?}"
        );
        assert!(
            roots.iter().any(|p| p.ends_with(".qoder/projects")),
            "{roots:?}"
        );

        let tmp = tempfile::tempdir().unwrap();
        unsafe {
            std::env::set_var("QODERCN_CONFIG_DIR", tmp.path());
            std::env::set_var("QODER_CONFIG_DIR", tmp.path());
        }
        let roots = ad.default_roots();
        unsafe {
            std::env::remove_var("QODERCN_CONFIG_DIR");
            std::env::remove_var("QODER_CONFIG_DIR");
        }
        assert!(
            roots.iter().all(|p| p.starts_with(tmp.path())),
            "env 覆盖后双根都指向临时配置目录：{roots:?}"
        );
    }

    #[test]
    fn registry_serves_qoder() {
        let ad = registry("qoder").unwrap();
        assert_eq!(ad.agent(), "qoder");
    }
}
