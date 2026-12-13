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

/// 建目录并收紧成仅本人可进（unix）：队列里的东西不给同机其他账号看。
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// 目录里指定前缀的 `.json` 文件数（目录不存在算 0；不读内容；同名目录不算）。
fn json_file_count(dir: &Path, prefix: &str) -> usize {
    fs::read_dir(dir)
        .map(|it| {
            it.flatten()
                .filter(|e| {
                    let n = e.file_name();
                    let n = n.to_string_lossy();
                    e.file_type().is_ok_and(|t| t.is_file())
                        && n.starts_with(prefix)
                        && n.ends_with(".json")
                })
                .count()
        })
        .unwrap_or(0)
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
            if !name.ends_with(".json") || !path.is_file() {
                continue; // 写了一半的临时文件与别的东西不碰
            }
            match fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
            {
                Some(rec) => out.push((rec.enqueued_at.clone(), name, path, rec)),
                // 列举与读之间被删了（另一进程刚送完）
                None if !path.exists() => continue,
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

    /// 永久失败：给记录附上原因与时刻，挪进 failed/（文件名不变）。读不出
    /// 成记录的只留文件名与原因——不知道内容是什么的东西不抄进 failed/。
    pub(crate) fn fail(&self, src: &Path, reason: &str, now: &str) -> Result<PathBuf> {
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let body = match fs::read(src)
            .ok()
            .and_then(|raw| serde_json::from_slice::<PendingRecord>(&raw).ok())
        {
            Some(mut rec) => {
                rec.failed_reason = Some(reason.to_string());
                rec.failed_at = Some(now.to_string());
                serde_json::to_vec_pretty(&rec).context("序列化待发记录失败")?
            }
            None if !src.exists() => return Ok(self.failed_dir().join(&name)),
            None => serde_json::to_vec_pretty(&serde_json::json!({
                "failed_file": name,
                "failed_reason": reason,
                "failed_at": now,
            }))
            .context("序列化失败记录失败")?,
        };
        private_dir(&self.failed_dir())
            .with_context(|| format!("创建目录 {} 失败", self.failed_dir().display()))?;
        let dst = write_atomic(&self.failed_dir().join(name), &body)?;
        fs::remove_file(src).with_context(|| format!("删 {} 失败", src.display()))?;
        Ok(dst)
    }

    /// 投递结束时删记录：盘上的还是快照这一份才删。投递期间被重新登记
    /// （同一路径、新的登记时刻）就留着——新内容不是这一轮送的，交给下一轮。
    pub(crate) fn remove_if_unchanged(&self, path: &Path, rec: &PendingRecord) -> Result<bool> {
        if !self.is_unchanged(path, rec) {
            return Ok(false);
        }
        fs::remove_file(path).with_context(|| format!("删 {} 失败", path.display()))?;
        Ok(true)
    }

    /// 同 [`Self::remove_if_unchanged`]，只是没变的那一份挪进 failed/。
    pub(crate) fn fail_if_unchanged(
        &self,
        path: &Path,
        rec: &PendingRecord,
        reason: &str,
        now: &str,
    ) -> Result<bool> {
        if !self.is_unchanged(path, rec) {
            return Ok(false);
        }
        self.fail(path, reason, now)?;
        Ok(true)
    }

    /// 盘上的记录与快照逐字段一致（文件已经不在了算不一致）。
    fn is_unchanged(&self, path: &Path, rec: &PendingRecord) -> bool {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
            .is_some_and(|now| &now == rec)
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

    /// （待发数, failed/ 里的记录数, 最旧一条的登记时刻）。只读：读不出的
    /// 记录照样算在待发里、不挪动——挪是投递进程的事，看状态与 doctor 不动状态。
    pub(crate) fn counts(&self) -> Result<(usize, usize, Option<String>)> {
        let oldest = fs::read_dir(self.pending_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
            .filter_map(|e| fs::read(e.path()).ok())
            .filter_map(|b| serde_json::from_slice::<PendingRecord>(&b).ok())
            .map(|r| r.enqueued_at)
            .min();
        Ok((
            json_file_count(&self.pending_dir(), ""),
            json_file_count(&self.failed_dir(), ""),
            oldest,
        ))
    }

    /// 队列里没有待发记录、旧版待发目录也没有待转送的文件。只数文件名、
    /// 不读内容——它跑在 hook 路径上。
    pub(crate) fn is_idle(&self) -> bool {
        json_file_count(&self.pending_dir(), "") == 0
            && json_file_count(&self.legacy_outbox(), "session-end-") == 0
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
        failed_reason: None,
        failed_at: None,
    })
}

/// 一次投递的失败，三档：瞬时（留在队首退避重试）；鉴权（401 / 403——
/// 整轮立即收手、记录留队，令牌修好后下次触发就送）；永久（挪进 failed/）。
/// 字符串是给人看的原因。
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
/// 重送无害）。
async fn post_segments(
    http: &reqwest::Client,
    base: &reqwest::Url,
    segs: &[IngestSegment],
) -> std::result::Result<usize, Failure> {
    let machine = machine_name();
    let url = base
        .join("/api/capture")
        .map_err(|e| Failure::Permanent(e.to_string()))?;
    for seg in segs {
        let body = segment_body(&machine, seg);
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
}

/// 一条待发记录 → 段 → 上送。会话键取文件名去扩展名，与 `session ingest`
/// 同键（两条路径写同一批行）；源文件不在是永久失败（没东西可送）。
async fn deliver(ctx: &Ctx<'_>, rec: &PendingRecord) -> std::result::Result<usize, Failure> {
    let Ctx {
        http, base, vision, ..
    } = ctx;
    if !rec.transcript_path.is_file() {
        return Err(Failure::Permanent("source_missing".into()));
    }
    let path = &rec.transcript_path;
    let text = read_settled(path).map_err(|e| Failure::Permanent(format!("read: {e}")))?;
    let session_key = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rec.session_id.clone());
    let ad = ClaudeCodeAdapter;
    let mut raw = ad.parse_text(&text, &session_key, &rec.project);
    // 图片描述与 session ingest 同一步（配了 [llm.vision] 才做）：三个采集面
    // 写同一批行，内容不一致会被判成改写、连带软失效派生出来的记忆
    if let Some(v) = vision {
        let (ok, fail) = v
            .describe_session_images(std::slice::from_mut(&mut raw))
            .await;
        tracing::debug!(ok, fail, "session flush：图片描述");
    }
    let (segs, st) = segments_of(&ad, vec![raw]);
    tracing::debug!(
        session = %session_key,
        segments = st.segments,
        redacted = %st.redacted.len(),
        "session flush：解析完成"
    );
    post_segments(http, base, &segs).await
}

/// 旧版 hook 留在 `~/.lingtai/outbox/` 的整文件载荷走同一条管线：送达即删；
/// 永久失败挪进 failed/（载荷里补上原因）；瞬时失败与鉴权失败停下、文件留着。
/// 返回（转送成功数, 挪进 failed 数）。
async fn relay_legacy(
    ctx: &Ctx<'_>,
    retry: bool,
    pause: &mut dyn FnMut(Duration),
) -> Result<(usize, usize)> {
    let Ctx {
        spool, http, base, ..
    } = ctx;
    // retry = 瞬时失败还退避不退避：待发队列这一轮已被瞬时失败截断时不再空等
    let mut backoff = Backoff::default();
    let dir = spool.legacy_outbox();
    let entries = match fs::read_dir(&dir) {
        Ok(it) => it,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e).with_context(|| format!("读目录 {} 失败", dir.display())),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("session-end-"))
                && p.extension().is_some_and(|x| x == "json")
        })
        .collect();
    files.sort();
    let (mut ok, mut failed) = (0usize, 0usize);
    'files: for path in files {
        backoff.reset();
        loop {
            match deliver_legacy(http, base, &path).await {
                Ok(()) => {
                    fs::remove_file(&path)
                        .with_context(|| format!("删 {} 失败", path.display()))?;
                    ok += 1;
                    break;
                }
                Err(Failure::Auth(reason)) => {
                    tracing::warn!(file = %path.display(), reason = %reason, "session flush：旧版待发文件鉴权失败，整轮收手，文件留着");
                    break 'files;
                }
                Err(Failure::Permanent(reason)) => {
                    tracing::warn!(file = %path.display(), reason = %reason, "session flush：旧版待发文件永久失败，挪进 failed");
                    quarantine_legacy(spool, &path, &reason)?;
                    failed += 1;
                    break;
                }
                Err(Failure::Transient(reason)) => {
                    let next = if retry { backoff.next_wait() } else { None };
                    match next {
                        Some(d) => pause(d),
                        None => {
                            tracing::warn!(file = %path.display(), reason = %reason, "session flush：旧版待发文件瞬时失败，本轮收手");
                            break 'files;
                        }
                    }
                }
            }
        }
    }
    Ok((ok, failed))
}

async fn deliver_legacy(
    http: &reqwest::Client,
    base: &reqwest::Url,
    path: &Path,
) -> std::result::Result<(), Failure> {
    let body = fs::read(path).map_err(|e| Failure::Permanent(format!("read: {e}")))?;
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
    post_segments(http, base, &segs).await.map(|_| ())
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
    fs::remove_file(src).with_context(|| format!("删 {} 失败", src.display()))?;
    Ok(())
}

/// 一条记录处理完之后这一轮怎么走。
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// 这一条有了着落（送达或挪进 failed），照常继续下一条。
    Settled,
    /// 瞬时失败退避八轮后放弃：记录留队，其后的记录各只试一次。
    Poisoned,
    /// 整轮收手：鉴权失败，或其后的记录也瞬时失败（服务端整体不可用）。
    Stop,
}

/// 一条记录这一轮的着落。
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// 送达（段数），记录已删。
    Delivered(usize),
    /// 挪进了 failed/。
    Failed,
    /// 没轮到：投递期间被重新登记，这一份没动，留给下一轮。
    Untouched,
}

/// 处理一条记录：送达或永久失败之前在同一条上按退避重试；`single_shot` =
/// 这一轮前面已有记录瞬时放弃，这条不再退避。返回这一轮怎么走与着落。
async fn handle(
    ctx: &Ctx<'_>,
    path: &Path,
    rec: &PendingRecord,
    backoff: &mut Backoff,
    single_shot: bool,
    pause: &mut dyn FnMut(Duration),
) -> Result<(Step, Outcome)> {
    loop {
        match deliver(ctx, rec).await {
            Ok(segments) => {
                backoff.reset();
                let removed = ctx.spool.remove_if_unchanged(path, rec)?;
                let outcome = if removed {
                    Outcome::Delivered(segments)
                } else {
                    Outcome::Untouched
                };
                return Ok((Step::Settled, outcome));
            }
            Err(Failure::Auth(reason)) => {
                tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：鉴权失败，整轮收手，记录留队（令牌修好后下次触发再送）");
                return Ok((Step::Stop, Outcome::Untouched));
            }
            Err(Failure::Permanent(reason)) => {
                tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：永久失败，挪进 failed");
                let quarantined =
                    ctx.spool
                        .fail_if_unchanged(path, rec, &reason, &now_rfc3339())?;
                backoff.reset();
                let outcome = if quarantined {
                    Outcome::Failed
                } else {
                    Outcome::Untouched
                };
                return Ok((Step::Settled, outcome));
            }
            Err(Failure::Transient(reason)) => {
                if single_shot {
                    tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：前一条已瞬时放弃，这一条也瞬时失败，服务端整体不可用，本轮收手");
                    return Ok((Step::Stop, Outcome::Untouched));
                }
                match backoff.next_wait() {
                    Some(d) => pause(d),
                    None => {
                        tracing::warn!(session = %rec.session_id, reason = %reason, "session flush：瞬时失败，退避八轮后放弃，记录留队，后面的各只试一次");
                        backoff.reset();
                        return Ok((Step::Poisoned, Outcome::Untouched));
                    }
                }
            }
        }
    }
}

/// 一次 `--drain` 最多续这么多轮（每轮处理开轮时的快照）——防御性上限，
/// 正常情况两三轮内队列就空了。
const MAX_ROUNDS: usize = 64;

/// 前台投递：取锁 → 一轮一轮处理待发记录 → 转送旧版待发目录。返回
/// None = 另一实例在跑。`pause` 生产传 sleep，测试传记录器。
pub(crate) async fn drain(
    spool: &Spool,
    base: &reqwest::Url,
    auth: Option<&str>,
    vision: Option<&VisionStack>,
    pause: &mut dyn FnMut(Duration),
) -> Result<Option<DrainReport>> {
    let Some(_guard) = spool.lock()? else {
        return Ok(None);
    };
    let http = capture_client(auth)?;
    let ctx = Ctx {
        spool,
        http: &http,
        base,
        vision,
    };
    let mut backoff = Backoff::default();
    let mut rep = DrainReport::default();
    // 被鉴权失败截断：服务端在、只是不认令牌，旧版待发目录也不必试
    let mut auth_stopped = false;
    // 待发队列这一轮被瞬时失败截断：旧版待发目录不再空等
    let mut transient_stopped = false;
    'run: for _ in 0..MAX_ROUNDS {
        // 每轮按开轮时的快照最旧优先逐条（同一条记录不会在一轮里打转）；
        // 跑完一轮队列里还有（投递期间新登记的）且没被截断，就再来一轮
        let queue = spool.pending()?;
        let mut single_shot = false;
        for (path, rec) in queue {
            match handle(&ctx, &path, &rec, &mut backoff, single_shot, pause).await? {
                (Step::Settled, Outcome::Delivered(n)) => {
                    rep.delivered += 1;
                    rep.segments += n;
                }
                (Step::Settled, Outcome::Failed) => rep.failed += 1,
                (Step::Settled, Outcome::Untouched) => {}
                (Step::Poisoned, _) => single_shot = true,
                (Step::Stop, _) => {
                    transient_stopped = single_shot;
                    auth_stopped = !single_shot;
                    break 'run;
                }
            }
        }
        if single_shot {
            transient_stopped = true;
            break 'run;
        }
        if spool.pending()?.is_empty() {
            break 'run;
        }
    }
    if !auth_stopped {
        let (legacy, legacy_failed) = relay_legacy(&ctx, !transient_stopped, pause).await?;
        rep.legacy = legacy;
        rep.failed += legacy_failed;
    }
    rep.pending = spool.pending()?.len();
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
                spool.enqueue(&rec)?;
                // 只有真超限了才读记录排序（hook 路径上不多读 1000 个文件）
                if json_file_count(&spool.pending_dir(), "") > MAX_PENDING
                    && let Err(e) = spool.trim_oldest(MAX_PENDING)
                {
                    tracing::warn!(error = %e, "session flush：待发队列封顶检查失败");
                }
                true
            }
            None => false,
        };
        // 唤起失败不影响登记：记录已在盘上，下次会话开始或结束再来。没登记
        // 到记录、队列也空（会话结束的大多数时候）就不起进程。
        if (registered || !spool.is_idle())
            && let Err(e) = exe().and_then(|exe| spawn_drainer(&exe, None))
        {
            tracing::warn!(error = %e, "session flush：唤起后台投递失败");
        }
        return Ok(());
    }
    if a.spawn {
        if spool.is_idle() {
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

/// 会话待发队列有积压或失败记录时给 doctor 的一行提示（没有则 None）——
/// 后台投递进程的输出不进任何日志，失败记录只在这里露面。
pub(crate) fn spool_note(home: &Path) -> Option<String> {
    let (pending, failed, _) = Spool::new(spool_dir(home)).counts().ok()?;
    (pending > 0 || failed > 0).then(|| {
        ctf(
            "doctor.spool",
            &[
                ("pending", &pending.to_string()),
                ("failed", &failed.to_string()),
            ],
        )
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

    /// 读不出的记录挪进 failed/ 时只留文件名与原因，不抄内容——不知道里面
    /// 是什么的东西原样搬家等于换个目录继续放着。
    #[test]
    fn unreadable_record_is_quarantined_without_its_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        std::fs::create_dir_all(spool.pending_dir()).unwrap();
        std::fs::write(
            spool.pending_dir().join("broken.json"),
            b"{not json, SECRET sk-abcdefghijklmnopqrstuvwxyz0123456789",
        )
        .unwrap();
        assert!(spool.pending().unwrap().is_empty());
        let moved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(spool.failed_dir().join("broken.json")).unwrap())
                .unwrap();
        assert_eq!(moved["failed_file"], "broken.json");
        assert_eq!(moved["failed_reason"], "unreadable_record");
        assert!(moved.get("transcript_path").is_none(), "{moved}");
        let failed = std::fs::read_to_string(spool.failed_dir().join("broken.json")).unwrap();
        assert!(!failed.contains("SECRET"), "{failed}");
    }

    /// pending/ 里混进一个不是文件的东西（比如同名目录）：跳过，不让它
    /// 每次都把列举弄失败、堵住整条队列。
    #[test]
    fn pending_ignores_entries_that_are_not_files() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        std::fs::create_dir_all(spool.pending_dir().join("dir.json")).unwrap();
        let all = spool.pending().unwrap();
        assert_eq!(all.len(), 1, "{all:?}");
        assert!(
            spool.pending_dir().join("dir.json").is_dir(),
            "别人的东西不动"
        );
        assert_eq!(
            spool.counts().unwrap(),
            (1, 0, Some("2026-12-13T01:00:00Z".into()))
        );
    }

    /// 队列目录与文件仅本人可读：记录里有会话文件路径，failed/ 里还有旧
    /// 载荷的元信息。
    /// 看状态与 doctor 只读：队列里有读不出的记录时照样算在待发里、不挪动
    /// 它——挪是投递进程的事，诊断命令不该动状态。
    #[test]
    fn counts_does_not_touch_the_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        spool.enqueue(&rec(&t, "2026-12-13T02:00:00Z")).unwrap();
        let b = tmp.path().join("b.jsonl");
        std::fs::write(&b, "x").unwrap();
        spool.enqueue(&rec(&b, "2026-12-13T01:00:00Z")).unwrap();
        std::fs::write(spool.pending_dir().join("broken.json"), b"{not json").unwrap();
        let (pending, failed, oldest) = spool.counts().unwrap();
        assert_eq!((pending, failed), (3, 0), "读不出的也算在待发里");
        assert_eq!(oldest.as_deref(), Some("2026-12-13T01:00:00Z"));
        assert!(
            spool.pending_dir().join("broken.json").exists(),
            "看状态不挪记录"
        );
        assert!(!spool.failed_dir().exists(), "更不该建 failed/");
    }

    #[cfg(unix)]
    #[test]
    fn spool_dirs_and_files_are_private_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        let p = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        let f = spool
            .fail(&p, "source_missing", "2026-12-13T01:05:00Z")
            .unwrap();
        drop(spool.lock().unwrap().unwrap());
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for dir in [spool.root.clone(), spool.pending_dir(), spool.failed_dir()] {
            assert_eq!(mode(&dir), 0o700, "{}", dir.display());
        }
        assert_eq!(mode(&f), 0o600, "failed/ 里的记录");
        assert_eq!(mode(&spool.root.join(".lock")), 0o600, "锁文件");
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

    /// 后台投递进程的命令行带上 `--config`——否则 `--spawn --config` 静默无效。
    #[test]
    fn drainer_command_carries_the_config_path() {
        let args = |cmd: &std::process::Command| {
            cmd.get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let plain = drainer_command(Path::new("/bin/lingtai"), None);
        assert_eq!(args(&plain), ["session", "flush", "--drain"]);
        let with = drainer_command(Path::new("/bin/lingtai"), Some(Path::new("/x/lt.toml")));
        assert_eq!(
            args(&with),
            ["session", "flush", "--drain", "--config", "/x/lt.toml"]
        );
    }

    /// 队列里没有待发记录、旧版待发目录也空：不用起投递进程（会话开始与
    /// 结束各触发一次，绝大多数时候队列都是空的）。
    #[test]
    fn idle_spool_has_nothing_to_do() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        assert!(spool.is_idle(), "还没建目录就是空的");
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        let p = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        assert!(!spool.is_idle(), "有待发记录");
        std::fs::remove_file(&p).unwrap();
        assert!(spool.is_idle());
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        std::fs::write(spool.legacy_outbox().join("notes.txt"), "x").unwrap();
        assert!(spool.is_idle(), "旧版待发目录里只有别的文件");
        std::fs::write(spool.legacy_outbox().join("session-end-1.json"), "{}").unwrap();
        assert!(!spool.is_idle(), "有旧版待发文件");
    }

    /// doctor 的提示行：队列里有积压或失败记录才有。
    #[test]
    fn spool_note_reports_backlog_and_failures() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(spool_note(tmp.path()), None, "空队列不提示");
        let spool = Spool::new(spool_dir(tmp.path()));
        let t = tmp.path().join("a.jsonl");
        std::fs::write(&t, "x").unwrap();
        let p = spool.enqueue(&rec(&t, "2026-12-13T01:00:00Z")).unwrap();
        let note = spool_note(tmp.path()).unwrap();
        assert!(
            note.contains("1 条待发") && note.contains("0 条投递失败"),
            "{note}"
        );
        spool
            .fail(&p, "source_missing", "2026-12-13T01:05:00Z")
            .unwrap();
        let note = spool_note(tmp.path()).unwrap();
        assert!(
            note.contains("0 条待发") && note.contains("1 条投递失败"),
            "{note}"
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

    #[test]
    fn failures_split_into_transient_and_permanent() {
        use reqwest::StatusCode;
        assert_eq!(
            classify_status(StatusCode::TOO_MANY_REQUESTS),
            Failure::Transient("429 Too Many Requests".into())
        );
        assert_eq!(
            classify_status(StatusCode::BAD_GATEWAY),
            Failure::Transient("502 Bad Gateway".into())
        );
        assert_eq!(
            classify_status(StatusCode::REQUEST_TIMEOUT),
            Failure::Transient("408 Request Timeout".into())
        );
        for s in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            assert_eq!(
                classify_status(s),
                Failure::Auth(format!("http {}", s.as_u16())),
                "{s}"
            );
        }
        for s in [
            StatusCode::NOT_FOUND,
            StatusCode::PAYLOAD_TOO_LARGE,
            StatusCode::UNPROCESSABLE_ENTITY,
        ] {
            assert_eq!(
                classify_status(s),
                Failure::Permanent(format!("http {}", s.as_u16())),
                "{s}"
            );
        }
    }

    #[test]
    fn backoff_doubles_from_two_seconds_caps_at_sixty_then_gives_up() {
        let mut b = Backoff::default();
        let waits: Vec<_> = std::iter::from_fn(|| b.next_wait()).collect();
        let want: Vec<Duration> = [2, 4, 8, 16, 32, 60, 60, 60]
            .iter()
            .map(|s| Duration::from_secs(*s))
            .collect();
        assert_eq!(waits, want);
        b.reset();
        assert_eq!(b.next_wait(), Some(Duration::from_secs(2)));
    }

    #[test]
    fn unstable_read_waits_and_rereads_until_the_file_settles() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t.jsonl");
        std::fs::write(&p, "a\n").unwrap();
        // 会话记录是异步写的，hook 触发时最后几行可能还没落盘：第一次读完
        // 文件变了 → 等一拍重读 → 第二次读到的内容稳定 → 返回它，不再等
        let mut attempts = Vec::new();
        let text = read_stable(&p, &mut |attempt| {
            attempts.push(attempt);
            if attempt == 1 {
                std::fs::write(&p, "a\nb\n").unwrap();
            }
        })
        .unwrap();
        assert_eq!(text, "a\nb\n");
        assert_eq!(attempts, vec![1, 2], "稳定下来就不再等");
    }

    #[test]
    fn file_that_never_settles_is_read_best_effort_and_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t.jsonl");
        std::fs::write(&p, "line 0\n").unwrap();
        // 每次读完都在变：试满 SETTLE_ATTEMPTS 次后按最后一次读到的内容返回
        let mut attempts = Vec::new();
        let text = read_stable(&p, &mut |attempt| {
            attempts.push(attempt);
            std::fs::write(&p, format!("line {attempt}\n")).unwrap();
        })
        .unwrap();
        assert_eq!(
            text, "line 4\n",
            "最后一次读到的是第 5 次尝试之前写入的内容"
        );
        assert_eq!(
            attempts,
            (1..=4).collect::<Vec<_>>(),
            "封顶 5 次读；最后一次读完就返回，不多等一拍"
        );
    }

    /// 假服务端（Box::leak 保活到进程结束——测试里按 `&'static` 传引用）。
    async fn mock() -> (&'static wiremock::MockServer, reqwest::Url) {
        let srv = Box::leak(Box::new(wiremock::MockServer::start().await));
        (srv, reqwest::Url::parse(&srv.uri()).unwrap())
    }

    /// Claude Code 形态的会话文件：每条消息一行（间隔 ≥30 分钟即各成一窗）。
    fn transcript(dir: &Path, name: &str, msgs: &[(&str, &str)]) -> PathBuf {
        let mut s = String::new();
        for (ts, text) in msgs {
            s.push_str(&format!(
                r#"{{"type":"user","cwd":"/w/lingtai","timestamp":"{ts}","message":{{"content":{}}}}}"#,
                serde_json::json!(text)
            ));
            s.push('\n');
        }
        let p = dir.join(name);
        std::fs::write(&p, s).unwrap();
        p
    }

    #[tokio::test]
    async fn drain_delivers_redacted_segments_with_event_time() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200))
            .expect(2)
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "abc.jsonl",
            &[
                (
                    "2026-12-13T01:00:00.000Z",
                    "my key is sk-abcdefghijklmnopqrstuvwxyz0123456789",
                ),
                ("2026-12-13T03:00:00.000Z", "later window"),
            ],
        );
        spool.enqueue(&rec(&t, "2026-12-13T03:05:00Z")).unwrap();
        let rep = drain(&spool, &base, Some("tok"), None, &mut |_| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (rep.delivered, rep.segments, rep.failed, rep.pending),
            (1, 2, 0, 0),
            "一份会话两段送达，记录移出待发"
        );
        let reqs = srv.received_requests().await.unwrap();
        let ids: Vec<_> = reqs
            .iter()
            .map(|r| {
                serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["payload"]["session_id"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            ids,
            vec!["abc-w001", "abc-w002"],
            "段 id 与 session ingest 同键"
        );
        let first = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
        assert_eq!(
            first["payload"]["at"], "2026-12-13T01:00:00.000Z",
            "at 取窗首消息时间，不是投递时刻"
        );
        assert!(
            !first["payload"]["content"]
                .as_str()
                .unwrap()
                .contains("sk-abcdefghij"),
            "凭据已脱敏"
        );
        assert_eq!(
            first["payload"]["project"], "lingtai",
            "project 取首条消息的 cwd 目录名，不是登记时的工作目录"
        );
        assert_eq!(first["payload"]["agent"], "claude-code");
        assert!(
            first["payload"].get("owner").is_none(),
            "owner 不发送（服务端身份面）"
        );
        assert_eq!(
            reqs[0]
                .headers
                .get("x-lingtai-token")
                .unwrap()
                .to_str()
                .unwrap(),
            "tok"
        );
        assert!(!spool.pending_dir().join(record_name(&t)).exists());
    }

    #[tokio::test]
    async fn transient_failure_keeps_the_record_at_the_head_then_gives_up() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(503))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "abc.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        let want: Vec<Duration> = [2, 4, 8, 16, 32, 60, 60, 60]
            .iter()
            .map(|s| Duration::from_secs(*s))
            .collect();
        assert_eq!(waits, want, "留在队首按退避重试，八轮后放弃");
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (0, 0, 1),
            "不挪进 failed，留给下次触发"
        );
    }

    #[tokio::test]
    async fn permanent_failure_moves_on_to_the_next_record() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(404))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let gone = tmp.path().join("gone.jsonl"); // 源文件已不存在
        let t = transcript(
            tmp.path(),
            "abc.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&gone, "2026-12-13T01:00:00Z")).unwrap();
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let rep = drain(&spool, &base, None, None, &mut |_| panic!("永久失败不退避"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 2, 0));
        let failed = spool.failed_dir();
        let mut reasons: Vec<_> = std::fs::read_dir(&failed)
            .unwrap()
            .map(|e| {
                let b = std::fs::read(e.unwrap().path()).unwrap();
                serde_json::from_slice::<PendingRecord>(&b)
                    .unwrap()
                    .failed_reason
                    .unwrap()
            })
            .collect();
        reasons.sort();
        assert_eq!(reasons, vec!["http 404", "source_missing"]);
    }

    /// 令牌过期或写错（401 / 403）：重试没有意义，但记录也不能判死——
    /// 整轮立即收手、一条不动、不退避，令牌修好后下次触发就送出去。
    #[tokio::test]
    async fn auth_failure_stops_the_round_and_keeps_everything_pending() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t1 = transcript(tmp.path(), "a.jsonl", &[("2026-12-13T01:00:00.000Z", "hi")]);
        let t2 = transcript(tmp.path(), "b.jsonl", &[("2026-12-13T01:00:00.000Z", "hi")]);
        spool.enqueue(&rec(&t1, "2026-12-13T01:05:00Z")).unwrap();
        spool.enqueue(&rec(&t2, "2026-12-13T01:06:00Z")).unwrap();
        // 旧版待发目录里也有东西：不认令牌时不必去试（上面 expect(1)）
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        std::fs::write(
            spool.legacy_outbox().join("session-end-1700000000-1.json"),
            "{}",
        )
        .unwrap();
        let rep = drain(&spool, &base, Some("stale"), None, &mut |_| {
            panic!("鉴权失败不退避")
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (0, 0, 2),
            "一条不动：不挪进 failed，也不接着试下一条"
        );
        assert_eq!(
            spool.counts().unwrap(),
            (2, 0, Some("2026-12-13T01:05:00Z".to_string()))
        );
        assert!(
            spool
                .legacy_outbox()
                .join("session-end-1700000000-1.json")
                .exists(),
            "旧版待发文件也不动"
        );
    }

    /// 旧版待发文件的退避也是各算各的：前一个文件退避几轮后才判永久，下一个
    /// 文件仍从 2 秒起。
    #[tokio::test]
    async fn legacy_backoff_rounds_do_not_leak_between_files() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        let hit = |id: &'static str| {
            Mock::given(method("POST"))
                .and(path("/api/capture"))
                .and(body_partial_json(serde_json::json!({
                    "payload": {"session_id": id}
                })))
        };
        hit("sick-w001")
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .mount(srv)
            .await;
        hit("sick-w001")
            .respond_with(ResponseTemplate::new(404))
            .mount(srv)
            .await;
        hit("well-w001")
            .respond_with(ResponseTemplate::new(503))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        for (name, id) in [
            ("session-end-1700000000-1.json", "sick"),
            ("session-end-1700000000-2.json", "well"),
        ] {
            let content = r#"{"type":"user","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"row"}}
"#;
            let payload = serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"p",
                "session_id":id,"agent":"claude-code","content":content}});
            std::fs::write(spool.legacy_outbox().join(name), payload.to_string()).unwrap();
        }
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (rep.legacy, rep.failed),
            (0, 1),
            "sick 判永久挪进 failed，well 留着"
        );
        let want: Vec<Duration> = [2, 4, 2, 4, 8, 16, 32, 60, 60, 60]
            .iter()
            .map(|s| Duration::from_secs(*s))
            .collect();
        assert_eq!(waits, want, "sick 退避两轮后判永久；well 从 2 秒重新起");
    }

    /// 待发队列这一轮已被瞬时失败截断：旧版待发目录不再对着同一个不可用的
    /// 服务端空等八轮。
    #[tokio::test]
    async fn legacy_relay_does_not_back_off_after_the_queue_was_cut_short() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(503))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "abc.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        let legacy = "session-end-1700000000-1.json";
        let payload = serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"p",
            "session_id":"legacy1","agent":"claude-code",
            "content":"{\"type\":\"user\",\"timestamp\":\"2026-12-12T01:00:00.000Z\",\"message\":{\"content\":\"old hook row\"}}\n"}});
        std::fs::write(spool.legacy_outbox().join(legacy), payload.to_string()).unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(waits.len(), 8, "只有待发记录那一条退避");
        assert!(spool.legacy_outbox().join(legacy).exists(), "文件留着");
        assert_eq!((rep.delivered, rep.failed, rep.legacy), (0, 0, 0));
    }

    /// 请求已发出、响应前连接被对端关掉（serve 正在重启）：不是连接失败，
    /// 但重一次就好——按瞬时，记录留队、走退避。
    #[tokio::test]
    async fn connection_closed_before_the_response_is_transient() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base =
            reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        // 收一个连接立刻关掉，一个字节都不回
        let closer = std::thread::spawn(move || {
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => drop(stream),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("accept: {e}"),
                }
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "abc.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        closer.join().unwrap();
        assert_eq!(waits.len(), 8, "按瞬时退避重试");
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (0, 0, 1),
            "不挪进 failed"
        );
    }

    /// 退避的轮数是每条记录自己的：前一条试了几轮才判永久，后一条的退避
    /// 仍从 2 秒起。
    #[tokio::test]
    async fn backoff_rounds_do_not_leak_between_records() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        let hit = |id: &'static str| {
            Mock::given(method("POST"))
                .and(path("/api/capture"))
                .and(body_partial_json(serde_json::json!({
                    "payload": {"session_id": id}
                })))
        };
        hit("sick-w001")
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .mount(srv)
            .await;
        hit("sick-w001")
            .respond_with(ResponseTemplate::new(404))
            .mount(srv)
            .await;
        hit("well-w001")
            .respond_with(ResponseTemplate::new(503))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let sick = transcript(
            tmp.path(),
            "sick.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        let well = transcript(
            tmp.path(),
            "well.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&sick, "2026-12-13T01:05:00Z")).unwrap();
        spool.enqueue(&rec(&well, "2026-12-13T01:06:00Z")).unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (0, 1, 1),
            "sick 判永久挪走，well 留队"
        );
        let want: Vec<Duration> = [2, 4, 2, 4, 8, 16, 32, 60, 60, 60]
            .iter()
            .map(|s| Duration::from_secs(*s))
            .collect();
        assert_eq!(waits, want, "sick 退避两轮后判永久；well 从 2 秒重新起");
    }

    /// 队首毒丸：一条一直瞬时失败的记录（比如服务端对这份内容恒 500）退避
    /// 八轮放弃后，后面的记录这一轮就跟着送——不是整轮收手、每次触发都卡
    /// 在它身上。
    #[tokio::test]
    async fn transient_give_up_does_not_block_the_rest_of_the_queue() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        let hit = |id: &'static str| {
            Mock::given(method("POST"))
                .and(path("/api/capture"))
                .and(body_partial_json(serde_json::json!({
                    "payload": {"session_id": id}
                })))
        };
        hit("sick-w001")
            .respond_with(ResponseTemplate::new(503))
            .mount(srv)
            .await;
        hit("well-w001")
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let sick = transcript(
            tmp.path(),
            "sick.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        let well = transcript(
            tmp.path(),
            "well.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&sick, "2026-12-13T01:05:00Z")).unwrap();
        spool.enqueue(&rec(&well, "2026-12-13T01:06:00Z")).unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (1, 0, 1),
            "毒丸留队，后面的照送"
        );
        assert_eq!(waits.len(), 8, "退避只给毒丸；后面那条不重试");
        assert!(!spool.pending_dir().join(record_name(&well)).exists());
    }

    /// 毒丸之后的那条也瞬时失败：说明服务端整体不可用，本轮就此收手——
    /// 再后面的记录各留队等下次触发，不逐条空等。
    #[tokio::test]
    async fn a_second_transient_failure_in_the_same_round_stops_it() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(503))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            let t = transcript(
                tmp.path(),
                &format!("{name}.jsonl"),
                &[("2026-12-13T01:00:00.000Z", "hi")],
            );
            spool
                .enqueue(&rec(&t, &format!("2026-12-13T01:0{}:00Z", 5 + i)))
                .unwrap();
        }
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.delivered, rep.failed, rep.pending), (0, 0, 3));
        assert_eq!(waits.len(), 8, "只有队首那条退避，第二条试一次就收手");
        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 10, "队首 1 + 8 次重试，第二条 1 次，第三条没试");
    }

    /// 丢失唤醒：投递期间（比如另一个会话刚结束）新登记的记录，由正在跑
    /// 的这一轮接着送，不等下次触发（后起的投递进程拿不到锁即退）。
    #[tokio::test]
    async fn a_record_enqueued_during_the_round_is_delivered_by_the_same_drain() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(serde_json::json!({
                "payload": {"session_id": "slow-w001"}
            })))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(1)))
            .mount(srv)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let slow = transcript(
            tmp.path(),
            "slow.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        let late = transcript(
            tmp.path(),
            "late.jsonl",
            &[("2026-12-13T02:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&slow, "2026-12-13T02:05:00Z")).unwrap();
        // 第一条还在路上（服务端 1 秒后才回）时登记第二条
        let (spool2, late2) = (spool.clone(), late.clone());
        let during = async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            spool2
                .enqueue(&rec(&late2, "2026-12-13T02:06:00Z"))
                .unwrap();
        };
        let mut pause = |_d: Duration| {};
        let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
        let rep = rep.unwrap().unwrap();
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (2, 0, 0),
            "投递期间登记的那条这一轮就送"
        );
        assert!(!spool.pending_dir().join(record_name(&late)).exists());
    }

    /// 投递期间同一个会话文件又被登记（会话结束后马上接着聊、再结束一次）：
    /// 盘上的记录已经是新的一份——旧内容那次投递不能把它删掉，新内容由
    /// 紧接着的一轮送出去。
    #[tokio::test]
    async fn a_record_registered_again_during_delivery_is_not_lost() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        // 第一条慢：请求收到后 1 秒才回，期间把会话补上一行并重新登记
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(1)))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "twice.jsonl",
            &[("2026-12-13T01:00:00.000Z", "first")],
        );
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let (spool2, t2) = (spool.clone(), t.clone());
        let during = async move {
            while srv.received_requests().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let mut s = std::fs::read_to_string(&t2).unwrap();
            s.push_str(
                r#"{"type":"user","cwd":"/w/lingtai","timestamp":"2026-12-13T01:00:20.000Z","message":{"content":"tail line"}}
"#,
            );
            std::fs::write(&t2, s).unwrap();
            spool2.enqueue(&rec(&t2, "2026-12-13T01:09:00Z")).unwrap();
        };
        let mut pause = |_d: Duration| {};
        let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
        let rep = rep.unwrap().unwrap();
        assert_eq!((rep.delivered, rep.failed, rep.pending), (1, 0, 0));
        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 2, "旧内容一次、新内容一次");
        let last = serde_json::from_slice::<serde_json::Value>(&reqs[reqs.len() - 1].body).unwrap();
        assert!(
            last["payload"]["content"]
                .as_str()
                .unwrap()
                .contains("tail line"),
            "重新登记后的内容要送出去：{}",
            last["payload"]["content"]
        );
    }

    /// 同上，但旧内容那次是永久失败：新登记的那一份不能跟着进 failed/。
    #[tokio::test]
    async fn a_record_registered_again_during_a_failing_delivery_is_not_quarantined() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(404).set_delay(Duration::from_secs(1)))
            .up_to_n_times(1)
            .mount(srv)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "twice.jsonl",
            &[("2026-12-13T01:00:00.000Z", "x")],
        );
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let (spool2, t2) = (spool.clone(), t.clone());
        let during = async move {
            while srv.received_requests().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            spool2.enqueue(&rec(&t2, "2026-12-13T01:09:00Z")).unwrap();
        };
        let mut pause = |_d: Duration| {};
        let (rep, ()) = tokio::join!(drain(&spool, &base, None, None, &mut pause), during);
        let rep = rep.unwrap().unwrap();
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (1, 0, 0),
            "旧内容那次失败不动新记录；新记录紧接着送达"
        );
        assert_eq!(spool.counts().unwrap().1, 0, "failed/ 里不该有它");
    }

    /// 旧版待发目录里有一个空文件（旧脚本没装 jq 时写出来的就是空的）：
    /// 它挪进 failed/，其后的文件照常转送——不是整个转送报错退出、后面的
    /// 永远卡住。
    #[tokio::test]
    async fn legacy_file_that_is_not_json_is_quarantined_and_does_not_block_the_rest() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        std::fs::write(
            spool.legacy_outbox().join("session-end-1700000000-1.json"),
            "",
        )
        .unwrap();
        std::fs::write(
            spool.legacy_outbox().join("session-end-1700000000-2.json"),
            serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"p",
                "session_id":"legacy2","agent":"claude-code",
                "content":"{\"type\":\"user\",\"timestamp\":\"2026-12-12T01:00:00.000Z\",\"message\":{\"content\":\"old hook row\"}}\n"}})
            .to_string(),
        )
        .unwrap();
        let rep = drain(&spool, &base, None, None, &mut |_| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.legacy, rep.failed), (1, 1));
        assert_eq!(
            std::fs::read_dir(spool.legacy_outbox()).unwrap().count(),
            0,
            "空文件挪走、好文件送达"
        );
        let moved: serde_json::Value = serde_json::from_slice(
            &std::fs::read(spool.failed_dir().join("session-end-1700000000-1.json")).unwrap(),
        )
        .unwrap();
        assert!(
            moved["failed_reason"]
                .as_str()
                .unwrap()
                .starts_with("json:"),
            "{moved}"
        );
        assert_eq!(moved["failed_file"], "session-end-1700000000-1.json");
    }

    /// 旧版待发文件是合法 JSON 但不是对象（`[]`）：同样挪进 failed/，不 panic。
    #[tokio::test]
    async fn legacy_file_whose_json_is_not_an_object_is_quarantined() {
        let (srv, base) = mock().await;
        let _ = srv;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        std::fs::write(
            spool.legacy_outbox().join("session-end-1700000000-3.json"),
            "[]",
        )
        .unwrap();
        let rep = drain(&spool, &base, None, None, &mut |_| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.legacy, rep.failed), (0, 1));
        let moved: serde_json::Value = serde_json::from_slice(
            &std::fs::read(spool.failed_dir().join("session-end-1700000000-3.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(moved["failed_reason"], "no_payload", "{moved}");
    }

    /// 旧脚本取不到会话 id 时写的是 "unknown"：各文件共用一个键会互相覆盖，
    /// 转送时改用文件名当键。
    #[tokio::test]
    async fn legacy_payload_without_a_session_id_gets_a_key_from_its_file_name() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let content = r#"{"type":"user","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"old hook row"}}
"#;
        let payload = serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"p",
            "session_id":"unknown","agent":"claude-code","content":content}});
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        std::fs::write(
            spool.legacy_outbox().join("session-end-1700000000-7.json"),
            payload.to_string(),
        )
        .unwrap();
        drain(&spool, &base, None, None, &mut |_| {})
            .await
            .unwrap()
            .unwrap();
        let reqs = srv.received_requests().await.unwrap();
        let body = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
        assert_eq!(body["payload"]["session_id"], "legacy-1700000000-7-w001");
    }

    /// 配了 `[llm.vision]`：投递与 `session ingest` 同一步——图片占位行
    /// 后面跟上描述。否则三个采集面写同一批行却内容不同，来回改写。没配时
    /// 占位行原样上送。
    #[tokio::test]
    async fn drain_describes_images_when_vision_is_configured() {
        use crate::cli::commands::session::ingest::VisionCtx;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        const PNG_SHA: &str = "c414cd0e204de974f73753c7e28d7638e7b3691bb8b1a2bab6b25bb7fed7ce77";
        let (vision, _) = mock().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": "一个红色方块"}}]
            })))
            .expect(1)
            .mount(vision)
            .await;
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(200))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = tmp.path().join("img.jsonl");
        let line = r#"{"type":"user","timestamp":"2026-12-13T01:00:00.000Z","message":{"content":[{"type":"text","text":"看这张图"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"{PNG_B64}"}}]}}"#
            .replace("{PNG_B64}", PNG_B64);
        std::fs::write(&t, line).unwrap();
        let content = |req: &wiremock::Request| {
            serde_json::from_slice::<serde_json::Value>(&req.body).unwrap()["payload"]["content"]
                .as_str()
                .unwrap()
                .to_string()
        };

        // 没配 vision：占位行原样上送
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let rep = drain(&spool, &base, None, None, &mut |_| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.delivered, rep.failed), (1, 0));
        let reqs = srv.received_requests().await.unwrap();
        let plain = content(&reqs[0]);
        assert!(
            plain.contains("[图片 sha256=") && !plain.contains("一个红色方块"),
            "{plain}"
        );

        // 配了 vision：占位行后面跟上描述，原料落进同一个 imgraw 目录
        spool.enqueue(&rec(&t, "2026-12-13T01:06:00Z")).unwrap();
        let cache = tmp.path().join("imgcache");
        let raw = tmp.path().join("imgraw");
        let vcfg = lingtai_llm::ChatCfg {
            base_url: vision.uri(),
            model: "test-vlm".to_string(),
            ..Default::default()
        };
        let stack = VisionStack::new(&VisionCtx {
            cfg: &vcfg,
            cache_dir: Some(&cache),
            raw_dir: Some(&raw),
        })
        .unwrap();
        let rep = drain(&spool, &base, None, Some(&stack), &mut |_| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.delivered, rep.failed), (1, 0));
        let reqs = srv.received_requests().await.unwrap();
        let described = content(&reqs[1]);
        assert!(
            described.contains("] 一个红色方块"),
            "描述接在占位行后面：{described}"
        );
        assert!(
            raw.join(format!("{PNG_SHA}.bin")).is_file(),
            "原料与 session ingest 落同一个目录"
        );
    }

    #[tokio::test]
    async fn legacy_outbox_payloads_are_delivered_through_the_pipeline() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let content = format!(
            "{}\n",
            r#"{"type":"user","sessionId":"legacy1","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"old hook row"}}"#
        );
        let payload = serde_json::json!({"kind":"transcript","payload":{
            "machine":"m","project":"oldproj","session_id":"legacy1","agent":"claude-code","content":content}});
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        std::fs::write(
            spool.legacy_outbox().join("session-end-1700000000-1.json"),
            payload.to_string(),
        )
        .unwrap();
        let rep = drain(&spool, &base, None, None, &mut |_| {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.legacy, rep.failed, rep.delivered), (1, 0, 0));
        assert_eq!(
            std::fs::read_dir(spool.legacy_outbox()).unwrap().count(),
            0,
            "送达即删"
        );
        let reqs = srv.received_requests().await.unwrap();
        let body = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap();
        assert_eq!(body["payload"]["session_id"], "legacy1-w001");
        assert_eq!(
            body["payload"]["project"], "oldproj",
            "行里没有 cwd：回落到载荷里的 project"
        );
        assert_eq!(body["payload"]["at"], "2026-12-12T01:00:00.000Z");
    }

    #[tokio::test]
    async fn second_drainer_exits_without_touching_the_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let held = spool.lock().unwrap();
        let (_, base) = mock().await;
        assert!(
            drain(&spool, &base, None, None, &mut |_| {})
                .await
                .unwrap()
                .is_none()
        );
        drop(held);
    }

    #[tokio::test]
    async fn connect_failure_is_transient_and_exhausts_the_backoff() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "abc.jsonl",
            &[("2026-12-13T01:00:00.000Z", "hi")],
        );
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        // 没人监听的端口：连接被拒 → 瞬时（serve 没起是最常见的一种）
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(waits.len(), 8, "退避八轮后放弃");
        assert_eq!(
            (rep.delivered, rep.failed, rep.pending),
            (0, 0, 1),
            "留在待发，不挪进 failed"
        );
        assert_eq!(spool.counts().unwrap().1, 0);
    }

    #[test]
    fn read_settled_waits_a_beat_between_attempts() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t.jsonl");
        std::fs::write(&p, "a\n").unwrap();
        // 投递线程之外有一个「写手」：第一次读之后 100 毫秒才把最后一行落盘。
        // 立刻重读读到的是旧内容；等一拍（500 毫秒）再读就完整了。
        let p2 = p.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(&p2, "a\nb\n").unwrap();
        });
        let text = read_settled(&p).unwrap();
        writer.join().unwrap();
        assert_eq!(text, "a\nb\n", "等一拍之后读到了写手补上的最后一行");
    }

    /// 旧版待发文件的两种失败：永久（4xx）挪进 failed/ 并补上原因；瞬时
    /// （5xx）整轮停下、文件留在原处等下次。
    #[tokio::test]
    async fn legacy_failures_are_split_like_pending_records() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (srv, base) = mock().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(503))
            .mount(srv)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let content = r#"{"type":"user","timestamp":"2026-12-12T01:00:00.000Z","message":{"content":"old hook row"}}
"#;
        let payload = |session_id: &str| {
            serde_json::json!({"kind":"transcript","payload":{"machine":"m","project":"oldproj",
                "session_id":session_id,"agent":"claude-code","content":content}})
            .to_string()
        };
        std::fs::create_dir_all(spool.legacy_outbox()).unwrap();
        let name = "session-end-1700000000-1.json";
        std::fs::write(spool.legacy_outbox().join(name), payload("legacy1")).unwrap();

        // 瞬时：退避八轮后收手，文件不动
        let mut waits = Vec::new();
        let rep = drain(&spool, &base, None, None, &mut |d| waits.push(d))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((waits.len(), rep.legacy, rep.failed), (8, 0, 0));
        assert!(
            spool.legacy_outbox().join(name).exists(),
            "瞬时失败：文件留着"
        );

        // 永久：挪进 failed/，原因写在文件里
        srv.reset().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(404))
            .mount(srv)
            .await;
        let rep = drain(&spool, &base, None, None, &mut |_| panic!("永久失败不退避"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((rep.legacy, rep.failed), (0, 1));
        assert!(!spool.legacy_outbox().join(name).exists());
        let moved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(spool.failed_dir().join(name)).unwrap()).unwrap();
        assert_eq!(moved["payload"]["session_id"], "legacy1", "原载荷保留");
        assert_eq!(
            moved["payload"]["content"], "<omitted>",
            "会话原文不进 failed/"
        );
        assert_eq!(moved["failed_reason"], "http 404");
        assert!(moved["failed_at"].as_str().is_some_and(|s| !s.is_empty()));
    }

    /// 钉住接线：投递用的是「等一拍再重读」的稳定读，不是一次普通读——
    /// 会话记录在投递开始后 100 毫秒才补上最后一行，送出去的段里得有它。
    #[test]
    fn drain_waits_for_a_session_file_that_is_still_being_written() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (srv, base) = rt.block_on(mock());
        rt.block_on(
            Mock::given(method("POST"))
                .and(path("/api/capture"))
                .respond_with(ResponseTemplate::new(200))
                .expect(1)
                .mount(srv),
        );
        let tmp = tempfile::tempdir().unwrap();
        let spool = Spool::new(tmp.path().join("spool"));
        let t = transcript(
            tmp.path(),
            "abc.jsonl",
            &[("2026-12-13T01:00:00.000Z", "first line")],
        );
        spool.enqueue(&rec(&t, "2026-12-13T01:05:00Z")).unwrap();
        let p2 = t.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let line = r#"{"type":"user","cwd":"/w/lingtai","timestamp":"2026-12-13T01:00:30.000Z","message":{"content":"late line"}}
"#;
            std::fs::write(&p2, std::fs::read_to_string(&p2).unwrap() + line).unwrap();
        });
        let rep = rt
            .block_on(drain(&spool, &base, None, None, &mut |_| {}))
            .unwrap()
            .unwrap();
        writer.join().unwrap();
        let reqs = rt.block_on(srv.received_requests()).unwrap();
        let content = serde_json::from_slice::<serde_json::Value>(&reqs[0].body).unwrap()["payload"]
            ["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(rep.delivered, 1);
        assert!(
            content.contains("late line"),
            "等一拍之后才送，最后一行没丢：{content:?}"
        );
    }

    /// `detach` 起的子进程自成进程组：hook 进程被按进程组杀也碰不到它。
    #[cfg(unix)]
    #[test]
    fn detached_child_gets_its_own_process_group() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("pid");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", r#"echo $$ > "$1"; exec sleep 30"#, "sh"])
            .arg(&pid_file);
        detach(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let pid = loop {
            if let Ok(s) = fs::read_to_string(&pid_file)
                && !s.trim().is_empty()
            {
                break s.trim().to_string();
            }
            assert!(std::time::Instant::now() < deadline, "子进程没起来");
            std::thread::sleep(Duration::from_millis(20));
        };
        // 进程组号 = 组长的 pid：对「-pid」这一组发 0 号信号，只有它自成
        // 一组时才找得到（不依赖 ps 的列输出）
        let own_group = std::process::Command::new("kill")
            .args(["-0", &format!("-{pid}")])
            .status()
            .unwrap();
        assert!(own_group.success(), "自成进程组，不挂在唤起方那一组");
        std::process::Command::new("kill")
            .args(["-9", &pid])
            .status()
            .unwrap();
        let _ = child.wait();
    }
}
