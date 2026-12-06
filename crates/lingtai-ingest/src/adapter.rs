//! AgentAdapter trait 与注册表（spec §5.2/§5.4）。
//!
//! adapter 只负责"读懂各家格式"：发现会话文件（[`AgentAdapter::list_sessions`]）
//! 与解析为消息流（[`AgentAdapter::parse`] → [`RawSegment`]）；切段/脱敏/
//! `-wNNN`/`at` 全部由 [`crate::extract`] 公共层统一施加——新 Agent 接入只
//! 写一个解析器。
//!
//! 注册表 [`registry`] 按名取 adapter（agent wire 值清单见 [`supported_agents`]，
//! 命名规范 spec §8）；未实现家（spec §5.4 五家 stub）返回 [`UNSUPPORTED_MSG`]
//! 明确报错等待格式样本。

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 消息角色（wire 上的 user/assistant 归一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// 一个被发现的会话文件（或库）——`mtime`/`size` 供 ingest_sched 水位判定。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionFile {
    pub path: PathBuf,
    /// 项目名（adapter 就源取；缺省由 parse 兜底）。
    pub project: Option<String>,
    /// 相对扫描根的路径标识（list→parse 传递通道；`/` 原样
    /// 保唯一。**扩展名形态是 adapter 级裁定**：docs 的 `.md` 去扩展、
    /// `.pdf` 保留扩展（键域独立——同 stem 的 md/pdf 不互覆
    /// upsert 键）。仅 docs 形态填；既有家恒 None）。
    pub rel_path: Option<String>,
    pub mtime_secs: u64,
    pub size: u64,
}

/// 原始段：单会话文件解析出的消息流（role, text, RFC3339 timestamp 原串）。
/// timestamp 缺失的源允许空串——编排层以文件 mtime 兜底并计数。
#[derive(Debug, Clone, PartialEq)]
pub struct RawSegment {
    /// 会话标识（文件 stem 或库内 id；切段后加 `-wNNN`）。
    pub session_key: String,
    pub project: String,
    pub messages: Vec<(Role, String, String)>,
    /// 内嵌图像字节旁路（M102 R4-D2）：adapter 解码过的 image part 原料
    /// （内容指纹 + base64 原样），供编排层落 `<data_dir>/imgraw` 缓存
    /// 后做 VLM 描述回填；占位行文本不含字节（M70 冻结格式不变）。
    /// 12 家无 image part 恒空 vec（仅 claude-code 填充）；零 lingtai
    /// 依赖不破——纯数据无 IO。
    pub images: Vec<RawImage>,
}

/// 内嵌图像原料（内容指纹语义：sha256 对**解码后字节**算——跨源可比，
/// 与占位行指纹同源）。
#[derive(Debug, Clone, PartialEq)]
pub struct RawImage {
    pub sha256_hex: String,
    pub mime: String,
    /// 标准 base64（无 data 前缀）。
    pub data_b64: String,
}

/// Agent 采集适配器（spec §5.2）。实现方只做格式解读；SQLite 源一律
/// `SQLITE_OPEN_READ_ONLY` 打开，绝不写用户工具的库。
pub trait AgentAdapter: Send + Sync {
    /// wire 上 transcripts.agent 字段值（小写连字符，spec §8）。
    fn agent(&self) -> &'static str;
    /// 默认扫描根（macOS 实测路径，可含多个候选）。
    fn default_roots(&self) -> Vec<PathBuf>;
    /// 发现会话文件。`since` 过滤文件 mtime；目录/库缺失计为空扫描非错误。
    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> anyhow::Result<Vec<SessionFile>>;
    /// 解析单个会话文件 → 原始段流（单文件一或多段——SQLite 源单库多会话）。
    /// 坏行跳过由实现方自行计略（宽容忍：缺表/缺键/坏 JSON 计空不报错）。
    fn parse(&self, file: &SessionFile) -> anyhow::Result<Vec<RawSegment>>;
}

/// stub 家（等格式样本）的统一报错文案。
pub const UNSUPPORTED_MSG: &str = "该 Agent 暂未支持，等待格式样本";

/// 已知 agent 名清单（实现 + stub 全量 13 家，spec §8 命名）。
pub fn supported_agents() -> Vec<&'static str> {
    vec![
        "claude-code",
        "codex",
        "gemini-cli",
        "opencode",
        "pi",
        "cursor",
        "trae",
        "qoder",
        "qwen-office",
        "doubao-work",
        "workbuddy",
        "deepseek-harness",
        "docs",
    ]
}

/// 按名取 adapter。未知名报错附清单；stub 名报"等待样本"（Task 9 起
/// 五家 stub 保持该文案；实现家随里程碑入表）。
pub fn registry(name: &str) -> anyhow::Result<Arc<dyn AgentAdapter>> {
    match name {
        "claude-code" => Ok(Arc::new(crate::adapters::claude_code::ClaudeCodeAdapter)),
        "codex" => Ok(Arc::new(crate::adapters::codex::CodexAdapter)),
        "cursor" => Ok(Arc::new(crate::adapters::vscdb::CURSOR)),
        "gemini-cli" => Ok(Arc::new(crate::adapters::gemini_cli::GeminiCliAdapter)),
        "opencode" => Ok(Arc::new(crate::adapters::opencode::OpencodeAdapter)),
        "pi" => Ok(Arc::new(crate::adapters::pi::PiAdapter)),
        "trae" => Ok(Arc::new(crate::adapters::vscdb::TRAE)),
        "workbuddy" => Ok(Arc::new(crate::adapters::workbuddy::WorkBuddyAdapter)),
        "deepseek-harness" => Ok(Arc::new(
            crate::adapters::deepseek_harness::DeepseekHarnessAdapter,
        )),
        "qoder" => Ok(Arc::new(crate::adapters::qoder::QoderAdapter::default())),
        "docs" => Ok(Arc::new(crate::adapters::docs::DocsAdapter)),
        other if supported_agents().contains(&other) => {
            anyhow::bail!("{UNSUPPORTED_MSG}：{other}（spec §5.4，等格式样本后补 adapter）")
        }
        other => anyhow::bail!(
            "unknown agent {other:?}; supported: {:?}",
            supported_agents()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 取错误文案（`Arc<dyn AgentAdapter>` 无 Debug，unwrap_err 编译不过）。
    fn err_of(r: anyhow::Result<Arc<dyn AgentAdapter>>) -> String {
        match r {
            Ok(_) => panic!("expected Err"),
            Err(e) => e.to_string(),
        }
    }

    /// 2 家 stub（spec §5.4，等格式样本；workbuddy/deepseek-harness/
    /// qoder 已落地 2026-11-24）：注册名已知、报"等待样本"文案。
    #[test]
    fn stubs_error_with_waiting_message() {
        for name in ["qwen-office", "doubao-work"] {
            let err = err_of(registry(name));
            assert!(err.contains(UNSUPPORTED_MSG), "{name}: {err}");
            assert!(supported_agents().contains(&name), "{name} 应在清单中列出");
        }
    }

    #[test]
    fn registry_rejects_unknown_and_stub_alike_until_implemented() {
        // 未知名：unknown 错误（不含 UNSUPPORTED_MSG）
        let err = err_of(registry("nope"));
        assert!(err.contains("unknown agent"), "{err}");
        // 已知 stub 名：等待样本错误（Task 9 保持；实现家入表后此处逐家翻转）
        let err = err_of(registry("doubao-work"));
        assert!(err.contains(UNSUPPORTED_MSG), "{err}");
        // claude-code 已实现（Task 3 翻转）；qoder 2026-11-24 翻转；
        // 其余实现家入表后逐家在此翻转
        assert!(registry("claude-code").is_ok());
        assert!(registry("qoder").is_ok());
        assert_eq!(supported_agents().len(), 13);
    }
}
