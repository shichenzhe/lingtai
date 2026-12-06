//! OpenCode adapter（spec §5.4；格式 2026-11-23 本机实测采样）。
//!
//! 源：`~/.local/share/opencode/opencode.db` SQLite 三表——
//! - `session(id, directory, time_created, ...)`：directory = 项目路径；
//! - `message(id, session_id, time_created /*ms epoch*/, data JSON{"role"})`；
//! - `part(message_id, data JSON{"type":"text","text":...})`：文本 part
//!   （step-start/step-finish 等非 text 类型跳过）。
//!
//! 单库多会话：list_sessions 返回 db 文件一项，parse 产出每 session 一段。
//! 只读打开（`SQLITE_OPEN_READ_ONLY`）；缺表/缺库 = 空扫描非错误。

use std::path::Path;

use anyhow::Result;
use rusqlite::OpenFlags;

use crate::adapter::{AgentAdapter, RawSegment, Role, SessionFile};

/// OpenCode 适配器。
pub struct OpencodeAdapter;

/// ms epoch → RFC3339（Millis 精度，UTC Z）。
fn ms_to_rfc3339(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

impl AgentAdapter for OpencodeAdapter {
    fn agent(&self) -> &'static str {
        "opencode"
    }

    fn default_roots(&self) -> Vec<std::path::PathBuf> {
        dirs::home_dir()
            .map(|h| h.join(".local/share/opencode"))
            .into_iter()
            .collect()
    }

    fn list_sessions(
        &self,
        root: &Path,
        since: Option<std::time::SystemTime>,
    ) -> Result<Vec<SessionFile>> {
        // root 即 opencode 数据目录；会话源 = opencode.db（mtime/size 供水位）
        let db = root.join("opencode.db");
        let Ok(md) = std::fs::metadata(&db) else {
            return Ok(Vec::new()); // 未装/未用 = 空扫描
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
                return Ok(Vec::new());
            }
        }
        Ok(vec![SessionFile {
            rel_path: None,
            path: db,
            project: None,
            mtime_secs: mtime,
            size: md.len(),
        }])
    }

    fn parse(&self, file: &SessionFile) -> Result<Vec<RawSegment>> {
        let conn =
            rusqlite::Connection::open_with_flags(&file.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // 缺表（版本演进/空库）= 空扫描非错误
        let has_tables = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('session','message','part')",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0);
        if has_tables < 3 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut sess =
            conn.prepare("SELECT id, directory FROM session ORDER BY time_created, id")?;
        let sess_rows =
            sess.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for s in sess_rows.filter_map(|s| s.ok()) {
            let (sid, directory) = s;
            let project = Path::new(&directory)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "opencode".to_string());
            let mut messages = Vec::new();
            let mut stmt = conn.prepare(
                "SELECT id, time_created, data FROM message WHERE session_id = ?1 ORDER BY time_created, id",
            )?;
            let rows = stmt.query_map([&sid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for m in rows.filter_map(|m| m.ok()) {
                let (mid, tms, data) = m;
                let Ok(d) = serde_json::from_str::<serde_json::Value>(&data) else {
                    continue;
                };
                let role = match d.get("role").and_then(serde_json::Value::as_str) {
                    Some("user") => Role::User,
                    Some("assistant") => Role::Assistant,
                    _ => continue,
                };
                let Some(at) = ms_to_rfc3339(tms) else {
                    continue;
                };
                // 该消息的 text part 拼接（type=="text" 才是语义正文）
                let mut ptext = Vec::new();
                let mut p =
                    conn.prepare("SELECT data FROM part WHERE message_id = ?1 ORDER BY id")?;
                let parts = p.query_map([&mid], |r| r.get::<_, String>(0))?;
                for pd in parts.filter_map(|x| x.ok()) {
                    let Ok(pv) = serde_json::from_str::<serde_json::Value>(&pd) else {
                        continue;
                    };
                    if pv.get("type").and_then(serde_json::Value::as_str) == Some("text") {
                        if let Some(t) = pv.get("text").and_then(serde_json::Value::as_str) {
                            ptext.push(t.to_string());
                        }
                    }
                }
                let text = ptext.join("\n");
                if text.trim().is_empty() {
                    continue;
                }
                messages.push((role, text, at));
            }
            if !messages.is_empty() {
                out.push(RawSegment {
                    session_key: sid,
                    project,
                    messages,
                    images: Vec::new(),
                });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::registry;
    use std::sync::Arc;

    /// 按实测 schema 建最小三表库（列名大小写与真库一致）。
    fn fixture_db(path: &Path) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch(
            r#"CREATE TABLE session (id text PRIMARY KEY, directory text NOT NULL, time_created integer NOT NULL);
               CREATE TABLE message (id text PRIMARY KEY, session_id text NOT NULL, time_created integer NOT NULL, data text NOT NULL);
               CREATE TABLE part (id text PRIMARY KEY, message_id text NOT NULL, data text NOT NULL);"#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session (id, directory, time_created) VALUES ('s1', '/Users/x/proj', 1789265413525)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES ('m1', 's1', 1789265413683, ?1)",
            [r#"{"role":"user","time":{"created":1789265413683}}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO part (id, message_id, data) VALUES ('p1', 'm1', ?1)",
            [r#"{"type":"text","text":"opencode 用户提问"}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES ('m2', 's1', 1789265429050, ?1)",
            [r#"{"role":"assistant","mode":"build"}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO part (id, message_id, data) VALUES ('p2', 'm2', ?1)",
            [r#"{"reason":"unknown","type":"step-finish"}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO part (id, message_id, data) VALUES ('p3', 'm2', ?1)",
            [r#"{"type":"text","text":"opencode 回答"}"#],
        )
        .unwrap();
    }

    #[test]
    fn parses_three_table_join_and_skips_non_text_parts() {
        let dir = tempfile::tempdir().unwrap();
        fixture_db(&dir.path().join("opencode.db"));
        let ad: Arc<dyn AgentAdapter> = Arc::new(OpencodeAdapter);
        let files = ad.list_sessions(dir.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        let segs = ad.parse(&files[0]).unwrap();
        assert_eq!(segs.len(), 1, "单会话单段");
        assert_eq!(segs[0].session_key, "s1");
        assert_eq!(segs[0].project, "proj", "project = directory basename");
        assert_eq!(segs[0].messages.len(), 2);
        assert_eq!(
            segs[0].messages[0],
            (
                Role::User,
                "opencode 用户提问".into(),
                "2026-09-13T02:10:13.683Z".into()
            ),
            "ms epoch → RFC3339 Millis UTC"
        );
        assert_eq!(
            segs[0].messages[1],
            (
                Role::Assistant,
                "opencode 回答".into(),
                "2026-09-13T02:10:29.050Z".into()
            )
        );
    }

    #[test]
    fn missing_or_schemaless_db_is_empty_scan() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(OpencodeAdapter);
        // 目录无 db
        let dir = tempfile::tempdir().unwrap();
        assert!(ad.list_sessions(dir.path(), None).unwrap().is_empty());
        // db 存在但无三表（空库）
        let dir2 = tempfile::tempdir().unwrap();
        let db = dir2.path().join("opencode.db");
        rusqlite::Connection::open(&db).unwrap();
        let files = ad.list_sessions(dir2.path(), None).unwrap();
        assert_eq!(files.len(), 1);
        assert!(ad.parse(&files[0]).unwrap().is_empty(), "缺表 = 空段非错误");
    }

    #[test]
    fn default_roots_and_registry() {
        let ad: Arc<dyn AgentAdapter> = Arc::new(OpencodeAdapter);
        assert!(
            ad.default_roots()
                .iter()
                .any(|p| p.ends_with(".local/share/opencode"))
        );
        assert_eq!(registry("opencode").unwrap().agent(), "opencode");
    }
}
