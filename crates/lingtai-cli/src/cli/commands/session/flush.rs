//! session flush：会话结束 hook 的待发队列与后台投递（设计稿
//! `docs/specs/2026-12-13-session-end-hook-design.md` 方案 C）。hook 只登记
//! （毫秒级，不读会话文件、不碰网络）；投递进程走适配器路径——解析、
//! 脱敏、切段、逐段带 `at` 上送，与 `session ingest` 同一段代码。

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// 一条待发记录（`spool/pending/<哈希>.json`；永久失败后带原因挪进 `failed/`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingRecord {
    /// 会话记录文件路径（登记时不读、不解析——只当指针）。
    pub transcript_path: PathBuf,
    pub session_id: String,
    /// 登记时的 `basename(cwd)`；记录里取不到消息级 cwd 时才用它。
    pub project: String,
    /// 登记时刻（RFC3339）；队列按它从旧到新排。
    pub enqueued_at: String,
    /// 挪进 failed/ 时附上的原因与时刻（pending 里恒 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<String>,
}

/// 记录文件名 = 路径的 SHA-256 前 32 位：同一路径重复登记覆盖同一条。
pub(crate) fn record_name(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let hex = format!("{:x}", Sha256::digest(path.to_string_lossy().as_bytes()));
    format!("{}.json", &hex[..32])
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// 目录名（带尾斜杠也取得到）；根目录之类取不到时给占位名。
fn dir_name(p: &Path) -> String {
    p.file_name()
        .or_else(|| p.parent().and_then(Path::file_name))
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "claude-code".to_string())
}

/// 写文件：先写同目录的临时名再 rename（要么完整要么不存在）。
fn write_atomic(dst: &Path, body: &[u8]) -> Result<PathBuf> {
    let tmp = dst.with_file_name(format!(
        ".tmp-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    fs::write(&tmp, body).with_context(|| format!("写 {} 失败", tmp.display()))?;
    fs::rename(&tmp, dst).with_context(|| format!("改名为 {} 失败", dst.display()))?;
    Ok(dst.to_path_buf())
}

/// 待发队列目录：`<root>/pending/`、`<root>/failed/`、`<root>/.lock`。
#[derive(Debug, Clone)]
pub(crate) struct Spool {
    pub root: PathBuf,
}

impl Spool {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(crate) fn pending_dir(&self) -> PathBuf {
        self.root.join("pending")
    }

    pub(crate) fn failed_dir(&self) -> PathBuf {
        self.root.join("failed")
    }

    /// 登记一条待发记录：临时文件写完后 rename 成正式名；同一会话文件
    /// 重复登记覆盖同一条。
    pub(crate) fn enqueue(&self, rec: &PendingRecord) -> Result<PathBuf> {
        let dir = self.pending_dir();
        fs::create_dir_all(&dir).with_context(|| format!("创建目录 {} 失败", dir.display()))?;
        let body = serde_json::to_vec_pretty(rec).context("序列化待发记录失败")?;
        write_atomic(&dir.join(record_name(&rec.transcript_path)), &body)
    }

    /// 待发记录，按（登记时刻, 文件名）从旧到新；读不出或不合法的挪进
    /// failed/，不堵队首。
    pub(crate) fn pending(&self) -> Result<Vec<(PathBuf, PendingRecord)>> {
        let dir = self.pending_dir();
        let mut out: Vec<(String, String, PathBuf, PendingRecord)> = Vec::new();
        let entries = match fs::read_dir(&dir) {
            Ok(it) => it,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(out.into_iter().map(|(_, _, p, r)| (p, r)).collect());
            }
            Err(e) => return Err(e).with_context(|| format!("读目录 {} 失败", dir.display())),
        };
        for entry in entries {
            let path = entry?.path();
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if !name.ends_with(".json") {
                continue; // 写了一半的临时文件与别的东西不碰
            }
            match fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
            {
                Some(rec) => out.push((rec.enqueued_at.clone(), name, path, rec)),
                None => {
                    tracing::warn!(path = %path.display(), "session flush：待发记录读不出，挪进 failed");
                    self.fail(&path, "unreadable_record", &now_rfc3339())?;
                }
            }
        }
        out.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        Ok(out
            .into_iter()
            .map(|(_, _, path, rec)| (path, rec))
            .collect())
    }

    /// 永久失败：给记录附上原因与时刻，挪进 failed/（文件名不变）。
    pub(crate) fn fail(&self, src: &Path, reason: &str, now: &str) -> Result<PathBuf> {
        let raw = fs::read(src).with_context(|| format!("读 {} 失败", src.display()))?;
        let body = match serde_json::from_slice::<PendingRecord>(&raw) {
            Ok(mut rec) => {
                rec.failed_reason = Some(reason.to_string());
                rec.failed_at = Some(now.to_string());
                serde_json::to_vec_pretty(&rec).context("序列化待发记录失败")?
            }
            Err(_) => raw, // 本来就读不出：原样挪走
        };
        fs::create_dir_all(self.failed_dir())
            .with_context(|| format!("创建目录 {} 失败", self.failed_dir().display()))?;
        let name = src.file_name().unwrap_or_default();
        let dst = write_atomic(&self.failed_dir().join(name), &body)?;
        fs::remove_file(src).with_context(|| format!("删 {} 失败", src.display()))?;
        Ok(dst)
    }

    /// 超过封顶条数时丢最旧的，返回丢弃条数。
    pub(crate) fn trim_oldest(&self, max: usize) -> Result<usize> {
        let all = self.pending()?;
        let drop_n = all.len().saturating_sub(max);
        for (path, rec) in &all[..drop_n] {
            fs::remove_file(path).with_context(|| format!("删 {} 失败", path.display()))?;
            tracing::warn!(
                session = %rec.session_id,
                "session flush：待发队列超过封顶，丢掉最旧的一条"
            );
        }
        Ok(drop_n)
    }

    /// （待发数, failed/ 里的记录数, 最旧一条的登记时刻）。
    pub(crate) fn counts(&self) -> Result<(usize, usize, Option<String>)> {
        let pending = self.pending()?;
        let oldest = pending.first().map(|(_, r)| r.enqueued_at.clone());
        let failed = fs::read_dir(self.failed_dir())
            .map(|it| {
                it.filter_map(Result::ok)
                    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                    .count()
            })
            .unwrap_or(0);
        Ok((pending.len(), failed, oldest))
    }

    /// 投递进程的排他锁：拿不到（另一实例在跑）返回 None；进程退出或崩溃
    /// 时由操作系统释放，不需要陈旧锁判定。
    pub(crate) fn lock(&self) -> Result<Option<fs::File>> {
        use fs4::FileExt;
        fs::create_dir_all(&self.root)
            .with_context(|| format!("创建目录 {} 失败", self.root.display()))?;
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(".lock"))
            .context("打开 spool/.lock 失败")?;
        match f.try_lock_exclusive() {
            Ok(()) => Ok(Some(f)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e).context("取 spool/.lock 排他锁失败"),
        }
    }
}

/// hook 的 stdin → 待发记录。记录文件不存在、stdin 不是 JSON 或没带
/// `transcript_path` 时返回 None（没东西可送，不登记也不报错）。`project`
/// 取 stdin 里的 `cwd` 的目录名（它跟着 Claude 当前目录走），缺失才用
/// `fallback_cwd`；`session_id` 缺失时取记录文件名去扩展名。
pub(crate) fn record_from_hook_input(
    input: &str,
    fallback_cwd: &Path,
    now: &str,
) -> Option<PendingRecord> {
    let v: serde_json::Value = serde_json::from_str(input).ok()?;
    let path = PathBuf::from(v.get("transcript_path")?.as_str()?);
    if !path.is_file() {
        return None;
    }
    let session_id = v
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))?;
    let cwd = v
        .get("cwd")
        .and_then(serde_json::Value::as_str)
        .map(Path::new)
        .unwrap_or(fallback_cwd);
    Some(PendingRecord {
        transcript_path: path,
        session_id,
        project: dir_name(cwd),
        enqueued_at: now.to_string(),
        failed_reason: None,
        failed_at: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &Path, at: &str) -> PendingRecord {
        PendingRecord {
            transcript_path: path.to_path_buf(),
            session_id: "s".into(),
            project: "p".into(),
            enqueued_at: at.into(),
            failed_reason: None,
            failed_at: None,
        }
    }

    #[test]
    fn enqueue_is_atomic_and_same_path_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        let p1 = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        let p2 = spool.enqueue(&rec(&t, "2026-12-13T02:00:00Z")).unwrap();
        assert_eq!(p1, p2, "同一路径重复登记是覆盖，不是追加");
        let all = spool.pending().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1.enqueued_at, "2026-12-13T02:00:00Z");
        assert_eq!(all[0].1.failed_reason, None);
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path().join("spool/pending"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "不留临时文件：{leftovers:?}");
    }

    #[test]
    fn pending_orders_oldest_first_and_quarantines_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        for (name, at) in [
            ("b.jsonl", "2026-12-13T03:00:00Z"),
            ("a.jsonl", "2026-12-13T01:00:00Z"),
        ] {
            let t = tmp.path().join(name);
            std::fs::write(&t, "x").unwrap();
            spool.enqueue(&rec(&t, at)).unwrap();
        }
        std::fs::create_dir_all(tmp.path().join("spool/pending")).unwrap();
        std::fs::write(tmp.path().join("spool/pending/broken.json"), b"{not json").unwrap();
        let all = spool.pending().unwrap();
        let names: Vec<_> = all
            .iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        let want: Vec<_> = [
            record_name(&tmp.path().join("a.jsonl")),
            record_name(&tmp.path().join("b.jsonl")),
        ]
        .into_iter()
        .collect();
        assert_eq!(names, want, "最旧优先；读不出的记录不堵队首");
        let failed = std::fs::read_dir(tmp.path().join("spool/failed"))
            .unwrap()
            .count();
        assert_eq!(failed, 1, "读不出的记录挪进 failed");
    }

    #[test]
    fn fail_attaches_reason_and_removes_pending() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        let p = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        let f = spool
            .fail(&p, "source_missing", "2026-12-13T01:05:00Z")
            .unwrap();
        assert!(f.starts_with(tmp.path().join("spool/failed")));
        assert!(!p.exists());
        let body: PendingRecord = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(body.failed_reason.as_deref(), Some("source_missing"));
        assert_eq!(body.failed_at.as_deref(), Some("2026-12-13T01:05:00Z"));
        assert_eq!(spool.counts().unwrap(), (0, 1, None));
    }

    #[test]
    fn trim_oldest_drops_beyond_the_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        for i in 0..5 {
            let t = tmp.path().join(format!("{i}.jsonl"));
            std::fs::write(&t, "x").unwrap();
            spool
                .enqueue(&rec(&t, &format!("2026-12-13T01:0{i}:00Z")))
                .unwrap();
        }
        assert_eq!(spool.trim_oldest(3).unwrap(), 2);
        let all = spool.pending().unwrap();
        let keep: Vec<_> = all
            .iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            keep,
            vec![
                record_name(&tmp.path().join("2.jsonl")),
                record_name(&tmp.path().join("3.jsonl")),
                record_name(&tmp.path().join("4.jsonl")),
            ]
        );
        assert_eq!(
            spool.counts().unwrap().2.as_deref(),
            Some("2026-12-13T01:02:00Z")
        );
    }

    #[test]
    fn lock_is_exclusive_and_released_with_the_handle() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let first = spool.lock().unwrap();
        assert!(first.is_some());
        assert!(spool.lock().unwrap().is_none(), "第二个投递进程拿不到锁");
        drop(first);
        assert!(
            spool.lock().unwrap().is_some(),
            "句柄释放即解锁（进程崩溃同理）"
        );
    }

    #[test]
    fn hook_input_becomes_a_record_or_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path().join("abc.jsonl");
        std::fs::write(&t, "x").unwrap();
        let cwd = tmp.path().join("work/lingtai");
        let ok = record_from_hook_input(
            &format!(
                r#"{{"session_id":"abc","transcript_path":{},"cwd":{}}}"#,
                serde_json::json!(t),
                serde_json::json!(cwd)
            ),
            Path::new("/fallback"),
            "2026-12-13T01:00:00Z",
        )
        .unwrap();
        assert_eq!(ok.transcript_path, t);
        assert_eq!(ok.session_id, "abc");
        assert_eq!(ok.project, "lingtai", "project = basename(cwd)");
        assert_eq!(ok.enqueued_at, "2026-12-13T01:00:00Z");
        // stdin 不带 cwd 与 session_id：project 回落到进程工作目录的目录名，
        // session_id 取记录文件名去扩展名
        let no_cwd = record_from_hook_input(
            &format!(r#"{{"transcript_path":{}}}"#, serde_json::json!(t)),
            Path::new("/elsewhere/proj"),
            "2026-12-13T01:00:00Z",
        )
        .unwrap();
        assert_eq!(no_cwd.project, "proj");
        assert_eq!(no_cwd.session_id, "abc");
        // 记录文件不存在：没东西可送，不登记
        let missing = tmp.path().join("gone.jsonl");
        assert!(
            record_from_hook_input(
                &format!(r#"{{"transcript_path":{}}}"#, serde_json::json!(missing)),
                Path::new("/fallback"),
                "2026-12-13T01:00:00Z",
            )
            .is_none()
        );
        // stdin 不是 JSON、或没带 transcript_path：同样不登记，不报错
        for stdin in ["not json", r#"{"session_id":"abc"}"#] {
            assert!(
                record_from_hook_input(stdin, Path::new("/fallback"), "2026-12-13T01:00:00Z")
                    .is_none(),
                "{stdin}"
            );
        }
    }
}
