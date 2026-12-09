//! watch 子命令：auto memory 目录跨机双向同步。
//!
//! CLI 是远程消费方——只走 REST（push：`POST /api/memories/upsert-by-source`；
//! pull：`GET /api/memories`，`limit=200&offset=` 分页拉全量），绝不直连
//! Store。防回环铁则：
//! **内容比对守门**——两侧内容相同 → 双向 no-op（不写盘、不上传）；内容不同 →
//! 时间新者胜（文件 mtime vs 条目 modified_at），输者仅 warn。绝不做裸
//! mtime→mtime 的推拉（pull 落盘会推高文件 mtime → 下轮 push"更新" →
//! 服务器 modified_at 再涨 → 死循环）。
//! push 另有服务端终审仲裁：列表窗口之外的条目客户端查不到而
//! 盲推时，服务端以请求 mtime 拒掉陈旧推送（`skipped_stale=true`）——本地
//! warn 后不动文件，等服务端内容经 pull 落盘。
//!
//! 类型映射（收紧）：仅 `memories/**.md` → episodic；
//! **其余一律忽略**（含根 MEMORY.md 与未知路径，debug 日志说明）。
//! 删除不传播（README 注明）。

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lingtai_mcp::MemoryDto;
use serde::Deserialize;

use crate::cli::args::WatchArgs;
use crate::cli::i18n::{ct, ctf};

/// push/pull 单请求整体超时。
pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// pull 列表拉取上限（与 generate 的 LIST_LIMIT 同口径）。
pub(crate) const LIST_LIMIT: usize = 200;
/// pull 翻页轮数上限（FU-B 递延清偿）：对忽略 offset 的旧/异常
/// 服务端封顶 32 轮即停 + warn——同页重复更早拦截（见 [`list_all_active`]）。
pub(crate) const MAX_PULL_PAGES: usize = 32;
/// watch push 固定 tag。
const AUTO_TAG: &str = "auto-memory";
/// watch 条目的 source 前缀（`lt:file:<相对路径>`）。
const SOURCE_PREFIX: &str = "lt:file:";

/// push_file 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// 已上传（POST upsert-by-source 成功）
    Uploaded,
    /// 内容与服务端一致 → no-op（防回环：不上传，不推高 modified_at）
    NoChange,
    /// 服务端条目较新（modified_at > 文件 mtime）→ 本地输：跳过上传仅 warn
    /// （时间新者胜的 push 侧，对称保护；服务端终审仲裁
    /// 判负时——skipped_stale=true——同样落此结果：不改本地文件等 pull 落盘）
    SkippedStale,
    /// 映射规则忽略（非 `memories/**.md`）
    SkippedIgnore,
}

/// pull_once 的报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullReport {
    /// 服务端较新（或本地缺失）→ 写盘条数
    pub written: usize,
    /// 两侧内容相同 → no-op（文件 mtime 不变，防回环铁证）
    pub skipped_same: usize,
    /// 本地较新 → 保留本地（warn），不写盘
    pub kept_local: usize,
    /// 列表中 `lt:file:` 来源条目总数
    pub entries: usize,
}

/// `rel` 是否属于同步映射（仅 `memories/**.md`）。
fn is_synced_rel(rel: &str) -> bool {
    let rel = rel.trim_start_matches("./");
    rel.starts_with("memories/") && rel.ends_with(".md")
}

/// rel → source（`lt:file:<rel>`，统一 `/` 分隔）。
fn source_of(rel: &str) -> String {
    format!("{SOURCE_PREFIX}{}", rel.trim_start_matches("./"))
}

/// 文件首个 `# ` 标题行（去 `# ` 前缀）；无则 rel 的 stem。
fn title_of(body: &str, rel: &str) -> String {
    if let Some(line) = body
        .lines()
        .find(|l| l.trim_start().starts_with("# ") || l.trim() == "#")
    {
        let t = line.trim_start().trim_start_matches('#').trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    Path::new(rel)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel.to_string())
}

/// `GET /api/memories?status=active&scope=<S>&limit=200&offset=<N>`（type 不
/// 传——过滤只看 sources 前缀）→ Dto 列表单页。scope 为 `Option<&str>`：
/// None 时该查询参数整个不传 → 服务端跨全部 scope（行级可见谓词收口）。
/// offset 供 pull 分页翻页；push 侧固定第 0 页（列表窗口外
/// 盲推由服务端终审仲裁兜底）。
async fn list_active(
    client: &reqwest::Client,
    base: &reqwest::Url,
    scope: Option<&str>,
    offset: usize,
) -> Result<Vec<MemoryDto>> {
    let mut url = base.join("/api/memories").context("join /api/memories")?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("status", "active");
        // scope=None：参数整个不传 → 服务端跨全部 scope（行级可见谓词收口）
        if let Some(s) = scope {
            q.append_pair("scope", s);
        }
        q.append_pair("limit", &LIST_LIMIT.to_string());
        q.append_pair("offset", &offset.to_string());
    }
    let resp = client
        .get(url)
        .send()
        .await
        .context("GET /api/memories（status=active）")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("GET /api/memories failed (status=active): {status}: {body}");
    }
    resp.json().await.context("decode /api/memories response")
}

/// 拉全量条目：`limit=200&offset=` 逐页拉到**短页**——
/// 单页截断会漏同步第 201 条以后的 `lt:file:` 条目。整数倍满页时
/// 多拉一次空页收尾，正确性不受影响。
///
/// 双保险防无限翻页（对忽略 offset 的旧/异常
/// 服务端）：① 同页重复——服务端原样吐回同一页时，本页首条 id 与上页
/// 相同即 warn 停止（不 extend 重复项）；② 轮数封顶——每页互异且恒满页
/// （如随机序服务端）时判重不触发，拉满 [`MAX_PULL_PAGES`] 轮即 warn
/// 停止。两态均 warn 留痕后**停止翻页**（不重试、不补拉——服务端分页
/// 行为异常须人工排查：旧说法"下轮补齐"不成立，稳定
/// 排序下封顶截断的尾部条目每轮都拉不到）。
pub(crate) async fn list_all_active(
    client: &reqwest::Client,
    base: &reqwest::Url,
    scope: Option<&str>,
) -> Result<Vec<MemoryDto>> {
    let mut entries = Vec::new();
    let mut offset = 0usize;
    let mut prev_first: Option<String> = None;
    for _round in 0..MAX_PULL_PAGES {
        let page = list_active(client, base, scope, offset).await?;
        if let Some(first) = page.first() {
            if prev_first.as_deref() == Some(first.id.as_str()) {
                tracing::warn!(first_id = %first.id, offset,
                    "watch pull: 服务端疑似忽略 offset（同页重复），停止翻页防无限循环");
                return Ok(entries);
            }
            prev_first = Some(first.id.clone());
        }
        let full_page = page.len() >= LIST_LIMIT;
        offset += page.len();
        entries.extend(page);
        if !full_page {
            return Ok(entries);
        }
    }
    tracing::warn!(
        rounds = MAX_PULL_PAGES,
        offset,
        "watch pull: 翻页轮数达上限 {MAX_PULL_PAGES} 即停（服务端数据量异常或忽略 offset）"
    );
    Ok(entries)
}

/// 条目 sources 中首个 `lt:file:` 元素 → 相对路径（无则 None）。
fn rel_of_entry(m: &MemoryDto) -> Option<String> {
    m.sources
        .iter()
        .find(|s| s.starts_with(SOURCE_PREFIX))
        .and_then(|s| s.strip_prefix(SOURCE_PREFIX))
        .map(str::to_string)
}

/// 服务端条目 modified_at（RFC3339）→ epoch 秒；解析失败按 0（视为最旧）。
fn entry_epoch(m: &MemoryDto) -> f64 {
    chrono::DateTime::parse_from_rfc3339(&m.modified_at)
        .map(|t| t.timestamp() as f64 + t.timestamp_subsec_nanos() as f64 / 1e9)
        .unwrap_or(0.0)
}

/// rel 路径安全（防服务端异常数据越出 --dir：拒绝绝对路径、`..` 段、空值）。
fn is_safe_rel(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && !rel.split('/').any(|s| s == "..")
}

/// upsert-by-source 端点响应：`{"id": <ULID>, "created": bool,
/// "skipped_stale": bool}`（旧服务端缺省 false——向后兼容）。
#[derive(Debug, Deserialize)]
struct UpsertResponse {
    id: String,
    created: bool,
    #[serde(default)]
    skipped_stale: bool,
}

/// 同步单个文件到服务端。客户端先行内容比对 + 时间仲裁，服务端
/// 以请求 mtime 做终审仲裁（兜底客户端列表窗口截断导致的盲推）：
/// 响应 `skipped_stale=true` 时本地输——warn 后不改本地文件，等服务端内容
/// 经下一轮 pull 落盘。
pub async fn push_file(
    client: &reqwest::Client,
    base: &reqwest::Url,
    dir: &Path,
    scope: &str,
    rel: &str,
) -> Result<PushOutcome> {
    // 映射规则：仅 memories/**.md；其余（含根 MEMORY.md）一律忽略
    if !is_synced_rel(rel) {
        tracing::debug!(rel = %rel, "watch push: ignored (only memories/**.md sync, R-M2-11)");
        return Ok(PushOutcome::SkippedIgnore);
    }
    let path = dir.join(rel);
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("读取同步文件 {}", path.display()))?;
    let mtime = file_mtime(&path)?;
    let source = source_of(rel);

    // 内容比对守门 + 时间仲裁（push 侧，与 pull 对称）：
    // 同 source 条目 body 相同 → 双向 no-op；条目较新（modified_at > 文件
    // mtime）且内容不同 → 本地输：跳过上传仅 warn（离线期间的旧文件
    // 绝不覆盖他机已推送的新内容）。单页列表（第 0 页）：窗口外条目由
    // 服务端终审仲裁兜底
    let entries = list_active(client, base, Some(scope), 0).await?;
    if let Some(m) = entries
        .iter()
        .find(|m| m.sources.iter().any(|s| s == &source))
    {
        if m.body == body {
            return Ok(PushOutcome::NoChange);
        }
        let entry_t = entry_epoch(m);
        if entry_t > mtime {
            tracing::warn!(rel = %rel, id = %m.id,
                file_mtime = mtime, entry_modified = entry_t,
                "watch push: server entry newer; skipping upload (local file loses)");
            return Ok(PushOutcome::SkippedStale);
        }
    }

    let url = base
        .join("/api/memories/upsert-by-source")
        .context("join /api/memories/upsert-by-source")?;
    let resp = client
        .post(url)
        .json(&serde_json::json!({
            "source": source,
            "title": title_of(&body, rel),
            "body": body,
            "type": "episodic",
            "scope": scope,
            "tags": [AUTO_TAG],
            "mtime": mtime,
        }))
        .send()
        .await
        .context("POST /api/memories/upsert-by-source")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("POST /api/memories/upsert-by-source failed: {status}: {body}");
    }
    let upsert: UpsertResponse = resp
        .json()
        .await
        .context("decode /api/memories/upsert-by-source response")?;
    // skipped_stale=true = 服务端条目较新（mtime 新于
    // 本文件）已保留 → 本地输，仅 warn；不改本地文件（push 绝不反向写盘），
    // 等服务端内容经下一轮 pull 落盘
    if upsert.skipped_stale {
        tracing::warn!(rel = %rel, id = %upsert.id,
            "watch push: 服务端较新已保留（skipped_stale）；本地文件不动，等下一轮 pull 落盘");
        return Ok(PushOutcome::SkippedStale);
    }
    tracing::info!(rel = %rel, id = %upsert.id, created = upsert.created, "watch push: uploaded");
    Ok(PushOutcome::Uploaded)
}

/// 从服务端拉取一轮：逐条内容比对守门 + 时间新者胜（文件 mtime vs 条目
/// modified_at），输者 warn；本地缺失视为旧直接写盘（含 create_dir_all）。
/// 列表分页拉全量（T-B5）：`limit=200&offset=` 循环到短页，第 201 条以后
/// 的 `lt:file:` 条目不再漏同步。
pub async fn pull_once(
    client: &reqwest::Client,
    base: &reqwest::Url,
    dir: &Path,
    scope: &str,
) -> Result<PullReport> {
    let entries = list_all_active(client, base, Some(scope)).await?;
    let mut rep = PullReport::default();
    for m in &entries {
        let Some(rel) = rel_of_entry(m) else { continue };
        rep.entries += 1;
        // 服务端数据不得越出同步目录（generate 的防御同款）
        if !is_safe_rel(&rel) {
            tracing::warn!(rel = %rel, id = %m.id, "watch pull: unsafe rel in sources; skipped");
            continue;
        }
        let path = dir.join(&rel);
        // 本地读取：NotFound = 尚未同步（视为旧）；其他读错误（权限等）
        // 不得误判成缺失而覆盖本地——warn 跳过，下一轮重试
        let local = match std::fs::read_to_string(&path) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                tracing::warn!(rel = %rel, id = %m.id, error = %e,
                    "watch pull: read local file failed; skip entry");
                continue;
            }
        };
        match local {
            Some(local) if local == m.body => {
                // 防回环铁则：内容相同绝不写盘（文件 mtime 保持不变）
                rep.skipped_same += 1;
            }
            Some(_) => {
                let file_t = file_mtime(&path)?;
                let entry_t = entry_epoch(m);
                if file_t > entry_t {
                    tracing::warn!(rel = %rel, id = %m.id,
                        file_mtime = file_t, entry_modified = entry_t,
                        "watch pull: local file newer; keeping local (server entry loses)");
                    rep.kept_local += 1;
                } else {
                    // 本地输：覆盖前 warn（"输者 warn"两侧对称——这正是用户
                    // 本机内容被服务端改写的时刻，不得静默）
                    tracing::warn!(rel = %rel, id = %m.id,
                        file_mtime = file_t, entry_modified = entry_t,
                        "watch pull: server entry newer; overwriting local file (local loses)");
                    write_file(&path, &m.body)?;
                    rep.written += 1;
                }
            }
            None => {
                // 本地不存在（含尚未同步的新机器）→ 视为旧，写盘
                write_file(&path, &m.body)?;
                rep.written += 1;
            }
        }
    }
    Ok(rep)
}

/// watch 叠加刷共享缓存的注入件（spec 2026-11-24 Part C）：root + manifest 元信息。
pub(crate) struct SharedCacheRefresher {
    pub root: std::path::PathBuf,
    pub meta: crate::cli::commands::pull::PullMeta,
}

/// 常驻守护的可注入变体：notify(debounce) 触发 push + interval(pull_secs)
/// 调 pull_once + ctrl-c 优雅退出；client/base 由调用方给出（CLI `execute`
/// 与测试共用，服务端定位统一链 `LINGTAI_URL` env > 配置 > 默认）。
/// `shared`（Task 5）：Some 时叠加周期刷共享缓存（OKF 兜底，纯单向——
/// 只读服务端写缓存树，push 面绝不读共享缓存目录）；刷新失败仅 warn
/// 不阻塞主循环。
pub(crate) async fn run_daemon_with(
    client: reqwest::Client,
    base: reqwest::Url,
    dir: &Path,
    scope: &str,
    debounce_ms: u64,
    pull_secs: u64,
    shared: Option<SharedCacheRefresher>,
) -> Result<()> {
    use notify::RecursiveMode;
    use notify_debouncer_full::{DebounceEventResult, new_debouncer};

    // watch 根取 canonical 路径：notify（FSEvents/inotify）以 canonical 形式
    // 回报事件路径（macOS 上 /var → /private/var 等 symlink 场景），
    // 非 canonical 的根会导致 strip_prefix 全部落空
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());

    // notify(debounce) → unbounded channel → select 循环（回调在 notify 线程，
    // sync send 不需要 runtime）
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut debouncer = new_debouncer(
        Duration::from_millis(debounce_ms.max(1)),
        None,
        move |events: DebounceEventResult| {
            if let Ok(events) = events {
                let _ = tx.send(events);
            }
        },
    )
    .context("init file watcher (notify)")?;
    debouncer
        .watch(dir.as_path(), RecursiveMode::Recursive)
        .with_context(|| format!("watch {}", dir.display()))?;

    let mut pull = tokio::time::interval(Duration::from_secs(pull_secs.max(1)));
    pull.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // 初始全量对齐（watcher 注册之后执行：注册前的存量变更由扫描覆盖，
    // 注册后的新事件由 notify 捕获，两者无缝——否则启动瞬间的写入会丢失）。
    // 顺序必须**先 pull 后 push**：pull 自带完整时间仲裁（服务端新 → 写盘本地，
    // 随后 push 因内容相同 NoChange；本地新 → kept_local，随后 push 扫描恰好
    // 把本地新内容推上去 = 新者胜）。先 push 会让离线机器的旧文件在 pull
    // 仲裁之前盲推覆盖服务端较新条目（评审 C1）。
    if let Err(e) = pull_once(&client, &base, &dir, scope).await {
        tracing::warn!(error = %e, "watch initial pull failed; retry next cycle");
    }
    match collect_synced_files(&dir) {
        Ok(rels) => {
            for rel in rels {
                match push_file(&client, &base, &dir, scope, &rel).await {
                    Ok(_) => {}
                    Err(e) => tracing::warn!(rel = %rel, error = %e,
                        "watch initial push failed; will retry on next change"),
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "watch initial scan failed"),
    }
    // 初始 pull 已完成：重置 interval，避免首拍立即到期与刚才的 pull 重复
    pull.reset();

    // Task 5：共享缓存首轮（启动对齐之后、select 循环之前）——失败仅 warn，
    // 周期轮照常重试
    if let Some(sh) = shared.as_ref() {
        if let Err(e) =
            crate::cli::commands::pull::refresh_shared_cache(&client, &base, &sh.root, &sh.meta)
                .await
        {
            tracing::warn!(error = %e, "watch shared-cache refresh failed; retry next cycle");
        }
    }

    tracing::info!(dir = %dir.display(), scope = %scope,
        debounce_ms = debounce_ms, pull_secs = pull_secs,
        "lingtai watch started (push on change, pull on interval; ctrl-c to stop)");

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("lingtai watch: ctrl-c received; exiting");
                break;
            }
            _ = pull.tick() => {
                match pull_once(&client, &base, &dir, scope).await {
                    Ok(rep) if rep.written + rep.kept_local + rep.skipped_same > 0 => {
                        tracing::info!(?rep, "watch pull cycle");
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "watch pull failed; retry next cycle"),
                }
                // Task 5：pull 周期轮之后同款刷共享缓存（失败仅 warn 不阻塞）
                if let Some(sh) = shared.as_ref() {
                    if let Err(e) = crate::cli::commands::pull::refresh_shared_cache(
                        &client, &base, &sh.root, &sh.meta).await {
                        tracing::warn!(error = %e, "watch shared-cache refresh failed; retry next cycle");
                    }
                }
            }
            Some(events) = rx.recv() => {
                for ev in events {
                    push_notify_event(&client, &base, &dir, scope, &ev.event).await;
                }
            }
        }
    }
    Ok(())
}

/// notify 事件 → 逐路径 push（删除不传播：Remove 事件跳过；映射规则在
/// push_file 内返回 SkippedIgnore）。
async fn push_notify_event(
    client: &reqwest::Client,
    base: &reqwest::Url,
    dir: &Path,
    scope: &str,
    ev: &notify::Event,
) {
    use notify::EventKind;
    if matches!(ev.kind, EventKind::Remove(_)) {
        return; // 删除不传播（README 注明）
    }
    for path in &ev.paths {
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(dir) else {
            continue;
        };
        let rel = rel
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        match push_file(client, base, dir, scope, &rel).await {
            Ok(PushOutcome::Uploaded) => {}
            Ok(PushOutcome::NoChange) => {}
            Ok(PushOutcome::SkippedStale) => {}
            Ok(PushOutcome::SkippedIgnore) => {}
            Err(e) => {
                tracing::warn!(rel = %rel, error = %e, "watch push failed; will retry on next change")
            }
        }
    }
}

/// 递归收集 dir 下所有同步映射内的 .md 相对路径（初始对齐扫描；
/// is_synced_rel 之外的路径不进列表）。
fn collect_synced_files(dir: &Path) -> Result<Vec<String>> {
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> anyhow::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path.extension().is_some_and(|e| e == "md") {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut paths = Vec::new();
    walk(dir, &mut paths)?;
    Ok(paths
        .into_iter()
        .filter_map(|p| {
            let rel = p.strip_prefix(dir).ok()?.to_string_lossy().into_owned();
            let rel = rel.replace(std::path::MAIN_SEPARATOR, "/");
            is_synced_rel(&rel).then_some(rel)
        })
        .collect())
}

/// 文件 mtime → epoch 秒。
fn file_mtime(path: &Path) -> Result<f64> {
    let t = std::fs::metadata(path)
        .with_context(|| format!("stat {}", path.display()))?
        .modified()
        .with_context(|| format!("mtime of {}", path.display()))?;
    Ok(t.duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64())
}

/// 写文件（建父目录；rel 已过 is_safe_rel 校验）。
fn write_file(path: &Path, body: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建目录 {}", parent.display()))?;
    }
    std::fs::write(path, body).with_context(|| format!("写 {}", path.display()))
}

/// watch 子命令入口：解析服务端地址与目录后进 [`run_daemon_with`]。
/// 目录解析：`--dir` > settings `[client] memory_dir`；两者皆空 → 报错退出。
pub fn execute(args: WatchArgs) -> Result<()> {
    let WatchArgs {
        dir,
        debounce_ms,
        pull_secs,
        config,
    } = args;
    let c = crate::config::settings::resolve_client(config.as_deref())?;
    let dir = match dir {
        Some(d) => d,
        None if !c.memory_dir.trim().is_empty() => std::path::PathBuf::from(&c.memory_dir),
        None => bail!(
            "未指定同步目录：--dir <path> 或先配置 `lingtai config set memory_dir <path>` \
             （[client] memory_dir，建议与 Claude Code 的 autoMemoryDirectory 指向同一目录）"
        ),
    };
    let scope = c.watch_scope.clone();
    let base = reqwest::Url::parse(&c.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", c.server_url))?;
    // [client] auth_token（LINGTAI_TOKEN env 优先）经 default_headers
    // 注入 push/pull 全部请求；未配置 = 不发送（鉴权关闭态现状兼容）
    let client = lingtai_llm::http::lingtai_client()
        .timeout(HTTP_TIMEOUT)
        .default_headers(lingtai_mcp::auth_headers(c.effective_auth_token()))
        .build()
        .context("构造 HTTP 客户端失败")?;
    // spec Part C：[client] shared_cache_dir 显式非空 → 叠加启用（serde 缺省
    // 空串 = 未配置，零漂移）
    let shared = if c.shared_cache_dir.trim().is_empty() {
        None
    } else {
        Some(crate::cli::commands::watch::SharedCacheRefresher {
            root: std::path::PathBuf::from(c.shared_cache_dir.trim()),
            meta: crate::cli::commands::pull::PullMeta {
                generated_at: chrono::Utc::now().to_rfc3339(),
                server_url: c.server_url.clone(),
                identity: c.default_user.clone(),
            },
        })
    };
    println!(
        "{}",
        ctf(
            "watch.banner",
            &[
                ("dir", &dir.display().to_string()),
                ("base", base.as_str()),
                ("scope", &scope),
                ("debounce", &debounce_ms.to_string()),
                ("pull", &pull_secs.to_string()),
                (
                    "shared",
                    &if shared.is_some() {
                        ct("watch.shared_on")
                    } else {
                        ct("watch.shared_off")
                    }
                ),
            ],
        )
    );
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_daemon_with(
        client,
        base,
        &dir,
        &scope,
        debounce_ms,
        pull_secs,
        shared,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_memory::Lingtai;
    use lingtai_server::{AppState, build_router, build_router_with_auth};
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
    use std::sync::Arc;

    /// 测试目录守卫（T-C3 TMPDIR 泄漏修复）：本模块的 serve 任务持有
    /// `Arc<Lingtai>` 常驻、daemon 对 memdir 的写也是 abort 后异步收尾，
    /// TempDir 的一次性 remove_dir_all 撞上在途写就静默失败（实测 macOS
    /// ENOTEMPTY，整目录漏进 TMPDIR）。drop 改为小步重试清理（与
    /// lingtai-server 集成测试同款；tantivy 自家测试同样等待池线程收尾）。
    struct DataDir {
        inner: Option<tempfile::TempDir>,
    }

    impl DataDir {
        fn new() -> DataDir {
            DataDir {
                inner: Some(tempfile::tempdir().unwrap()),
            }
        }

        fn path(&self) -> &std::path::Path {
            self.inner.as_ref().unwrap().path()
        }
    }

    impl Drop for DataDir {
        fn drop(&mut self) {
            let p = self.inner.take().unwrap().keep();
            for attempt in 0..40 {
                match std::fs::remove_dir_all(&p) {
                    Ok(()) => return,
                    Err(e) if attempt == 39 => {
                        eprintln!("DataDir 清理 40 次重试后仍失败（{e}）：{p:?}")
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(25)),
                }
            }
        }
    }

    /// 测试 HTTP 客户端：显式 `.no_proxy()`——本模块 serve 全部是本机
    /// 127.0.0.1:0 临时端口，回环直连才是正路；缺省构建会走 reqwest 的
    /// 系统代理发现（macOS SystemConfiguration，Clash 等设了系统代理即
    /// 命中），进程首个 client 构建实测 13-15s 同步阻塞，且该阻塞发生在
    /// daemon 任务内（current-thread runtime）会连带饿死测试自身的
    /// deadline 轮询（2026-11-26 插桩判别，M49 后全量态连红根因之一）。
    fn http() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .no_proxy()
            .build()
            .unwrap()
    }

    /// 起真 listener serve（watch 生产路径走 reqwest 真实 HTTP；doctor/generate 同款
    /// 先例）于 127.0.0.1:0，返回根地址。
    async fn spawn_serve(lt: Arc<Lingtai>) -> reqwest::Url {
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router(AppState {
            system_config: Default::default(),
            lt,
            governance: lingtai_server::governance::GovernanceGate::default(),
            session_summary: lingtai_server::session_summary::GenState::default(),
            mcp: MemServer {
                backend,
                default_scope: "personal:default".into(),
                skills_supply: true,
            },
            ldap: None,
            ldap_verifier: None,
            rate_limiter: None,
            auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
            oauth: None,
            metrics: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        reqwest::Url::parse(&format!("http://{addr}")).unwrap()
    }

    /// 播种一条 active 文件记忆（sources 指定 rel）。
    async fn seed_file_memory(lt: &Lingtai, rel: &str, body: &str) -> lingtai_types::model::Memory {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("播种标题".into()),
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![AUTO_TAG.into()],
            sources: vec![source_of(rel)],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap()
    }

    /// 写文件（建父目录）。
    fn write_file(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    fn read_file(dir: &Path, rel: &str) -> String {
        std::fs::read_to_string(dir.join(rel)).unwrap()
    }

    const SCOPE: &str = "personal:hjx";

    // ---- push_file ----

    #[tokio::test]
    async fn push_file_uploads_memories_md_with_title_and_body() {
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        write_file(
            memdir.path(),
            "memories/x.md",
            "# 文件标题甲\n\n正文第一段。\n",
        );
        let out = push_file(&http(), &base, memdir.path(), SCOPE, "memories/x.md")
            .await
            .unwrap();
        assert_eq!(out, PushOutcome::Uploaded);

        let ids = lt
            .store
            .memories_by_source("lt:file:memories/x.md")
            .await
            .unwrap();
        assert_eq!(ids.len(), 1, "应恰一条条目");
        let m = lt.get(&ids[0]).await.unwrap().unwrap();
        assert_eq!(m.type_, MemoryType::Episodic);
        assert_eq!(m.status, MemoryStatus::Active);
        assert_eq!(m.scope, SCOPE);
        assert_eq!(m.title.as_deref(), Some("文件标题甲"));
        assert_eq!(
            m.body, "# 文件标题甲\n\n正文第一段。\n",
            "body 应为全文原样"
        );
        assert_eq!(m.tags, vec![AUTO_TAG.to_string()]);
    }

    /// M8-T2：watch 的 HTTP 客户端按 `[client] auth_token` 注入凭证
    /// （execute 侧 default_headers）——鉴权开启的 serve 带凭证通过，
    /// 无凭证客户端 401 → Err。
    #[tokio::test]
    async fn push_carries_auth_token_against_authed_serve() {
        const TOK: &str = "tok-watch-m8";
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let backend = Arc::new(DirectBackend::new(Arc::clone(&lt), SCOPE, "default", None));
        let app = build_router_with_auth(
            AppState {
                system_config: Default::default(),
                lt,
                governance: lingtai_server::governance::GovernanceGate::default(),
                session_summary: lingtai_server::session_summary::GenState::default(),
                mcp: MemServer {
                    backend,
                    default_scope: SCOPE.into(),
                    skills_supply: true,
                },
                ldap: None,
                ldap_verifier: None,
                rate_limiter: None,
                auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
                oauth: None,
                metrics: None,
            },
            Some(TOK.into()),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = reqwest::Url::parse(&format!("http://{addr}")).unwrap();

        // 与 execute 同款构造：no_proxy（自有面直连）+ timeout + default_headers
        let authed = lingtai_llm::http::lingtai_client()
            .timeout(HTTP_TIMEOUT)
            .default_headers(lingtai_mcp::auth_headers(Some(TOK)))
            .build()
            .unwrap();
        write_file(
            memdir.path(),
            "memories/auth.md",
            "# 鉴权同步\n\n带 token 的推送正文。\n",
        );
        assert_eq!(
            push_file(&authed, &base, memdir.path(), SCOPE, "memories/auth.md")
                .await
                .unwrap(),
            PushOutcome::Uploaded,
            "带 token 应照常上传"
        );
        // 无凭证客户端 → 401 → Err
        write_file(
            memdir.path(),
            "memories/bare.md",
            "# 裸推\n\n无凭证推送正文。\n",
        );
        let err = push_file(&http(), &base, memdir.path(), SCOPE, "memories/bare.md").await;
        assert!(err.is_err(), "无凭证 push 必须失败（401）");
    }

    #[tokio::test]
    async fn push_file_ignores_root_memory_md_and_other_paths() {
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        let client = http();

        write_file(memdir.path(), "MEMORY.md", "# 根索引\n内容\n");
        write_file(memdir.path(), "notes/y.md", "# 笔记\n内容\n");
        write_file(memdir.path(), "memories/keep.md", "# 保留\n有效内容\n");

        assert_eq!(
            push_file(&client, &base, memdir.path(), SCOPE, "MEMORY.md")
                .await
                .unwrap(),
            PushOutcome::SkippedIgnore,
            "根 MEMORY.md 必须忽略（R-M2-11）"
        );
        assert_eq!(
            push_file(&client, &base, memdir.path(), SCOPE, "notes/y.md")
                .await
                .unwrap(),
            PushOutcome::SkippedIgnore,
            "非 memories/ 前缀必须忽略（R-M2-11）"
        );
        // 忽略即无请求生效：库里只有第 3 个合法路径的条目
        assert_eq!(
            push_file(&client, &base, memdir.path(), SCOPE, "memories/keep.md")
                .await
                .unwrap(),
            PushOutcome::Uploaded
        );
        assert_eq!(
            lt.store
                .list_memories(None, None, None, None, None, 100, 0)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn push_file_nochange_when_content_identical() {
        // 防回环 push 侧：两侧内容相同 → 不上传，服务端 modified_at 不动
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        let client = http();

        write_file(memdir.path(), "memories/same.md", "# 同文\n内容一致\n");
        assert_eq!(
            push_file(&client, &base, memdir.path(), SCOPE, "memories/same.md")
                .await
                .unwrap(),
            PushOutcome::Uploaded
        );
        let id = lt
            .store
            .memories_by_source("lt:file:memories/same.md")
            .await
            .unwrap()[0]
            .clone();
        let before = lt.get(&id).await.unwrap().unwrap().modified_at;

        assert_eq!(
            push_file(&client, &base, memdir.path(), SCOPE, "memories/same.md")
                .await
                .unwrap(),
            PushOutcome::NoChange,
            "内容相同必须 no-op（R-M2-12）"
        );
        let after = lt.get(&id).await.unwrap().unwrap().modified_at;
        assert_eq!(before, after, "NoChange 不得推高服务端 modified_at");
        assert_eq!(
            lt.versions_of(&id).await.unwrap().len(),
            0,
            "NoChange 不得留版本快照"
        );
    }

    #[tokio::test]
    async fn push_file_title_falls_back_to_stem() {
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        write_file(
            memdir.path(),
            "memories/no-heading.md",
            "没有标题行的正文。\n",
        );
        push_file(
            &http(),
            &base,
            memdir.path(),
            SCOPE,
            "memories/no-heading.md",
        )
        .await
        .unwrap();
        let id = lt
            .store
            .memories_by_source("lt:file:memories/no-heading.md")
            .await
            .unwrap()[0]
            .clone();
        let m = lt.get(&id).await.unwrap().unwrap();
        assert_eq!(m.title.as_deref(), Some("no-heading"), "无 # 标题用 stem");
    }

    // ---- push 侧时间仲裁（C1：与 pull 的新者胜对称） ----

    #[tokio::test]
    async fn push_file_skips_when_server_entry_newer() {
        // 本地旧（mtime T1）+ 服务端新（modified_at T2 > T1）且内容不同
        // → SkippedStale：不上传，服务端 body/modified_at 不动
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        let client = http();

        write_file(memdir.path(), "memories/stale.md", "本地过时旧内容\n");
        std::thread::sleep(Duration::from_millis(30));
        let m = seed_file_memory(&lt, "memories/stale.md", "服务端较新的正文内容").await;

        let out = push_file(&client, &base, memdir.path(), SCOPE, "memories/stale.md")
            .await
            .unwrap();
        assert_eq!(
            out,
            PushOutcome::SkippedStale,
            "服务端较新时本地输，跳过上传"
        );
        let m2 = lt.get(&m.id).await.unwrap().unwrap();
        assert_eq!(
            m2.body, "服务端较新的正文内容",
            "服务端 body 不得被旧内容覆盖"
        );
        assert_eq!(
            m2.modified_at, m.modified_at,
            "不得产生假更新（modified_at 不动）"
        );
        assert_eq!(
            lt.versions_of(&m.id).await.unwrap().len(),
            0,
            "不得留版本快照"
        );
    }

    #[tokio::test]
    async fn push_file_uploads_when_local_file_newer_than_entry() {
        // 反向（新者胜）：条目旧（T1）+ 本地文件新（mtime T3 > T1）内容不同
        // → 照常 Uploaded
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        let m = seed_file_memory(&lt, "memories/local-new.md", "服务端过时的旧正文").await;
        std::thread::sleep(Duration::from_millis(30));
        write_file(
            memdir.path(),
            "memories/local-new.md",
            "本地较新的编辑内容\n",
        );

        let out = push_file(
            &http(),
            &base,
            memdir.path(),
            SCOPE,
            "memories/local-new.md",
        )
        .await
        .unwrap();
        assert_eq!(out, PushOutcome::Uploaded, "本地较新时应照常上传");
        let m2 = lt.get(&m.id).await.unwrap().unwrap();
        assert_eq!(m2.body, "本地较新的编辑内容\n", "新者（本地）应胜出");
    }

    #[tokio::test]
    async fn push_file_server_side_stale_guard_warns_and_keeps_server() {
        // R-M2-15 服务端终审仲裁的客户端行为：条目不在客户端列表窗口内
        // （此处以不同 scope 模拟 LIST_LIMIT 截断后的盲推——客户端查不到
        // 既有条目而无条件 POST）→ 服务端 skipped_stale=true 拒更新 →
        // 客户端 warn「服务端较新已保留」并返回 SkippedStale：本地文件
        // 不动（绝不反向写盘），等服务端内容经下一轮 pull 落盘
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        let client = http();

        // 本地旧文件（mtime T1）→ sleep → 服务端较新条目（modified_at T2 > T1，
        // scope 与客户端查询不同 → 客户端 scoped 列表看不到，触发盲推路径）
        write_file(memdir.path(), "memories/hidden.md", "本地过时的旧正文\n");
        std::thread::sleep(Duration::from_millis(30));
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:other".into(),
            title: Some("他机新标题".into()),
            body: "他机已推送的新正文".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![AUTO_TAG.into()],
            sources: vec![source_of("memories/hidden.md")],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();

        let out = push_file(&client, &base, memdir.path(), SCOPE, "memories/hidden.md")
            .await
            .unwrap();
        assert_eq!(
            out,
            PushOutcome::SkippedStale,
            "服务端 skipped_stale=true 应映射为 SkippedStale（warn 后跳过）"
        );
        // 本地文件不动：push 绝不反向写盘，等服务端内容经 pull 落盘
        assert_eq!(
            read_file(memdir.path(), "memories/hidden.md"),
            "本地过时的旧正文\n"
        );
        // 服务端条目保持他机的新内容（未被盲推的旧内容覆盖）
        let ids = lt
            .store
            .memories_by_source("lt:file:memories/hidden.md")
            .await
            .unwrap();
        let m = lt.get(&ids[0]).await.unwrap().unwrap();
        assert_eq!(m.body, "他机已推送的新正文");
    }

    // ---- pull_once ----

    #[tokio::test]
    async fn pull_writes_when_server_newer_and_local_missing() {
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        // 本地不存在 → 视为旧 → 写盘（含 create_dir_all：memories/ 目录尚不存在）
        let a = seed_file_memory(&lt, "memories/a.md", "服务端较新的 a 正文").await;
        // 本地旧：文件 mtime T1 < 条目 modified_at T2
        write_file(memdir.path(), "memories/b.md", "本地旧 b 正文");
        std::thread::sleep(Duration::from_millis(20));
        let b = seed_file_memory(&lt, "memories/b.md", "服务端较新的 b 正文").await;

        let rep = pull_once(&http(), &base, memdir.path(), SCOPE)
            .await
            .unwrap();
        assert_eq!(rep.entries, 2, "两条 lt:file: 条目");
        assert_eq!(rep.written, 2, "本地缺失与服务端较新均应写盘");
        assert_eq!(rep.skipped_same, 0);
        assert_eq!(rep.kept_local, 0);
        assert_eq!(
            read_file(memdir.path(), "memories/a.md"),
            "服务端较新的 a 正文"
        );
        assert_eq!(
            read_file(memdir.path(), "memories/b.md"),
            "服务端较新的 b 正文"
        );
        let _ = a;
        let _ = b;
    }

    #[tokio::test]
    async fn pull_keeps_local_when_file_newer() {
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        // 条目 T2 → sleep → 本地文件 mtime T3 > T2 且内容不同 → 本地胜
        seed_file_memory(&lt, "memories/local.md", "服务端旧正文").await;
        std::thread::sleep(Duration::from_millis(20));
        write_file(memdir.path(), "memories/local.md", "本地更新的正文");

        let rep = pull_once(&http(), &base, memdir.path(), SCOPE)
            .await
            .unwrap();
        assert_eq!(rep.kept_local, 1, "本地较新应保留本地");
        assert_eq!(rep.written, 0);
        assert_eq!(
            read_file(memdir.path(), "memories/local.md"),
            "本地更新的正文",
            "kept_local 不得写盘"
        );
    }

    #[tokio::test]
    async fn pull_skips_identical_without_touching_mtime() {
        // 防回环铁证：内容相同 → skipped_same 且文件 mtime 不变
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        seed_file_memory(&lt, "memories/same.md", "两侧一致的正文内容").await;
        // sleep 保证文件 mtime 晚于条目 modified_at——即便时间"更新"，
        // 内容相同也必须 no-op（内容比对优先于时间）
        std::thread::sleep(Duration::from_millis(20));
        write_file(memdir.path(), "memories/same.md", "两侧一致的正文内容");
        let mtime_before = std::fs::metadata(memdir.path().join("memories/same.md"))
            .unwrap()
            .modified()
            .unwrap();

        let rep = pull_once(&http(), &base, memdir.path(), SCOPE)
            .await
            .unwrap();
        assert_eq!(rep.skipped_same, 1);
        assert_eq!(rep.written, 0);
        assert_eq!(rep.kept_local, 0);
        let mtime_after = std::fs::metadata(memdir.path().join("memories/same.md"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            mtime_before, mtime_after,
            "内容相同绝不写盘——文件 mtime 必须不变（R-M2-12 铁则）"
        );
    }

    #[tokio::test]
    async fn pull_rejects_unsafe_rel_from_server() {
        // 服务端异常数据（sources 带 ../ 或绝对路径）不得越出 --dir
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        seed_file_memory(&lt, "../evil.md", "越界正文不得写盘").await;
        seed_file_memory(&lt, "/abs.md", "绝对路径不得写盘").await;

        let rep = pull_once(&http(), &base, memdir.path(), SCOPE)
            .await
            .unwrap();
        assert_eq!(rep.entries, 2);
        assert_eq!(rep.written, 0, "非安全 rel 一律跳过");
        assert!(!memdir.path().join("../evil.md").exists());
        assert!(!memdir.path().join("memories").exists(), "不得建任何目录");
    }

    // ---- daemon 冒烟 ----

    #[tokio::test]
    async fn daemon_smoke_pushes_new_file_to_serve() {
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        // 建 memories/ 目录本身也要先于 watcher 存在（notify 递归监听 dir 根）
        std::fs::create_dir_all(memdir.path().join("memories")).unwrap();
        let dir_buf = memdir.path().to_path_buf();
        let base_buf = base.clone();
        let daemon = tokio::spawn(async move {
            run_daemon_with(http(), base_buf, &dir_buf, SCOPE, 300, 1, None).await
        });

        write_file(
            memdir.path(),
            "memories/y.md",
            "# 守护标题\n守护正文内容。\n",
        );

        // deadline 120s（2026-11-29 三次宽容化：M86+M88 合并树全量并发下
        // 观测超 60s〔I/O 风暴×谓词栈叠加负载〕——沿本族 24→60 先例再翻倍；
        // 测的是收敛性非竞速，宽容不弱化断言语义。二次宽容化（2026-11-26）：本机 fseventsd 流注册延迟
        // 环境漂移——空目录实测 ~8s〔M44 时低载基线 2s〕，全量并行下
        // tantivy/tmpfile I/O 风暴进一步放大至 ~18-25s，24s 旧值必击穿；
        // 观测最差 25.9s × 2 余量定 60s。测的是收敛性非竞速，宽容不弱化
        // 断言语义）
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        loop {
            let ids = lt
                .store
                .memories_by_source("lt:file:memories/y.md")
                .await
                .unwrap();
            if !ids.is_empty() {
                let m = lt.get(&ids[0]).await.unwrap().unwrap();
                assert_eq!(m.body, "# 守护标题\n守护正文内容。\n");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "daemon 应在 deadline 内把新文件推到服务端"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        daemon.abort();
    }

    /// C1 回归（评审复现场景）：机器 B 离线期间 A 已推新内容（条目 T2），
    /// B 本地是旧文件（mtime T1 < T2）。B 启动 watch 的初始对齐必须
    /// "时间新者胜"——服务端保持新内容、本地旧文件被 pull 更新，
    /// 绝不允许旧内容盲推覆盖服务端。
    #[tokio::test]
    async fn daemon_initial_alignment_server_newer_wins() {
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        // 本地旧文件（mtime T1）→ sleep → 服务端较新条目（modified_at T2 > T1）
        write_file(
            memdir.path(),
            "memories/stale.md",
            "本地旧内容（离线期间的过时版本）\n",
        );
        std::thread::sleep(Duration::from_millis(30));
        let m = seed_file_memory(&lt, "memories/stale.md", "服务端新内容（他机已推送）").await;
        let server_modified_before = m.modified_at.clone();

        std::fs::create_dir_all(memdir.path().join("memories")).unwrap();
        let dir_buf = memdir.path().to_path_buf();
        let base_buf = base.clone();
        let daemon = tokio::spawn(async move {
            run_daemon_with(http(), base_buf, &dir_buf, SCOPE, 300, 1, None).await
        });

        // deadline 120s（2026-11-29 三次宽容化，同 daemon_smoke——合并树全量
        // 并发下观测超 60s。二次宽容化（2026-11-26），同 daemon_smoke：fseventsd
        // 流注册延迟环境漂移——全量并行下观测最差 25.9s，24s 旧值必击穿，
        // 60s = 观测最差 × 2 余量；测的是收敛性非竞速，宽容不弱化断言语义）
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        loop {
            if read_file(memdir.path(), "memories/stale.md").contains("服务端新内容") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "初始对齐应把服务端较新内容写回本地旧文件"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // 服务端终态：body 仍为新内容、modified_at 未被旧内容盲推推高
        let m2 = lt.get(&m.id).await.unwrap().unwrap();
        assert_eq!(
            m2.body, "服务端新内容（他机已推送）",
            "初始对齐绝不允许本地旧内容覆盖服务端较新条目（C1）"
        );
        assert_eq!(
            m2.modified_at, server_modified_before,
            "旧内容不得产生假更新（modified_at 不得前进）"
        );
        daemon.abort();
    }

    #[tokio::test]
    async fn pull_paginates_beyond_first_page() {
        // T-B5（T10-M2）：pull 用 offset 分页拉全量——首页 200 条之后的
        // `lt:file:` 条目也必须拉到（此前单页截断会漏同步）。
        // 列表按 modified_at DESC：先插目标条目再垫 200 条填充，使其恰好
        // 落在第二页第 201 位。
        let data = DataDir::new();
        let memdir = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;

        let target = seed_file_memory(&lt, "memories/far.md", "第二页的目标条目正文").await;
        let mut filler = NewMemory {
            type_: MemoryType::Episodic,
            scope: SCOPE.into(),
            title: None,
            body: String::new(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        for i in 0..LIST_LIMIT {
            filler.body = format!("同 scope 填充条目 #{i}（无 lt:file 来源，不参与同步）");
            // 直插 store（列表端点纯 SQL，不走索引/嵌入——200 条播种提速）
            lt.store.add_memory(&filler).await.unwrap();
        }
        assert_eq!(
            lt.store
                .list_memories(
                    None,
                    Some(&MemoryStatus::Active),
                    Some(&[SCOPE.to_string()][..]),
                    None,
                    None,
                    u32::MAX,
                    0,
                )
                .await
                .unwrap()
                .len(),
            LIST_LIMIT + 1
        );

        let rep = pull_once(&http(), &base, memdir.path(), SCOPE)
            .await
            .unwrap();
        assert_eq!(rep.entries, 1, "唯一 lt:file: 条目必须被分页拉到");
        assert_eq!(rep.written, 1, "本地缺失 → 写盘");
        assert_eq!(
            read_file(memdir.path(), "memories/far.md"),
            "第二页的目标条目正文"
        );
        let _ = target;
    }

    // ---- M4-A4（FU-B 递延清偿）：list_all_active 翻页轮数封顶 ----

    /// 最小合法 Dto（id 由调用方指定，仅用于翻页/判重逻辑）。
    fn dto(id: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: "episodic".into(),
            scope: SCOPE.into(),
            title: None,
            body: format!("body of {id}"),
            confidence: 0.5,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-01-01T00:00:00Z".into(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            extracted_ids: None,
        }
    }

    /// 起「忽略 offset 的旧/异常服务端」于 127.0.0.1:0：
    /// `mode = "repeat"` 无论 offset 原样吐回同一整页；`mode = "endless"`
    /// 按 offset 生成互异整页（同页判重永不触发，专测轮数封顶）。
    async fn spawn_degenerate_list_server(mode: &'static str) -> reqwest::Url {
        let app = axum::Router::new().route(
            "/api/memories",
            axum::routing::get(
                move |q: axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    let offset = q
                        .get("offset")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    let page: Vec<MemoryDto> = match mode {
                        "repeat" => (0..LIST_LIMIT).map(|i| dto(&format!("dup-{i:04}"))).collect(),
                        _ => (0..LIST_LIMIT)
                            .map(|i| dto(&format!("cap-{offset:08}-{i:04}")))
                            .collect(),
                    };
                    axum::Json(page)
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        reqwest::Url::parse(&format!("http://{addr}")).unwrap()
    }

    /// 忽略 offset 且原样吐回同一整页的服务端 → 同页重复即停：恰拉一页，
    /// 重复项不混入，绝不允许无限翻页（无封顶的旧实现会在此永不返回）。
    #[tokio::test]
    async fn list_all_stops_on_same_page_repeat() {
        let base = spawn_degenerate_list_server("repeat").await;
        let entries = tokio::time::timeout(
            Duration::from_secs(10),
            list_all_active(&http(), &base, Some(SCOPE)),
        )
        .await
        .expect("同页重复必须有限返回，不得无限翻页")
        .unwrap();
        assert_eq!(entries.len(), LIST_LIMIT, "判停后恰一页，无重复项混入");
        assert!(
            entries.iter().all(|m| m.id.starts_with("dup-")),
            "应保留首页条目：{:?}..",
            entries.first().map(|m| &m.id)
        );
    }

    /// 每页互异且恒满页的服务端（判重不触发）→ 轮数封顶兜底：至多
    /// 32 轮 × 200 条即停（无封顶的旧实现会在此永不返回）。
    #[tokio::test]
    async fn list_all_caps_rounds_against_endless_full_pages() {
        let base = spawn_degenerate_list_server("endless").await;
        let entries = tokio::time::timeout(
            Duration::from_secs(10),
            list_all_active(&http(), &base, Some(SCOPE)),
        )
        .await
        .expect("恒满页也必须封顶返回，不得无限翻页")
        .unwrap();
        assert_eq!(
            entries.len(),
            32 * LIST_LIMIT,
            "封顶 32 轮即停（{} 条），实际 {}",
            32 * LIST_LIMIT,
            entries.len()
        );
        // 拉到的页序完整：offset 0..=31 每页首条都在
        for page in 0..32 {
            assert!(
                entries
                    .iter()
                    .any(|m| m.id == format!("cap-{:08}-0000", page * LIST_LIMIT)),
                "第 {page} 页首条应已拉到"
            );
        }
    }

    /// Task1（OKF 兜底）：scope=None 不带 scope 参数 → 跨全部 scope 返回
    /// （personal + team 都回，服务端无鉴权态无行级收口）；Some(x) 现行为零漂移。
    #[tokio::test]
    async fn list_all_active_none_scope_spans_all_scopes() {
        let data = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        // 播种：personal 1 条 + team 1 条（复用 seed_file_memory 的 scope 参数化——
        // 其 scope 硬编码 personal:hjx，本测试直接用 lt.add 播 team 条）
        lt.add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "team:eng".into(),
            title: Some("t".into()),
            // brief 原文 "b" 触发 core 校验（semantic body ≥10 字符），
            // 等价放宽为 10 字符——类型与断言均按 brief 逐字保留
            body: "b".repeat(10),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();
        seed_file_memory(&lt, "memories/a.md", "x").await;
        let client = http();
        let all = list_all_active(&client, &base, None).await.unwrap();
        assert_eq!(all.len(), 2, "无 scope 应跨 personal+team 全量");
        let one = list_all_active(&client, &base, Some(SCOPE)).await.unwrap();
        assert_eq!(one.len(), 1, "Some(scope) 仍按 scope 过滤（零漂移）");
    }

    // ---- 纯函数 ----

    #[test]
    fn is_synced_rel_only_memories_md() {
        assert!(is_synced_rel("memories/x.md"));
        assert!(is_synced_rel("memories/sub/deep/y.md"));
        assert!(!is_synced_rel("MEMORY.md"), "根 MEMORY.md 忽略（R-M2-11）");
        assert!(!is_synced_rel("memories/x.txt"));
        assert!(!is_synced_rel("notes/x.md"));
        assert!(!is_synced_rel("memories/"), "目录本身不同步");
    }

    #[test]
    fn title_of_prefers_first_heading() {
        assert_eq!(
            title_of("前言\n# 首个标题\n## 次级\n正文", "memories/x.md"),
            "首个标题"
        );
        assert_eq!(
            title_of("无标题正文", "memories/no-heading.md"),
            "no-heading"
        );
    }
}
