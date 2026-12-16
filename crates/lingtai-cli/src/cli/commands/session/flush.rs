//! session flush：会话结束 hook 的待发队列与后台投递（设计稿
//! `docs/specs/2026-12-13-session-end-hook-design.md` 方案 C）。hook 只登记
//! （毫秒级，不读会话文件、不碰网络）；投递进程走适配器路径——解析、
//! 脱敏、切段、逐段带 `at` 上送，与 `session ingest` 同一段代码。

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cli::commands::session::ingest::{
    VisionCtx, VisionStack, capture_client, segment_body, segments_of,
};
use crate::cli::i18n::{ct, ctf};
use crate::config::settings::{resolve_client, resolve_vision};
use lingtai_ingest::adapters::claude_code::ClaudeCodeAdapter;
use lingtai_ingest::extract::{IngestSegment, machine_name};

/// 一条待发记录（`spool/pending/<哈希>.json`；永久失败后带原因挪进 `failed/`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingRecord {
    /// 会话记录文件路径（登记时不读、不解析——只当指针）。
    pub transcript_path: PathBuf,
    pub session_id: String,
    /// 登记时的 `basename(cwd)`；记录里取不到消息级 cwd 时才用它。
    pub project: String,
    /// 登记时刻（RFC3339）；同一组里按它从旧到新排。
    pub enqueued_at: String,
    /// 瞬时失败放弃过：之后每次触发只试一次（不再退避八轮），排在没试过
    /// 的记录后面。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub given_up: bool,
    /// 被证实的放弃次数——放弃的同一回投递里有别的记录送达（服务端是
    /// 好的、就它送不出去）才记一次；记满五次挪进 failed/。服务端没起来
    /// 的那些回不计。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub confirmed_giveups: u32,
    /// 挪进 failed/ 时附上的原因与时刻（从 failed/ 挪回待发的记录读出来时
    /// 连账一起清掉，见 [`Self::revived`]——处理中的记录上恒 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<String>,
    /// 这次登记来自压缩边界：投递的每一段带 `compact` 标记，服务端落库后
    /// 唤醒 dream。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compact: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl PendingRecord {
    /// 从 failed/ 挪回待发的记录带着上一轮的放弃计数、原因与时刻：重送从
    /// 头的账算起——不然只试一次、再失败一回就又进 failed/。
    fn revived(mut self) -> Self {
        if self.failed_reason.take().is_some() {
            self.failed_at = None;
            self.given_up = false;
            self.confirmed_giveups = 0;
        }
        self
    }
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

/// 建目录并收紧成仅本人可进（unix）：队列里的东西不给同机其他账号看。
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    restrict(dir, 0o700);
    Ok(())
}

/// 权限收紧尽力而为：不支持权限位的文件系统（FAT、部分网络挂载）上
/// chmod 会失败——记录只是路径指针，少收紧一次也比登记失败、会话静默
/// 丢掉强；告警后照常。
#[cfg(unix)]
fn restrict(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
        tracing::warn!(path = %path.display(), error = %e, "session flush：收紧权限失败，照常继续");
    }
}

/// 目录里以 `prefix` 开头、`.json` 结尾的普通文件数（不读内容；同名目录
/// 不算）。目录不存在算 0；别的读不出来（权限坏了之类）报错——调用方
/// 决定怎么办，不能当成空。
fn json_file_count(dir: &Path, prefix: &str) -> Result<usize> {
    let entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e).with_context(|| format!("读目录 {} 失败", dir.display())),
    };
    Ok(entries
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            e.file_type().is_ok_and(|t| t.is_file())
                && n.starts_with(prefix)
                && n.ends_with(".json")
        })
        .count())
}

/// 写文件：先写同目录的临时名再 rename（要么完整要么不存在）；unix 下
/// 文件仅本人可读写。
fn write_atomic(dst: &Path, body: &[u8]) -> Result<PathBuf> {
    use std::io::Write;
    let tmp = dst.with_file_name(format!(
        ".tmp-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("写 {} 失败", tmp.display()))?;
    let written = f.write_all(body);
    drop(f);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("写 {} 失败", tmp.display()));
    }
    fs::rename(&tmp, dst).with_context(|| format!("改名为 {} 失败", dst.display()))?;
    Ok(dst.to_path_buf())
}

/// 待发队列目录：`<root>/pending/`、`<root>/failed/`、`<root>/claim/`、`<root>/.lock`。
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

    /// 投递进程认领的记录：处理期间记录从 pending/ 挪到这里。
    pub(crate) fn claim_dir(&self) -> PathBuf {
        self.root.join("claim")
    }

    /// 旧版 hook 的待发目录（整文件载荷，与 spool 同级）；投递时转送。
    pub(crate) fn legacy_outbox(&self) -> PathBuf {
        self.root.parent().unwrap_or(&self.root).join("outbox")
    }

    /// 登记一条待发记录：临时文件写完后 rename 成正式名；同一会话文件
    /// 重复登记覆盖同一条。
    pub(crate) fn enqueue(&self, rec: &PendingRecord) -> Result<PathBuf> {
        let dir = self.pending_dir();
        private_dir(&self.root)
            .with_context(|| format!("创建目录 {} 失败", self.root.display()))?;
        private_dir(&dir).with_context(|| format!("创建目录 {} 失败", dir.display()))?;
        let body = serde_json::to_vec_pretty(rec).context("序列化待发记录失败")?;
        write_atomic(&dir.join(record_name(&rec.transcript_path)), &body)
    }

    /// 登记一条来自 hook 的待发记录；`compact` = 这次登记是不是压缩边界。
    /// 同一路径已有待发记录且它是压缩登记时，压缩位保留（没投递就又被
    /// 登记，不丢唤醒意图）；其余字段照常被新登记覆盖。
    pub(crate) fn enqueue_hook(&self, rec: &PendingRecord, compact: bool) -> Result<PathBuf> {
        let mut rec = rec.clone();
        rec.compact = compact
            || std::fs::read(self.pending_dir().join(record_name(&rec.transcript_path)))
                .ok()
                .and_then(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
                .is_some_and(|old| old.compact);
        self.enqueue(&rec)
    }

    /// 待发记录：没试过的在前、放弃过的在后（从 failed/ 挪回来的算没试过
    /// 的），各组内按（登记时刻, 文件名）从旧到新；读不出或不合法的挪进
    /// failed/，不堵队首。
    pub(crate) fn pending(&self) -> Result<Vec<(PathBuf, PendingRecord)>> {
        Ok(self.list_pending()?.0)
    }

    /// [`Self::pending`]，另带回列举时挪进 failed/ 的条数（投递摘要要把它
    /// 算进失败数）。
    pub(crate) fn list_pending(&self) -> Result<(Vec<(PathBuf, PendingRecord)>, usize)> {
        let dir = self.pending_dir();
        let mut out: Vec<(bool, String, String, PathBuf, PendingRecord)> = Vec::new();
        let mut quarantined = 0usize;
        let entries = match fs::read_dir(&dir) {
            Ok(it) => it,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok((out.into_iter().map(|(_, _, _, p, r)| (p, r)).collect(), 0));
            }
            Err(e) => return Err(e).with_context(|| format!("读目录 {} 失败", dir.display())),
        };
        for entry in entries {
            let path = entry?.path();
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if !name.ends_with(".json") || !path.is_file() {
                continue; // 写了一半的临时文件与别的东西不碰
            }
            match fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
            {
                Some(rec) => {
                    let rec = rec.revived();
                    out.push((rec.given_up, rec.enqueued_at.clone(), name, path, rec));
                }
                // 列举与读之间被删了（另一进程刚处理完）
                None if !path.exists() => continue,
                None => {
                    tracing::warn!(path = %path.display(), "session flush：待发记录读不出，挪进 failed");
                    self.quarantine_unreadable(&path, "unreadable_record", &now_rfc3339())?;
                    quarantined += 1;
                }
            }
        }
        out.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));
        Ok((
            out.into_iter()
                .map(|(_, _, _, path, rec)| (path, rec))
                .collect(),
            quarantined,
        ))
    }

    /// 列举时读不出成记录的文件：failed/ 里还没有同名文件才写一份占位
    /// （只留文件名与原因，不抄内容），然后把它从待发里拿掉。failed/ 里已
    /// 有同名的不覆盖——用户要留原记录得用 cp 从 failed/ 复制回来，mv 的话
    /// 原件已经不在，这里会补一份占位。
    pub(crate) fn quarantine_unreadable(&self, src: &Path, reason: &str, now: &str) -> Result<()> {
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dst = self.failed_dir().join(&name);
        if !dst.exists() {
            let body = serde_json::to_vec_pretty(&serde_json::json!({
                "failed_file": name,
                "failed_reason": reason,
                "failed_at": now,
            }))
            .context("序列化失败记录失败")?;
            private_dir(&self.failed_dir())
                .with_context(|| format!("创建目录 {} 失败", self.failed_dir().display()))?;
            write_atomic(&dst, &body)?;
        }
        remove_if_there(src)
    }

    /// 认领一条待发记录：改名挪进 claim/（原子）。认领之后 hook 再登记同一
    /// 个会话文件，写出的是一条新的待发记录，与本条互不相干——投递结束只
    /// 动自己认领的这份。记录已经不在了（比如封顶时被丢掉）返回 None。
    pub(crate) fn claim(&self, path: &Path) -> Result<Option<PathBuf>> {
        let dir = self.claim_dir();
        private_dir(&dir).with_context(|| format!("创建目录 {} 失败", dir.display()))?;
        // 投递结束只动自己认领的这份
        let dst = dir.join(path.file_name().unwrap_or_default());
        match fs::rename(path, &dst) {
            Ok(()) => Ok(Some(dst)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("认领 {} 失败", path.display())),
        }
    }

    /// 读认领件（认领之后只有投递进程能动它）；从 failed/ 挪回来的记录
    /// 读出来时清掉上一轮的账。
    fn read_claimed(&self, claimed: &Path) -> Result<PendingRecord> {
        let body = fs::read(claimed).with_context(|| format!("读 {} 失败", claimed.display()))?;
        serde_json::from_slice(&body)
            .map(PendingRecord::revived)
            .with_context(|| format!("解析 {} 失败", claimed.display()))
    }

    /// 放回待发，内容换成 `rec`；盘上已有同一个会话文件的新登记时留新的
    /// （认领件删掉）——两者只是指针，新登记的不欠旧记录的账。
    pub(crate) fn unclaim(&self, claimed: &Path, rec: &PendingRecord) -> Result<()> {
        let body = serde_json::to_vec_pretty(rec).context("序列化待发记录失败")?;
        write_atomic(claimed, &body)?;
        self.put_back(claimed)
    }

    /// 把认领件挪回 pending/：盘上已有同一个会话文件的新登记时留新的。
    fn put_back(&self, claimed: &Path) -> Result<()> {
        let dst = self
            .pending_dir()
            .join(claimed.file_name().unwrap_or_default());
        if dst.exists() {
            fs::remove_file(claimed).with_context(|| format!("删 {} 失败", claimed.display()))?;
        } else {
            let dir = self.pending_dir();
            private_dir(&dir).with_context(|| format!("创建目录 {} 失败", dir.display()))?;
            fs::rename(claimed, &dst).with_context(|| format!("放回 {} 失败", dst.display()))?;
        }
        Ok(())
    }

    /// 记录送达后清掉它在 failed/ 里的副本（上一次登记失败留下的）。
    fn forget_failure(&self, claimed: &Path) -> Result<()> {
        remove_if_there(
            &self
                .failed_dir()
                .join(claimed.file_name().unwrap_or_default()),
        )
    }

    /// 投递开始时把上一回崩溃留下的认领放回待发（同键幂等，重送无害）。
    pub(crate) fn sweep_claims(&self) -> Result<()> {
        let dir = self.claim_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(it) => it,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("读目录 {} 失败", dir.display())),
        };
        for entry in entries {
            let path = entry?.path();
            if path.is_file() {
                self.put_back(&path)?;
            }
        }
        Ok(())
    }

    /// 永久失败：以快照为准给记录附上原因与时刻，挪进 failed/（文件名
    /// 不变），删掉认领件。
    pub(crate) fn quarantine(
        &self,
        claimed: &Path,
        rec: &PendingRecord,
        reason: &str,
        now: &str,
    ) -> Result<PathBuf> {
        let mut rec = rec.clone();
        rec.failed_reason = Some(reason.to_string());
        rec.failed_at = Some(now.to_string());
        let body = serde_json::to_vec_pretty(&rec).context("序列化待发记录失败")?;
        private_dir(&self.failed_dir())
            .with_context(|| format!("创建目录 {} 失败", self.failed_dir().display()))?;
        let name = claimed.file_name().unwrap_or_default();
        let dst = write_atomic(&self.failed_dir().join(name), &body)?;
        fs::remove_file(claimed).with_context(|| format!("删 {} 失败", claimed.display()))?;
        Ok(dst)
    }

    /// 超过封顶条数时丢登记时刻最旧的（不管放弃过没有——投递次序把放弃
    /// 过的排在后面，封顶不按那个次序丢），返回丢弃条数。
    pub(crate) fn trim_oldest(&self, max: usize) -> Result<usize> {
        let mut all = self.pending()?;
        all.sort_by(|a, b| {
            a.1.enqueued_at
                .cmp(&b.1.enqueued_at)
                .then_with(|| a.0.cmp(&b.0))
        });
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

    /// （待发数, failed/ 里的记录数, 最旧一条的登记时刻）。只读：读不出的
    /// 记录照样算在待发里、不挪动——挪是投递进程的事，看状态与 doctor
    /// 不动状态。claim/ 里的认领件还没送出去，也算在待发里。
    pub(crate) fn counts(&self) -> Result<(usize, usize, Option<String>)> {
        let oldest = [&self.pending_dir(), &self.claim_dir()]
            .into_iter()
            .flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json") && e.path().is_file())
            .filter_map(|e| fs::read(e.path()).ok())
            .filter_map(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
            .map(|r| r.enqueued_at)
            .min();
        Ok((
            json_file_count(&self.pending_dir(), "")? + json_file_count(&self.claim_dir(), "")?,
            json_file_count(&self.failed_dir(), "")?,
            oldest,
        ))
    }

    /// 队列里没有待发记录、没有在途的认领、旧版待发目录也没有待转送的
    /// 文件。只数文件名、不读内容——它跑在 hook 路径上；读不出来报错。
    pub(crate) fn is_idle(&self) -> Result<bool> {
        Ok(json_file_count(&self.pending_dir(), "")? == 0
            && json_file_count(&self.claim_dir(), "")? == 0
            && json_file_count(&self.legacy_outbox(), "session-end-")? == 0)
    }

    /// 待发目录里的记录数（只数文件名；读不出来算 0——给摘要收尾用）。
    fn pending_len(&self) -> usize {
        json_file_count(&self.pending_dir(), "").unwrap_or(0)
    }

    /// 投递进程的排他锁：拿不到（另一实例在跑）返回 None；进程退出或崩溃
    /// 时由操作系统释放，不需要陈旧锁判定。
    pub(crate) fn lock(&self) -> Result<Option<fs::File>> {
        use fs4::FileExt;
        private_dir(&self.root)
            .with_context(|| format!("创建目录 {} 失败", self.root.display()))?;
        let mut opts = OpenOptions::new();
        opts.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let f = opts
            .open(self.root.join(".lock"))
            .context("打开 spool/.lock 失败")?;
        match f.try_lock_exclusive() {
            Ok(()) => Ok(Some(f)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e).context("取 spool/.lock 排他锁失败"),
        }
    }
}

/// hook 的 stdin → 待发记录；记录文件不存在、stdin 不是 JSON 或没带
/// `transcript_path` 时返回 None（没东西可送，不登记也不报错）。`project`
/// 取 stdin 里 `cwd` 的目录名（跟着 Claude 当前目录走），`session_id` 缺失取文件名。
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
        given_up: false,
        confirmed_giveups: 0,
        failed_reason: None,
        failed_at: None,
        compact: false,
    })
}

/// 一次投递的失败，三档：瞬时（退避重试，放弃过的记录每回只试一次）；
/// 鉴权（401 / 403——整轮立即收手、记录留队，令牌修好后下次触发就送）；
/// 永久（挪进 failed/）。字符串是给人看的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    Transient(String),
    Auth(String),
    Permanent(String),
}

pub(crate) fn classify_status(status: reqwest::StatusCode) -> Failure {
    use reqwest::StatusCode;
    match status {
        s if s.is_server_error()
            || matches!(
                s,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
            ) =>
        {
            Failure::Transient(s.to_string())
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Failure::Auth(format!("http {}", status.as_u16()))
        }
        s => Failure::Permanent(format!("http {}", s.as_u16())),
    }
}

/// 瞬时失败的退避：2 秒起逐轮翻倍、封顶 60 秒，八轮后放弃（下次触发再来）。
#[derive(Debug, Default)]
pub(crate) struct Backoff {
    round: u32,
}

impl Backoff {
    /// 下一轮要等多久；放弃返回 None。
    pub(crate) fn next_wait(&mut self) -> Option<Duration> {
        if self.round >= 8 {
            return None;
        }
        self.round += 1;
        Some(Duration::from_secs(2u64.pow(self.round)).min(Duration::from_secs(60)))
    }

    pub(crate) fn reset(&mut self) {
        self.round = 0;
    }
}

/// 文件还在变时最多读这么多次（每次读完等一拍再看文件变没变）。
pub(crate) const SETTLE_ATTEMPTS: usize = 5;

/// 会话记录是异步写的，hook 触发时最后几行可能还没落盘：读前读后各取一次
/// `(大小, mtime)`，不一致就调一次 `between`（第几次尝试）再重读；试满仍
/// 不稳定就按最后一次读到的内容返回。`between` 生产里等一拍，测试里改文件。
pub(crate) fn read_stable(path: &Path, between: &mut dyn FnMut(usize)) -> io::Result<String> {
    for attempt in 1..=SETTLE_ATTEMPTS {
        let before = stamp(path)?;
        let text = fs::read_to_string(path)?;
        if attempt == SETTLE_ATTEMPTS {
            return Ok(text); // 最后一次读完就返回，不再等
        }
        between(attempt);
        if stamp(path)? == before {
            return Ok(text);
        }
    }
    unreachable!()
}

fn stamp(path: &Path) -> io::Result<(u64, Option<std::time::SystemTime>)> {
    let md = fs::metadata(path)?;
    Ok((md.len(), md.modified().ok()))
}

/// 文件还在变时，两次尝试之间等这么久（合计约 2 秒）。
pub(crate) const SETTLE_WAIT: Duration = Duration::from_millis(500);

/// [`read_stable`] 的生产形态：两次尝试之间等 [`SETTLE_WAIT`]。
pub(crate) fn read_settled(path: &Path) -> io::Result<String> {
    read_stable(path, &mut |_| std::thread::sleep(SETTLE_WAIT))
}

/// 传输层错误的归类：连不上、超时、请求发出后响应前连接被对端关闭（serve
/// 重启）都是重一次就好的——瞬时。只有重试也不会变的（构造失败、重定向
/// 环、响应解不开）才按永久。
pub(crate) fn classify_error(e: &reqwest::Error) -> Failure {
    if e.is_builder() || e.is_redirect() || e.is_decode() {
        Failure::Permanent(e.to_string())
    } else {
        Failure::Transient(e.to_string())
    }
}

/// 一轮投递的读数（`--drain` 摘要行的数据面）。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DrainReport {
    /// 送达并移出待发的会话数。
    pub delivered: usize,
    pub segments: usize,
    /// 挪进 failed/ 的条数（待发记录与旧版待发文件都算）。
    pub failed: usize,
    /// 转送成功的旧版待发文件数。
    pub legacy: usize,
    /// 本轮结束时仍在待发的记录数。
    pub pending: usize,
}

/// 逐段 POST /api/capture；任一段失败即返回那一段的归类（已送出的段幂等，
/// 重送无害）。`compact` = 压缩边界的采集：每段带加法键 `compact: true`
/// （服务端落库后唤醒 dream）；false 时请求体与从前逐字节相同。
async fn post_segments(
    http: &reqwest::Client,
    base: &reqwest::Url,
    segs: &[IngestSegment],
    compact: bool,
) -> std::result::Result<usize, Failure> {
    let machine = machine_name();
    let url = base
        .join("/api/capture")
        .map_err(|e| Failure::Permanent(e.to_string()))?;
    for seg in segs {
        let mut body = segment_body(&machine, seg);
        if compact {
            body["payload"]["compact"] = serde_json::Value::Bool(true);
        }
        let sent = http.post(url.clone()).json(&body).send().await;
        match sent {
            Ok(resp) if !resp.status().is_success() => return Err(classify_status(resp.status())),
            Ok(_) => {}
            Err(e) => return Err(classify_error(&e)),
        }
    }
    Ok(segs.len())
}

/// 一次 `--drain` 里不变的东西：队列、HTTP 客户端、服务端地址、图片描述栈。
struct Ctx<'a> {
    spool: &'a Spool,
    http: &'a reqwest::Client,
    base: &'a reqwest::Url,
    vision: Option<&'a VisionStack>,
    /// 图片描述这一步的总时限。
    vision_budget: Duration,
}

/// 一条待发记录 → （段, 是否有图片没描述成）：读会话文件、解析、图片描述。
/// 会话键取文件名去扩展名，与 `session ingest` 同键（两条路径写同一批行）；
/// 出错只会是永久的（源文件不在、读不出来），Err 是原因。
async fn prepare(
    ctx: &Ctx<'_>,
    rec: &PendingRecord,
) -> std::result::Result<(Vec<IngestSegment>, bool), String> {
    let Ctx {
        vision,
        vision_budget,
        ..
    } = ctx;
    if !rec.transcript_path.is_file() {
        return Err("source_missing".into());
    }
    let path = &rec.transcript_path;
    let text = read_settled(path).map_err(|e| format!("read: {e}"))?;
    let session_key = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rec.session_id.clone());
    let ad = ClaudeCodeAdapter;
    let mut raw = ad.parse_text(&text, &session_key, &rec.project);
    let images = raw.images.len();
    let mut undescribed = false;
    // 图片描述与 session ingest 同一步（配了 [llm.vision] 才做）：三个采集面
    // 写同一批行，内容不一致会被判成改写、连带软失效派生出来的记忆
    if let Some(v) = vision {
        // 投递进程攥着排他锁：图片模型卡住不能让它无限期等下去。到点就
        // 带着还没描述的占位行照常上送（描述过的保留，缓存也留着）
        let (ok, fail) = match tokio::time::timeout(
            *vision_budget,
            v.describe_session_images(std::slice::from_mut(&mut raw)),
        )
        .await
        {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(session = %session_key, "session flush：图片描述超过时限，没描述的图片留着占位");
                (0, 0)
            }
        };
        // 超时时内层的结果拿不回来（按 0 计）：没处理的张数自然对不上
        undescribed = fail > 0 || ok + fail < images;
        tracing::debug!(ok, fail, "session flush：图片描述");
    }
    let (segs, st) = segments_of(&ad, vec![raw]);
    tracing::debug!(
        session = %session_key,
        segments = st.segments,
        redacted = %st.redacted.len(),
        "session flush：解析完成"
    );
    Ok((segs, undescribed))
}

/// 旧版待发目录这一回转送到哪一步。
#[derive(Debug, PartialEq, Eq)]
enum Relay {
    /// 逐个走完了。
    Done,
    /// 鉴权失败：令牌不对，后面的待发队列也不必试。
    AuthStop,
}

/// 转送旧版 hook 留在 `~/.lingtai/outbox/` 的整文件载荷（走同一条管线）：
/// 按文件名逐个，每个文件这一回只试一次、不退避（旧脚本就是对 outbox 逐
/// 个 curl 一遍）；永久失败挪进 failed/，瞬时失败留原处，互不阻挡。
async fn relay_legacy(ctx: &Ctx<'_>) -> Result<(Relay, usize, usize)> {
    let Ctx {
        spool, http, base, ..
    } = ctx;
    let dir = spool.legacy_outbox();
    let entries = match fs::read_dir(&dir) {
        Ok(it) => it,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Relay::Done, 0, 0)),
        Err(e) => return Err(e).with_context(|| format!("读目录 {} 失败", dir.display())),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("session-end-"))
                && p.extension().is_some_and(|x| x == "json")
                && p.is_file()
        })
        .collect();
    files.sort();
    let (mut ok, mut failed) = (0usize, 0usize);
    for path in files {
        match deliver_legacy(http, base, &path).await {
            // 列举之后文件已经不在（迁移重叠期的旧脚本、或用户刚处理掉）
            Ok(None) => {}
            Ok(Some(())) => {
                remove_if_there(&path)?;
                ok += 1;
            }
            Err(Failure::Auth(reason)) => {
                tracing::warn!(file = %path.display(), reason = %reason, "session flush：旧版待发文件鉴权失败，整回收手，文件留着");
                return Ok((Relay::AuthStop, ok, failed));
            }
            Err(Failure::Permanent(reason)) => {
                tracing::warn!(file = %path.display(), reason = %reason, "session flush：旧版待发文件永久失败，挪进 failed");
                quarantine_legacy(spool, &path, &reason)?;
                failed += 1;
            }
            Err(Failure::Transient(reason)) => {
                tracing::warn!(file = %path.display(), reason = %reason, "session flush：旧版待发文件瞬时失败，留着等下次触发");
            }
        }
    }
    Ok((Relay::Done, ok, failed))
}

/// Ok(None) = 文件已经不在，跳过。
async fn deliver_legacy(
    http: &reqwest::Client,
    base: &reqwest::Url,
    path: &Path,
) -> std::result::Result<Option<()>, Failure> {
    let body = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Failure::Permanent(format!("read: {e}"))),
    };
    let mut v: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| Failure::Permanent(format!("json: {e}")))?;
    let p = v
        .get_mut("payload")
        .ok_or_else(|| Failure::Permanent("no_payload".into()))?;
    // content 被解析成段后不再需要——它就是会话原文，failed/ 里不留原文
    let content = p
        .get("content")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Failure::Permanent("no_content".into()))?
        .to_string();
    let project = p
        .get("project")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string();
    // 旧脚本取不到会话 id 时写的是 "unknown"：各文件共用一个键会互相覆盖，
    // 转送时改用文件名当键
    let session_id = match p
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty() && *s != "unknown")
    {
        Some(s) => s.to_string(),
        None => format!(
            "legacy-{}",
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
                .trim_start_matches("session-end-")
        ),
    };
    let ad = ClaudeCodeAdapter;
    let (segs, _) = segments_of(&ad, vec![ad.parse_text(&content, &session_id, &project)]);
    // 没有可送的段（载荷里没有能解析的行——比如从 failed/ 挪回 outbox/ 的，
    // 原文已经换成占位）：什么都没送出去，不能算转送成功把文件删掉
    if segs.is_empty() {
        return Err(Failure::Permanent("no_segments".into()));
    }
    post_segments(http, base, &segs, false)
        .await
        .map(|_| Some(()))
}

/// 删文件；已经不在不算错（列举之后被别的进程或用户删了）。
fn remove_if_there(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("删 {} 失败", path.display())),
    }
}

/// 旧版待发文件挪进 failed/：载荷保留、`content`（会话原文）换成占位，补上
/// 原因与时刻。读不出或不是对象的（旧脚本没装 jq 时写出的空文件之类）只留
/// 文件名与原因——一个坏文件不能让整轮转送报错退出。
fn quarantine_legacy(spool: &Spool, src: &Path, reason: &str) -> Result<()> {
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut v = match fs::read(src)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    {
        Some(v @ serde_json::Value::Object(_)) => v,
        _ => serde_json::json!({ "failed_file": name }),
    };
    if let Some(p) = v
        .get_mut("payload")
        .and_then(serde_json::Value::as_object_mut)
    {
        p.insert(
            "content".into(),
            serde_json::Value::String("<omitted>".into()),
        );
    }
    v["failed_reason"] = serde_json::Value::String(reason.to_string());
    v["failed_at"] = serde_json::Value::String(now_rfc3339());
    let body = serde_json::to_vec_pretty(&v).context("序列化失败记录失败")?;
    private_dir(&spool.failed_dir())
        .with_context(|| format!("创建目录 {} 失败", spool.failed_dir().display()))?;
    write_atomic(&spool.failed_dir().join(&name), &body)?;
    remove_if_there(src)
}

/// 一条记录处理完之后的着落。
#[derive(Debug, PartialEq, Eq)]
enum Disposition {
    /// 送达（段数），认领件已删。
    Delivered(usize),
    /// 永久失败，挪进了 failed/。
    Failed,
    /// 瞬时失败放弃：认领件先留在投递进程手里，等这一回投递里有没有别的
    /// 记录送达再定计不计次。`cut` = 前一条已放弃、这条紧接着也失败（服务
    /// 端整体不可用）：只标放弃过、不计次，这一轮到此收手。
    GivenUp {
        claimed: PathBuf,
        /// 最后一次瞬时失败的原因（挪进 failed/ 时写进原因里）。
        reason: String,
        cut: bool,
    },
    /// 鉴权失败：记录已放回待发，整轮收手。
    AuthStop,
}

/// 处理一条已认领的记录（`claimed` = claim/ 里的路径，结束时只动它）：
/// 送达或永久失败之前在同一条上按退避重试；`round_cut` = 这一轮前面已有
/// 记录放弃，这条不再退避。放弃过的记录每回只试一次。
async fn handle(
    ctx: &Ctx<'_>,
    claimed: &Path,
    rec: &PendingRecord,
    backoff: &mut Backoff,
    round_cut: bool,
    pause: &mut dyn FnMut(Duration),
) -> Result<Disposition> {
    // 解析这一回只做一次：退避重试的是上送，不是解析（图片描述有总时限，
    // 每次重试都重做的话一条记录最长等九个时限）。解析出错只会是永久的
    let (segs, undescribed) = match prepare(ctx, rec).await {
        Ok(x) => x,
        Err(reason) => {
            tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：永久失败，挪进 failed");
            ctx.spool
                .quarantine(claimed, rec, &reason, &now_rfc3339())?;
            backoff.reset();
            return Ok(Disposition::Failed);
        }
    };
    // 压缩边界的登记若有图片没描述成就不投递：占位行换成描述会改变同一段
    // 内容，会话结束那次会被判成改写、连带软失效。宁可这次不采（会话结束
    // 照常）。着落与空会话相同——没发过请求，不计送达。
    if rec.compact && undescribed {
        tracing::warn!(session = %rec.session_id, "session flush：压缩边界的登记有图片没描述成，这次不投递（会话结束时照常采集）");
        fs::remove_file(claimed).with_context(|| format!("删 {} 失败", claimed.display()))?;
        if let Err(e) = ctx.spool.forget_failure(claimed) {
            tracing::warn!(error = %e, "session flush：清 failed/ 里的旧副本失败");
        }
        backoff.reset();
        return Ok(Disposition::Delivered(0));
    }
    loop {
        match post_segments(ctx.http, ctx.base, &segs, rec.compact).await {
            Ok(segments) => {
                fs::remove_file(claimed)
                    .with_context(|| format!("删 {} 失败", claimed.display()))?;
                // 这条记录上一次登记失败时留在 failed/ 的副本一并清掉：同
                // 一个会话文件已经送出去了，失败提示不该再报
                if let Err(e) = ctx.spool.forget_failure(claimed) {
                    tracing::warn!(error = %e, "session flush：清 failed/ 里的旧副本失败");
                }
                backoff.reset();
                return Ok(Disposition::Delivered(segments));
            }
            Err(Failure::Auth(reason)) => {
                tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：鉴权失败，整轮收手，记录留队（令牌修好后下次触发再送）");
                ctx.spool.put_back(claimed)?;
                return Ok(Disposition::AuthStop);
            }
            Err(Failure::Permanent(reason)) => {
                tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：永久失败，挪进 failed");
                ctx.spool
                    .quarantine(claimed, rec, &reason, &now_rfc3339())?;
                backoff.reset();
                return Ok(Disposition::Failed);
            }
            Err(Failure::Transient(reason)) => {
                if round_cut {
                    tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：前一条已瞬时放弃，这一条也瞬时失败，服务端整体不可用，本轮收手");
                    return Ok(Disposition::GivenUp {
                        claimed: claimed.to_path_buf(),
                        reason,
                        cut: true,
                    });
                }
                match backoff.next_wait() {
                    Some(d) if !rec.given_up => pause(d),
                    _ => {
                        tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：瞬时失败，放弃这一回，记录留队，后面的各只试一次");
                        backoff.reset();
                        return Ok(Disposition::GivenUp {
                            claimed: claimed.to_path_buf(),
                            reason,
                            cut: false,
                        });
                    }
                }
            }
        }
    }
}

/// 一次 `--drain` 最多续这么多轮（每轮处理开轮时的快照）——防御性上限，
/// 正常情况两三轮内队列就空了。
const MAX_ROUNDS: usize = 64;

/// 被证实的放弃记满这么多次挪进 failed/。
const MAX_GIVEUPS: u32 = 5;

/// 被证实的放弃（同一回投递里有别的记录送达）记一次；记满 MAX_GIVEUPS
/// 挪进 failed/（原因带上最后一次失败的原因——后台进程的日志不进任何
/// 地方），否则标上「放弃过」放回待发。返回是否挪进了 failed/。
fn confirm_given_up(
    ctx: &Ctx<'_>,
    claimed: PathBuf,
    mut rec: PendingRecord,
    last: &str,
    now: &str,
) -> Result<bool> {
    rec.given_up = true;
    rec.confirmed_giveups += 1;
    if rec.confirmed_giveups >= MAX_GIVEUPS {
        let reason = format!("transient_exhausted: {last}");
        tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：别的记录送得出去、就它连续五次送不出去，挪进 failed");
        ctx.spool.quarantine(&claimed, &rec, &reason, now)?;
        return Ok(true);
    }
    ctx.spool.unclaim(&claimed, &rec)?;
    Ok(false)
}

/// 取锁失败后每次重试前等的时间（共约 155 毫秒）。
const LOCK_RETRY_WAITS: [Duration; 6] = [
    Duration::from_millis(5),
    Duration::from_millis(10),
    Duration::from_millis(20),
    Duration::from_millis(40),
    Duration::from_millis(40),
    Duration::from_millis(40),
];

/// 取锁失败先按 [`LOCK_RETRY_WAITS`] 短暂重试，再认定「另一实例在跑」：
/// 刚释放的排他锁在系统里未必立刻清干净——macOS 上关掉上一个句柄后马上
/// 再取，约一成次数报「已被占用」，百微秒内恢复。
fn lock_with_retry(spool: &Spool) -> Result<Option<fs::File>> {
    for wait in std::iter::once(Duration::ZERO).chain(LOCK_RETRY_WAITS) {
        std::thread::sleep(wait);
        if let held @ Some(_) = spool.lock()? {
            return Ok(held);
        }
    }
    Ok(None)
}

/// 前台投递：取锁 → 转送旧版待发目录 → 一轮一轮处理待发记录（旧的先
/// 落库、新的后落库）。返回 None = 另一实例在跑。`pause` 生产传 sleep，
/// 测试传记录器。
pub(crate) async fn drain(
    spool: &Spool,
    base: &reqwest::Url,
    auth: Option<&str>,
    vision: Option<&VisionStack>,
    pause: &mut dyn FnMut(Duration),
) -> Result<Option<DrainReport>> {
    drain_with(spool, base, auth, vision, VISION_BUDGET, pause).await
}

/// 投递里图片描述这一步的总时限（每张图另受 LLM 客户端 60 秒超时约束）。
const VISION_BUDGET: Duration = Duration::from_secs(120);

/// [`drain`] 的本体，`vision_budget` 是图片描述那一步的总时限（生产取
/// [`VISION_BUDGET`]，测试取短的）。
async fn drain_with(
    spool: &Spool,
    base: &reqwest::Url,
    auth: Option<&str>,
    vision: Option<&VisionStack>,
    vision_budget: Duration,
    pause: &mut dyn FnMut(Duration),
) -> Result<Option<DrainReport>> {
    let Some(_guard) = lock_with_retry(spool)? else {
        return Ok(None);
    };
    // 上一回崩溃留下的认领放回待发
    spool.sweep_claims()?;
    let http = capture_client(auth)?;
    let ctx = Ctx {
        spool,
        http: &http,
        base,
        vision,
        vision_budget,
    };
    // 旧版待发目录先转送（同旧脚本次序：旧快照先落库）；令牌不对时待发
    // 队列也不必试。它是过渡路径：转送本身出任何错（目录读不出来之类）
    // 只告警，不挡待发记录
    let (relay, relayed, relay_failed) = match relay_legacy(&ctx).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "session flush：旧版待发目录转送出错，接着处理待发队列");
            (Relay::Done, 0, 0)
        }
    };
    let mut rep = DrainReport {
        legacy: relayed,
        failed: relay_failed,
        ..DrainReport::default()
    };
    if relay == Relay::AuthStop {
        rep.pending = spool.pending_len();
        return Ok(Some(rep));
    }
    let mut backoff = Backoff::default();
    // 这一回放弃的记录（认领件先留在手里）：整回结束时有记录送达过才算
    // 「被证实的放弃」——送达可能发生在放弃之前，也可能在之后
    let mut given_up: Vec<(PathBuf, PendingRecord, String)> = Vec::new();
    // 被截断的那一条（前一条已放弃、它紧接着也失败 = 服务端整体不可用）：
    // 只标「放弃过」，不计次——它失败说明不了它自己有问题
    let mut cut_off: Option<(PathBuf, PendingRecord)> = None;
    'run: for _ in 0..MAX_ROUNDS {
        // 每轮按开轮时的快照逐条（放弃过的记录这一回不再排队）；跑完一轮
        // 队列里还有（投递期间新登记的）且没被截断，就再来一轮
        let (queue, quarantined) = spool.list_pending()?;
        rep.failed += quarantined;
        let mut round_cut = false;
        for (path, _) in queue {
            let Some(claimed) = spool.claim(&path)? else {
                continue;
            };
            // 认领到的可能是列举之后 hook 重新登记的那一份（队列前面有记录
            // 在退避时，这个窗口是分钟级）：以认领到的为准——新登记的不欠
            // 旧记录的账
            let rec = match spool.read_claimed(&claimed) {
                Ok(rec) => rec,
                Err(e) => {
                    tracing::warn!(path = %claimed.display(), error = %e, "session flush：认领的记录读不出，挪进 failed");
                    spool.quarantine_unreadable(&claimed, "unreadable_record", &now_rfc3339())?;
                    rep.failed += 1;
                    continue;
                }
            };
            match handle(&ctx, &claimed, &rec, &mut backoff, round_cut, pause).await? {
                Disposition::Delivered(n) => {
                    // 没有可送的段 = 没东西可送（空会话）：移出待发，但不算
                    // 送达——它没发过一个请求，证明不了服务端是好的
                    if n > 0 {
                        rep.delivered += 1;
                    }
                    rep.segments += n;
                }
                Disposition::Failed => rep.failed += 1,
                Disposition::GivenUp {
                    claimed,
                    cut,
                    reason,
                } => {
                    round_cut = true;
                    if cut {
                        cut_off = Some((claimed, rec));
                        break 'run;
                    }
                    given_up.push((claimed, rec, reason));
                }
                Disposition::AuthStop => break 'run,
            }
        }
        if round_cut {
            break 'run;
        }
        let (left, quarantined) = spool.list_pending()?;
        rep.failed += quarantined;
        if left.is_empty() {
            break 'run;
        }
    }
    // 有记录送达（待发记录或旧版 outbox 的文件）= 服务端是好的，放弃的各
    // 记一次；一条都没送达（服务端没起来）就不计，只标上「放弃过」放回——
    // 服务端没起来不该把会话记成死信
    for (claimed, mut rec, last) in given_up {
        if rep.delivered > 0 || rep.legacy > 0 {
            rep.failed += confirm_given_up(&ctx, claimed, rec, &last, &now_rfc3339())? as usize;
        } else {
            rec.given_up = true;
            ctx.spool.unclaim(&claimed, &rec)?;
        }
    }
    if let Some((claimed, mut rec)) = cut_off {
        rec.given_up = true;
        ctx.spool.unclaim(&claimed, &rec)?;
    }
    rep.pending = spool.pending_len();
    Ok(Some(rep))
}

/// 待发记录封顶条数（超限丢最旧并告警；记录只是指针，通常到不了）。
pub(crate) const MAX_PENDING: usize = 1000;

/// `lingtai session flush` 的旗标。
pub(crate) struct FlushArgs {
    pub enqueue: bool,
    pub spawn: bool,
    pub drain: bool,
    pub status: bool,
    /// 登记来自压缩边界（hook 路径专用）。
    pub compact: bool,
    pub config: Option<PathBuf>,
}

/// 待发队列目录：`~/.lingtai/spool/`。
pub(crate) fn spool_dir(home: &Path) -> PathBuf {
    home.join(".lingtai").join("spool")
}

/// 命令入口。`--enqueue` 是 hook 路径：只做「读 stdin + 写一个小文件 + 起
/// 后台进程」，不读会话文件、不碰网络；其余三个形态都在前台。`--drain` 读
/// 客户端配置（`[llm.vision]` 决定做不做图片描述，与 `session ingest` 同一份）。
pub fn execute(a: FlushArgs) -> Result<()> {
    let home = dirs::home_dir().context("无法确定家目录（HOME）")?;
    let spool = Spool::new(spool_dir(&home));
    let exe = || std::env::current_exe().context("取当前可执行文件路径失败");
    if a.enqueue {
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .context("读取 hook 输入失败")?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let registered = match record_from_hook_input(&input, &cwd, &now_rfc3339()) {
            Some(rec) => {
                spool.enqueue_hook(&rec, a.compact)?;
                // 只有真超限了才读记录排序（hook 路径上不多读 1000 个文件）
                match json_file_count(&spool.pending_dir(), "") {
                    Ok(n) if n > MAX_PENDING => {
                        if let Err(e) = spool.trim_oldest(MAX_PENDING) {
                            tracing::warn!(error = %e, "session flush：待发队列封顶检查失败");
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "session flush：数待发记录失败，封顶检查跳过")
                    }
                }
                true
            }
            None => false,
        };
        // 唤起失败不影响登记：记录已在盘上，下次会话开始或结束再来。没登记
        // 到记录、队列也空（会话结束的大多数时候）就不起进程。
        if (registered || !looks_idle(&spool))
            && let Err(e) = exe().and_then(|exe| spawn_drainer(&exe, None))
        {
            tracing::warn!(error = %e, "session flush：唤起后台投递失败");
        }
        return Ok(());
    }
    if a.spawn {
        if looks_idle(&spool) {
            return Ok(());
        }
        return spawn_drainer(&exe()?, a.config.as_deref());
    }
    if a.status {
        return print_status(&spool);
    }
    if a.drain {
        let client = resolve_client(a.config.as_deref())?;
        let base = reqwest::Url::parse(&client.server_url)
            .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
        let auth = client.effective_auth_token().map(str::to_string);
        let vision = resolve_vision(a.config.as_deref())?;
        let stack = vision.as_ref().and_then(|cfg| {
            VisionStack::new(&VisionCtx {
                cfg,
                cache_dir: None,
                raw_dir: None,
            })
        });
        let rt = tokio::runtime::Runtime::new()?;
        let Some(rep) = rt.block_on(drain(
            &spool,
            &base,
            auth.as_deref(),
            stack.as_ref(),
            &mut std::thread::sleep,
        ))?
        else {
            println!("{}", ct("flush.busy"));
            return Ok(());
        };
        println!(
            "{}",
            ctf(
                "flush.summary",
                &[
                    ("delivered", &rep.delivered.to_string()),
                    ("segments", &rep.segments.to_string()),
                    ("failed", &rep.failed.to_string()),
                    ("legacy", &rep.legacy.to_string()),
                    ("pending", &rep.pending.to_string()),
                ],
            )
        );
        return Ok(());
    }
    print_status(&spool)
}

/// 看状态：待发数、失败数、最旧一条的登记时刻（不带开关时也是它）。
fn print_status(spool: &Spool) -> Result<()> {
    let (pending, failed, oldest) = spool.counts()?;
    println!(
        "{}",
        ctf(
            "flush.status",
            &[
                ("pending", &pending.to_string()),
                ("failed", &failed.to_string()),
                ("oldest", oldest.as_deref().unwrap_or("-")),
            ],
        )
    );
    Ok(())
}

/// 把命令设成「脱离」形态：自成进程组、stdio 全接空、不等待——hook 进程
/// 退出、被取消或被按进程组杀都碰不到它，它也不持有 hook 的管道（不重定向
/// stdio 的话 hook 要等后台程序结束）。
pub(crate) fn detach(cmd: &mut std::process::Command) {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
}

/// 后台投递进程的命令行（同一个可执行文件的 `session flush --drain`，脱离
/// 形态）；`config` 原样带给它，不带的话 `--spawn --config` 就是静默无效。
pub(crate) fn drainer_command(exe: &Path, config: Option<&Path>) -> std::process::Command {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["session", "flush", "--drain"]);
    if let Some(c) = config {
        cmd.arg("--config").arg(c);
    }
    detach(&mut cmd);
    cmd
}

/// 唤起后台投递进程；它拿不到锁（已有实例）就立即退出。
pub(crate) fn spawn_drainer(exe: &Path, config: Option<&Path>) -> Result<()> {
    drainer_command(exe, config)
        .spawn()
        .context("起后台投递进程失败")?;
    Ok(())
}

/// 读不出队列算不空闲：多起一回投递进程无害，它自己会把原因报出来；当成
/// 空队列才是真丢——没有人再来投递。
fn looks_idle(spool: &Spool) -> bool {
    match spool.is_idle() {
        Ok(idle) => idle,
        Err(e) => {
            tracing::warn!(error = %e, "session flush：读待发队列失败，按不空闲处理");
            false
        }
    }
}

/// 会话待发队列有积压、失败记录或读不出来时给 doctor 的一行提示（没有
/// 则 None）——后台投递进程的输出不进任何日志，失败记录只在这里露面。
pub(crate) fn spool_note(home: &Path) -> Option<String> {
    let spool = Spool::new(spool_dir(home));
    match spool.counts() {
        Ok((0, 0, _)) => None,
        Ok((pending, failed, _)) => Some(ctf(
            "doctor.spool",
            &[
                ("pending", &pending.to_string()),
                ("failed", &failed.to_string()),
            ],
        )),
        // 队列在、却读不出来（多半是权限）：也得说一声，不能装作没有积压
        Err(e) => Some(ctf("doctor.spool_unreadable", &[("error", &e.to_string())])),
    }
}

#[cfg(test)]
#[path = "flush_tests.rs"]
mod tests;
