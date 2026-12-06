//! vscdb adapter（cursor + trae 共用，spec §5.4/§12）。
//!
//! 源：VSCode fork 的 `User/workspaceStorage/<hash>/state.vscdb`（SQLite
//! `ItemTable (key TEXT, value BLOB)`）。会话数据在聊天键族下（键名随版本
//! 漂移——`workbench.panel.aichat.view.aichat.chatData` / `composerData` /
//! `chat.ChatSessionStore` 等），故按 `%chat%`/`%composer%` 宽扫描 + 值 JSON
//! 形状探测（递归找含 `role`+文本字段的消息数组），解析不出计空不报错。
//!
//! 时间戳容忍策略（spec §12 裁定）：逐消息时间缺失时以**文件 mtime**
//! RFC3339 兜底（IDE 库无可靠逐消息时间）；时间基准不保真时宁可近似
//! 不弃数据（与 claude-code/pi 的"必需"口径差异在源能力，不在纪律）。
//!
//! 只读打开；project = 同目录 `workspace.json` 的 folder basename（缺 →
//! hash 目录名）。两实例仅 agent 名与根路径不同（cursor / trae）。

use std::path::Path;

use anyhow::Result;
use rusqlite::OpenFlags;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// vscdb 共用适配器（cursor 与 trae 两实例）。
pub struct VscdbAdapter {
    /// wire agent 名（"cursor" / "trae"）。
    pub agent: &'static str,
    /// 根路径后缀（相对 `~/Library/Application Support/`）：
    /// "Cursor/User/workspaceStorage" / "Trae/User/workspaceStorage"。
    pub root_suffix: &'static str,
}

impl AgentAdapter for VscdbAdapter {
    fn agent(&self) -> &'static str {
        self.agent
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        dirs::home_dir()
            .map(|h| h.join("Library/Application Support").join(self.root_suffix))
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
            let ws = e.path();
            if !ws.is_dir() {
                continue;
            }
            let db = ws.join("state.vscdb");
            let Ok(md) = std::fs::metadata(&db) else {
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
            let project = ws
                .join("workspace.json")
                .let_project_of_workspace_json()
                .unwrap_or_else(|| {
                    ws.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "vscdb".to_string())
                });
            out.push(SessionFile {
                rel_path: None,
                path: db,
                project: Some(project),
                mtime_secs: mtime,
                size: md.len(),
            });
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let conn =
            rusqlite::Connection::open_with_flags(&file.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let has_table = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='ItemTable'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0);
        if has_table == 0 {
            return Ok(Vec::new());
        }
        // mtime 兜底时间戳（毫秒精度）
        let fallback_ts = chrono::DateTime::from_timestamp(file.mtime_secs as i64, 0)
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();
        let project = file.project.clone().unwrap_or_else(|| "vscdb".to_string());
        let mut out = Vec::new();
        let mut stmt = conn.prepare(
            "SELECT key, value FROM ItemTable WHERE key LIKE '%chat%' OR key LIKE '%composer%'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1).unwrap_or_default(),
            ))
        })?;
        for (key, raw) in rows.filter_map(|x| x.ok()) {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) else {
                continue; // 非 JSON 值（blob 状态）跳过
            };
            // 形状探测：从值 JSON 递归收集 (role, text) 消息
            let mut messages = Vec::new();
            collect_messages(&v, &fallback_ts, &mut messages);
            if messages.is_empty() {
                continue;
            }
            // session_key：<workspace hash>:<key 短哈希>（同 db 多键防互吃）
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in key.as_bytes() {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
            let ws = file
                .path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "ws".to_string());
            out.push(RawSegment {
                session_key: format!("{ws}:{h:012x}"),
                project: project.clone(),
                messages,
                images: Vec::new(),
            });
        }
        Ok(out)
    }
}

/// cursor 实例。
pub const CURSOR: VscdbAdapter = VscdbAdapter {
    agent: "cursor",
    root_suffix: "Cursor/User/workspaceStorage",
};

/// trae 实例（同构不同根，搜证：字节 VSCode fork）。
pub const TRAE: VscdbAdapter = VscdbAdapter {
    agent: "trae",
    root_suffix: "Trae/User/workspaceStorage",
};

/// 递归探测：JSON 树里找"消息形"对象（含 role∈{user,assistant} 与文本
/// 字段 text|content(string)），按出现序收集。时间字段
/// timestamp|createdAt|time 存在且 RFC3339/epoch ms 可解析则用，否则
/// `fallback`（文件 mtime）。
fn collect_messages(v: &serde_json::Value, fallback: &str, out: &mut Vec<(Role, String, String)>) {
    match v {
        serde_json::Value::Object(m) => {
            let role = m.get("role").and_then(serde_json::Value::as_str);
            let role = match role {
                Some("user") => Some(Role::User),
                Some("assistant") => Some(Role::Assistant),
                _ => None,
            };
            let text = m
                .get("text")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    m.get("content").and_then(|c| match c {
                        serde_json::Value::String(s) => Some(s.clone()),
                        _ => None,
                    })
                });
            if let (Some(r), Some(t)) = (role, text) {
                if !t.trim().is_empty() {
                    let ts = m
                        .get("timestamp")
                        .or_else(|| m.get("createdAt"))
                        .or_else(|| m.get("time"))
                        .and_then(ts_of)
                        .unwrap_or_else(|| fallback.to_string());
                    out.push((r, t, ts));
                    return; // 消息对象不再向内递归（parts 已被 text 吸收）
                }
            }
            for (_, child) in m {
                collect_messages(child, fallback, out);
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                collect_messages(child, fallback, out);
            }
        }
        _ => {}
    }
}

/// 时间字段值（RFC3339 串 / epoch ms 数）→ RFC3339 串；不可解析 None。
/// （crate 内共享——gemini-cli 同款容忍策略。）
pub(crate) fn ts_of(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| {
            t.with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        }),
        serde_json::Value::Number(n) => n.as_i64().and_then(|ms| {
            chrono::DateTime::from_timestamp_millis(ms)
                .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        }),
        _ => None,
    }
}

/// workspace.json（`{"folder":"file:///path"}`）→ folder basename。
trait ProjectOf {
    fn let_project_of_workspace_json(&self) -> Option<String>;
}
impl ProjectOf for std::path::PathBuf {
    fn let_project_of_workspace_json(&self) -> Option<String> {
        let raw = std::fs::read_to_string(self).ok()?;
        let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let folder = v.get("folder").and_then(serde_json::Value::as_str)?;
        let path = folder.strip_prefix("file://").unwrap_or(folder);
        Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;

    /// 建一个最小 state.vscdb：ItemTable 含一个 chatData 键（值 = 嵌套
    /// chats 数组的消息形对象）+ 一个非 JSON blob 键 + workspace.json。
    fn fixture_ws(root: &Path) -> std::path::PathBuf {
        let ws = root.join("abc123ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            ws.join("workspace.json"),
            r#"{"folder":"file:///Users/x/myproj"}"#,
        )
        .unwrap();
        let conn = rusqlite::Connection::open(ws.join("state.vscdb")).unwrap();
        conn.execute_batch("CREATE TABLE ItemTable (key TEXT, value BLOB);")
            .unwrap();
        let chat = serde_json::json!({
            "chats": [{
                "messages": [
                    {"role": "user", "text": "cursor 提问", "timestamp": 1789265413683i64},
                    {"role": "assistant", "content": "cursor 回答"}
                ]
            }]
        });
        conn.execute(
            "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
            rusqlite::params![
                "workbench.panel.aichat.view.aichat.chatData",
                chat.to_string().into_bytes()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ItemTable (key, value) VALUES ('memento/chat.bad', ?1)",
            rusqlite::params![vec![0u8, 159, 146, 150]], // 非 UTF-8 blob → from_slice 失败跳过
        )
        .unwrap();
        ws
    }

    fn sf(path: std::path::PathBuf, project: Option<String>) -> SessionFile {
        SessionFile {
            rel_path: None,
            path,
            project,
            mtime_secs: 1_789_000_000,
            size: 1,
        }
    }

    #[test]
    fn parses_chat_keys_with_shape_probe_and_mtime_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let ws = fixture_ws(dir.path());
        let db = ws.join("state.vscdb");
        let ad = &CURSOR;
        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].project.as_deref(),
            Some("myproj"),
            "workspace.json folder basename"
        );
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1, "一个 chat 键一段");
        assert!(
            segs[0].session_key.starts_with("abc123ws:"),
            "键空间防互吃：{}",
            segs[0].session_key
        );
        assert_eq!(segs[0].messages.len(), 2);
        assert_eq!(
            segs[0].messages[0],
            (
                Role::User,
                "cursor 提问".into(),
                "2026-09-13T02:10:13.683Z".into()
            ),
            "epoch ms 解析"
        );
        assert_eq!(
            segs[0].messages[1].2,
            chrono::DateTime::from_timestamp(files[0].mtime_secs as i64, 0)
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "缺时间 → 该文件 mtime 兜底（list 给的真实 mtime）"
        );
        // 直接 parse 路径（无 list）：project 参数注入
        let segs2 = ad.parse(&sf(db, Some("p".into()))).unwrap();
        assert_eq!(segs2[0].project, "p");
    }

    #[test]
    fn empty_ws_and_missing_root_are_empty() {
        let ad = &TRAE;
        assert!(
            ad.list_sessions(Path::new("/nonexistent"), None)
                .unwrap()
                .is_empty()
        );
        let dir = tempfile::tempdir().unwrap();
        // 空目录（无 state.vscdb）
        std::fs::create_dir_all(dir.path().join("hash1")).unwrap();
        assert!(ad.list_sessions(dir.path(), None).unwrap().is_empty());
        // db 无 ItemTable → parse 空
        let dir2 = tempfile::tempdir().unwrap();
        let db = dir2.path().join("state.vscdb");
        rusqlite::Connection::open(&db).unwrap();
        assert!(ad.parse(&sf(db, None)).unwrap().is_empty());
    }

    #[test]
    fn registry_serves_cursor_and_trae() {
        assert_eq!(registry("cursor").unwrap().agent(), "cursor");
        assert_eq!(registry("trae").unwrap().agent(), "trae");
        assert!(CURSOR.default_roots()[0].ends_with("Cursor/User/workspaceStorage"));
        assert!(TRAE.default_roots()[0].ends_with("Trae/User/workspaceStorage"));
    }
}
