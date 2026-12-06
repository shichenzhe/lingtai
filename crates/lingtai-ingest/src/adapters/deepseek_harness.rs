//! DeepSeek Harness（dsh）adapter（四家 stub 之次落地，2026-11-24 用户
//! 供目录 + 源码线索，格式自本机真样本逆向实证）。
//!
//! 源：`~/.dsh/sessions/<折叠路径>/<session-uuid>/session.v4.jsonl.zstd`
//! ——两层目录（cwd 折叠目录 → 会话目录）+ **zstd 压缩 JSONL** 事件流。
//!
//! 行格式（真样本实证，v4）：
//! - 首行 `type=session`：`cwd`（原文——project 取其 basename，折叠目录
//!   名仅 fallback）；
//! - `type=user/message`：`data={content:[{type,text}], source:{kind}, role}`
//!   ——**`source.kind=="user"` 才采集**（`runtime-context`/`skill-catalog`/
//!   `time-context` 系框架注入，剥离——真样本 5 条里 3 条是注入）；
//! - `type=assistant/message`：正文嵌一层 `data.message={role, content:[…]}`，
//!   parts 只取 `type=="text"`（`reasoning` 剥离，同 Claude Code thinking
//!   语义）；
//! - `time` = epoch **毫秒**（转 RFC3339 透传——时间保真链沿公共层）；
//! - 解压：zstd 优先，**失败回退纯文本**（宽容忍：测试 fixture 免压缩、
//!   未来版本若改存明文仍工作）。
//!
//! 参照：github.com/deepseek-ai/deepseek-harness。

use std::io::Read;
use std::path::Path;

use anyhow::Result;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// DeepSeek Harness 适配器。
pub struct DeepseekHarnessAdapter;

impl AgentAdapter for DeepseekHarnessAdapter {
    fn agent(&self) -> &'static str {
        "deepseek-harness"
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        dirs::home_dir()
            .map(|h| h.join(".dsh/sessions"))
            .into_iter()
            .collect()
    }

    /// 两层遍历：折叠路径目录 → 会话目录 → `session.*.jsonl.zstd`（或裸
    /// `.jsonl`——宽容忍）。目录缺失 = 空扫描。
    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> Result<Vec<SessionFile>> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(root) else {
            return Ok(out);
        };
        for fold in rd.filter_map(|e| e.ok()) {
            let fold_path = fold.path();
            if !fold_path.is_dir() {
                continue;
            }
            let Ok(sessions) = std::fs::read_dir(&fold_path) else {
                continue;
            };
            for sess in sessions.filter_map(|e| e.ok()) {
                let sess_path = sess.path();
                if !sess_path.is_dir() {
                    continue;
                }
                let Ok(files) = std::fs::read_dir(&sess_path) else {
                    continue;
                };
                for f in files.filter_map(|e| e.ok()) {
                    let p = f.path();
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    let is_source = name.starts_with("session.")
                        && (name.ends_with(".jsonl.zstd") || name.ends_with(".jsonl"));
                    if !is_source {
                        continue;
                    }
                    let Ok(md) = std::fs::metadata(&p) else {
                        continue;
                    };
                    let mtime_secs = md
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    if let Some(s) = since {
                        let m = std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime_secs);
                        if m < s {
                            continue;
                        }
                    }
                    out.push(SessionFile {
                        rel_path: None,
                        project: Some(fold.file_name().to_string_lossy().into_owned()),
                        path: p,
                        mtime_secs,
                        size: md.len(),
                    });
                }
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let raw = read_maybe_zstd(&file.path)?;
        let mut cwd_project: Option<String> = None;
        let mut messages = Vec::new();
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
                    if let Some(cwd) = v.get("cwd").and_then(serde_json::Value::as_str) {
                        cwd_project = Some(
                            Path::new(cwd)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| cwd.to_string()),
                        );
                    }
                }
                Some("user/message") => {
                    let data = v.get("data").cloned().unwrap_or(serde_json::Value::Null);
                    let kind = data
                        .pointer("/source/kind")
                        .and_then(serde_json::Value::as_str);
                    if kind != Some("user") {
                        continue; // runtime-context / skill-catalog / time-context 注入剥离
                    }
                    let Some(ts) = epoch_ms_to_rfc3339(&v) else {
                        continue;
                    };
                    let text = parts_text(data.get("content"));
                    if !text.trim().is_empty() {
                        messages.push((Role::User, text, ts));
                    }
                }
                Some("assistant/message") => {
                    let Some(ts) = epoch_ms_to_rfc3339(&v) else {
                        continue;
                    };
                    let text = parts_text(v.pointer("/data/message/content"));
                    if !text.trim().is_empty() {
                        messages.push((Role::Assistant, text, ts));
                    }
                }
                _ => continue,
            }
        }
        let project = cwd_project
            .or_else(|| file.project.clone())
            .unwrap_or_else(|| "deepseek-harness".to_string());
        let session_key = file
            .path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .and_then(|d| d.strip_prefix("session-").map(str::to_string))
            .unwrap_or_else(|| "session".to_string());
        Ok(vec![RawSegment {
            session_key,
            project,
            messages,
            images: Vec::new(),
        }])
    }
}

/// zstd 优先、失败回退纯文本（宽容忍：fixture 免压缩/未来明文形态）。
/// dsh 是**追加式多 frame 流**（每批 flush 一个独立 zstd frame——真样本
/// 43 frames），ruzstd 的 StreamingDecoder 单 frame 即 EOF → 按 magic
/// 切块逐帧解压拼接（`zstd -d` 处理 concatenated streams 的同款做法；
/// 帧内字节碰巧成 magic 的误切概率 ~2⁻³²/位置，后果=该块解压报错可观测）。
fn read_maybe_zstd(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)?;
    if !bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    let mut out = Vec::new();
    let bounds = zstd_frame_bounds(&bytes);
    for chunk in bounds {
        let mut dec = ruzstd::StreamingDecoder::new(std::io::Cursor::new(chunk))?;
        dec.read_to_end(&mut out)?;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// 返回各 zstd frame 的字节切片（magic `28 B5 2F FD` 扫描切界）。
fn zstd_frame_bounds(bytes: &[u8]) -> Vec<&[u8]> {
    const MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4] == MAGIC {
            starts.push(i);
            i += 4;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(idx, &s)| {
            let end = starts.get(idx + 1).copied().unwrap_or(bytes.len());
            &bytes[s..end]
        })
        .collect()
}

/// parts 数组 → 纯文本：只取 `type=="text"` 的 `text` 字段（reasoning 等
/// 剥离），多 part 换行拼接；string 直取。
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

/// 行级 `time`（epoch 毫秒）→ RFC3339 UTC（秒级截断毫秒保留三位）。
fn epoch_ms_to_rfc3339(v: &serde_json::Value) -> Option<String> {
    let ms = v.get("time").and_then(serde_json::Value::as_i64)?;
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let dt = chrono::DateTime::from_timestamp(secs, (millis as u32) * 1_000_000)?;
    Some(dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;
    use std::sync::Arc;

    /// 行集按真样本 v4 形态构造（本机 ~/.dsh 实测逆向，2026-11-24）：
    /// session 首行 / 注入剥离三类 / 真用户 / assistant（reasoning+text）。
    const MINI: &str = r#"{"type":"session","version":7,"id":"s-1","createdAt":1790733650800,"cwd":"/Users/hjx/workspace/tool"}
{"type":"permission/preset","seq":0,"time":1790733650900,"data":{}}
{"type":"user/message","seq":9,"time":1795491892993,"data":{"content":[{"type":"text","text":"厦门今天天气如何"}],"source":{"kind":"user","rpcId":"abc"},"role":"user","id":"u1"}}
{"type":"user/message","seq":10,"time":1795491893000,"data":{"content":[{"type":"text","text":"Current runtime context …"}],"source":{"kind":"runtime-context"},"role":"user","id":"u2"}}
{"type":"user/message","seq":11,"time":1795491893100,"data":{"content":[{"type":"text","text":"<system-reminder>skills…"}],"source":{"kind":"skill-catalog"},"role":"user","id":"u3"}}
{"type":"user/message","seq":12,"time":1795491893200,"data":{"content":[{"type":"text","text":"Time sampled…"}],"source":{"kind":"time-context"},"role":"user","id":"u4"}}
{"type":"assistant/message","seq":20,"time":1795491894993,"data":{"turn":1,"step":1,"message":{"role":"assistant","content":[{"type":"reasoning","text":"内部推理应剥离"},{"type":"text","text":"今日小雨 15℃，东北风 5 级。"}]},"usage":{}}}
{"type":"turn/end","seq":30,"time":1795491895993,"data":{}}
"#;

    #[test]
    fn parses_messages_strips_injection_and_reasoning() {
        let dir = tempfile::tempdir().unwrap();
        let fold = dir.path().join("--Users-hjx-workspace-tool--");
        let sess = fold.join("session-70e05378-d687-40da-af18-fba5cd0e6657");
        std::fs::create_dir_all(&sess).unwrap();
        std::fs::write(sess.join("session.v4.jsonl"), MINI).unwrap();

        let ad: Arc<dyn AgentAdapter> = Arc::new(DeepseekHarnessAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1, "两层目录发现会话文件");

        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1);
        let s = &segs[0];
        assert_eq!(
            s.session_key, "70e05378-d687-40da-af18-fba5cd0e6657",
            "会话目录名去 session- 前缀"
        );
        assert_eq!(s.project, "tool", "project = 首行 session.cwd 的 basename");
        assert_eq!(s.messages.len(), 2, "真用户 1 + assistant 正文 1");
        assert_eq!(s.messages[0].0, Role::User);
        assert_eq!(s.messages[0].1, "厦门今天天气如何");
        assert_eq!(
            s.messages[0].2, "2026-11-24T03:44:52.993Z",
            "epoch ms → RFC3339 毫秒（1795491892993）"
        );
        assert_eq!(
            s.messages[1].1, "今日小雨 15℃，东北风 5 级。",
            "reasoning 剥离只留 text"
        );
    }

    #[test]
    fn default_roots_point_at_dsh_sessions() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(DeepseekHarnessAdapter);
        assert!(
            ad.default_roots()
                .iter()
                .any(|p| p.ends_with(".dsh/sessions"))
        );
    }

    #[test]
    fn missing_root_is_empty_scan() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(DeepseekHarnessAdapter);
        assert!(
            ad.list_sessions(Path::new("/nonexistent/dsh"), None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn registry_serves_deepseek_harness() {
        let ad = registry("deepseek-harness").unwrap();
        assert_eq!(ad.agent(), "deepseek-harness");
    }

    /// 真机样本回归（本机 ~/.dsh 存在时才跑；CI/无样本环境静默跳过）：
    /// zstd 真路径解压 + 行解析产出非空。
    #[test]
    fn real_machine_sample_roundtrip() {
        let real = dirs::home_dir()
            .map(|h| h.join(".dsh/sessions"))
            .filter(|p| p.exists());
        let Some(root) = real else {
            return; // 无样本环境跳过
        };
        let ad: Arc<dyn AgentAdapter> = Arc::new(DeepseekHarnessAdapter);
        let files = ad.list_sessions(&root, None).unwrap();
        assert!(!files.is_empty(), "本机有 .dsh/sessions 应发现会话");
        let mut total = 0usize;
        for f in &files {
            let segs = ad.parse(f).unwrap();
            for s in segs {
                total += s.messages.len();
            }
        }
        assert!(
            total > 0,
            "真样本应解析出消息（zstd 路径），得 0 = 解压或行格式回退吞错"
        );
    }
}
