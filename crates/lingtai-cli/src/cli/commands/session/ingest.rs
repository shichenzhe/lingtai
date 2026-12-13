//! session ingest 子命令（spec §6，多 Agent 采集）：Agent
//! session 历史导入一等命令。CLI 是远程消费方——REST 调 serve 的
//! `POST /api/capture`
//! （kind=transcript，payload 带 `at` 时间保真），绝不直连 Store（铁则同
//! embed）。幂等可重放：同键 (owner, machine, session_id) DELETE+
//! INSERT，内容一致判 exact 无版本污染（重复导入安全，不做前置去重查询）。
//!
//! 服务端定位与凭证同 embed/generate 链：`resolve_client`
//! （`LINGTAI_URL` / `LINGTAI_TOKEN` env > `~/.lingtai/config.toml` > 默认/
//! 不发送）。`--dry-run` 走完整解析与脱敏（计数可见）但零请求。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::json;

use lingtai_ingest::adapter::{AgentAdapter, Role, SessionFile, registry};
use lingtai_ingest::extract::{
    IngestSegment, IngestStats, Redactor, machine_name, segment_session,
};

use crate::cli::args::IngestArgs;
use crate::cli::i18n::{ct, ctf};
use crate::config::settings::{resolve_client, resolve_vision};

/// 单请求整体超时（transcript 单段 ≤24k chars，够用）。
pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// 导入报告（stdout 一行摘要的数据面；`requests` = 实际 POST 数）。
#[derive(Debug, Default, PartialEq)]
pub struct ImportReport {
    pub sessions: usize,
    pub segments: usize,
    pub requests: usize,
    pub skipped_files: usize,
    pub redacted: BTreeMap<String, usize>,
    pub at_first: Option<String>,
    pub at_last: Option<String>,
    /// 内嵌图片描述成功数（additive——docs agent + `llm.vision` 在场
    /// 才非零，含缓存命中）。
    pub images_described: usize,
    /// 图片描述失败数（fail-open 原行保留）。
    pub images_failed: usize,
}

/// core ChatClient 的描述器包装（孤儿规则——trait 在
/// lingtai-ingest、ChatClient 在 lingtai-llm，消费侧直 impl 不合法，
/// newtype 一层桥接；ingest 仍零 core 依赖）。
struct VisionChatClient(lingtai_llm::ChatClient);

#[async_trait::async_trait]
impl lingtai_ingest::vision::ImageDescriber for VisionChatClient {
    async fn describe(&self, image_b64: &str, mime: &str) -> anyhow::Result<String> {
        self.0
            .complete_image(
                "你是图片描述器。用一到两句中文客观描述图片内容（含图中可见文字的转写），不要猜测图中没有的信息。",
                "描述这张图片。",
                image_b64,
                mime,
                512,
            )
            .await
    }
}

/// session ingest docs 图片描述注入（`run_import_with` 参数形态）。
/// `cfg` = `[llm.vision]`；`cache_dir` None → 缺省 `~/.lingtai/imgcache`
/// （原图 sha256 键，跨轮去重）。独立参数而非函数内读配置：
/// 测试注入 mock 端点 + tempdir 缓存（防真实家目录串扰），execute 侧
/// 经 [`crate::config::settings::resolve_vision`] 解析后传入。
#[derive(Clone, Copy)]
pub(crate) struct VisionCtx<'a> {
    pub cfg: &'a lingtai_llm::ChatCfg,
    pub cache_dir: Option<&'a Path>,
    /// session 图像原料落盘目录（M102；缺省 `~/.lingtai/imgraw`）。
    pub raw_dir: Option<&'a Path>,
}

/// 图片描述栈：配了 `[llm.vision]` 才在场（配置无效 warn 后跳过不阻断）。
/// docs 内嵌 md 图与 session JSONL 占位行两面共用——会话结束 hook 的投递
/// 与 `session ingest` 写同一批行，这一步必须一致。
pub(crate) struct VisionStack {
    chat: VisionChatClient,
    cache: lingtai_ingest::vision::ImgDescCache,
    /// session 图像原料落盘目录。
    raw_dir: PathBuf,
}

fn home_subdir(name: &str) -> PathBuf {
    dirs::home_dir()
        .map(|h| h.join(".lingtai").join(name))
        .unwrap_or_else(|| PathBuf::from(".lingtai").join(name))
}

impl VisionStack {
    pub(crate) fn new(v: &VisionCtx<'_>) -> Option<Self> {
        let chat = match lingtai_llm::ChatClient::new(v.cfg) {
            Ok(c) => VisionChatClient(c),
            Err(e) => {
                tracing::warn!(error = %e, "llm.vision 配置无效，图片识别跳过");
                return None;
            }
        };
        let cache = lingtai_ingest::vision::ImgDescCache::new(
            v.cache_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home_subdir("imgcache")),
        );
        let raw_dir = v
            .raw_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home_subdir("imgraw"));
        Some(Self {
            chat,
            cache,
            raw_dir,
        })
    }

    /// session JSONL 的占位行回填（原料经 RawSegment.images 回流），返回
    /// （描述成功数, 失败数）；全链 fail-open。
    pub(crate) async fn describe_session_images(
        &self,
        raws: &mut [lingtai_ingest::adapter::RawSegment],
    ) -> (usize, usize) {
        let (_dt, ok, fail) = lingtai_ingest::vision::backfill_session_images(
            raws,
            &self.raw_dir,
            Some(&self.chat),
            Some(&self.cache),
        )
        .await;
        (ok, fail)
    }

    /// docs 消息的占位行替换，返回（新文本, 成功数, 失败数）。
    pub(crate) async fn describe_md_images(
        &self,
        text: String,
        md_dir: &Path,
    ) -> (String, usize, usize) {
        lingtai_ingest::vision::describe_md_images(
            &text,
            md_dir,
            Some(&self.chat),
            Some(&self.cache),
        )
        .await
    }
}

/// ingest 子命令入口：解析服务端地址后走 [`run_import`]，stdout 打一行摘要。
pub fn execute(args: IngestArgs) -> Result<()> {
    let IngestArgs {
        agent,
        path,
        since,
        limit,
        dry_run,
        follow,
        follow_interval,
        config,
    } = args;
    let client = resolve_client(config.as_deref())?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    // [llm.vision]（文件不存在/无段 → None = 不做图片识别，零漂移）
    let vision = resolve_vision(config.as_deref())?;
    let rt = tokio::runtime::Runtime::new()?;
    if follow {
        // 持续采集：每轮开始时刻即下一轮的 --since 水位线
        println!(
            "{}",
            ctf(
                "ingest.follow.hint",
                &[("interval", &follow_interval.to_string())],
            )
        );
        let vision_ctx = vision.as_ref().map(|cfg| VisionCtx {
            cfg,
            cache_dir: None,
            raw_dir: None,
        });
        let agent_line = agent;
        return rt.block_on(follow_loop(
            &agent_line,
            path,
            since,
            limit,
            &base,
            auth.as_deref(),
            vision_ctx,
            std::time::Duration::from_secs(follow_interval),
            None,
            |rep| println!("{}", summary_line(rep, &agent_line, false)),
        ));
    }
    let ad = registry(&agent)?;
    let rep = rt.block_on(run_import_with(
        ad,
        path,
        since,
        limit,
        dry_run,
        &base,
        auth.as_deref(),
        vision.as_ref().map(|cfg| VisionCtx {
            cfg,
            cache_dir: None,
            raw_dir: None,
        }),
    ))?;
    println!("{}", summary_line(&rep, &agent, dry_run));
    Ok(())
}

/// 一行摘要（单次与 --follow 每轮共用）。`dry` 前缀只作用于单次模式。
fn summary_line(rep: &ImportReport, agent: &str, dry_run: bool) -> String {
    let red: Vec<String> = rep
        .redacted
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let dry = if dry_run {
        ct("ingest.dry")
    } else {
        String::new()
    };
    let mut summary = ctf(
        "ingest.summary",
        &[
            ("dry", &dry),
            ("agent", agent),
            ("sessions", &rep.sessions.to_string()),
            ("segments", &rep.segments.to_string()),
            ("requests", &rep.requests.to_string()),
            ("skipped", &rep.skipped_files.to_string()),
            ("first", rep.at_first.as_deref().unwrap_or("-")),
            ("last", rep.at_last.as_deref().unwrap_or("-")),
            ("red", &red.join(" ")),
        ],
    );
    // 图片描述计数仅非零时拼入（未配置 vision 的既有输出逐字节不变）
    if rep.images_described > 0 || rep.images_failed > 0 {
        summary.push_str(&ctf(
            "ingest.images",
            &[
                ("done", &rep.images_described.to_string()),
                ("fail", &rep.images_failed.to_string()),
            ],
        ));
    }
    summary
}

/// 段 → capture 请求体（ingest 与 session flush 共用；owner 不发送——
/// 服务端身份面）。
pub(crate) fn segment_body(machine: &str, seg: &IngestSegment) -> serde_json::Value {
    json!({
        "kind": "transcript",
        "payload": {
            "machine": machine,
            "project": seg.project,
            "session_id": seg.session_id,
            "agent": seg.agent,
            "content": seg.content,
            "at": seg.at,
        }
    })
}

/// 解析结果 → 段列表：时间过滤（时间戳非法或缺失的消息跳过——时间保真
/// 链断，不猜）→ 逐条脱敏 → 切段。图片描述由调用方在此之前做。
pub(crate) fn to_segments(
    ad: &dyn AgentAdapter,
    raws: Vec<lingtai_ingest::adapter::RawSegment>,
    redactor: &mut Redactor,
    st: &mut IngestStats,
) -> Vec<IngestSegment> {
    let mut out = Vec::new();
    for raw in raws {
        // (role, text, ts_raw) → (user, ts_raw, ts, text)；ts 非法/缺失的消息跳过
        // （时间保真链断——不猜，与 claude-code adapter 的 timestamp 必需口径一致）
        let msgs: Vec<_> = raw
            .messages
            .into_iter()
            .filter_map(|(role, text, ts_raw)| {
                let user = matches!(role, Role::User);
                let ts = chrono::DateTime::parse_from_rfc3339(&ts_raw)
                    .ok()?
                    .with_timezone(&chrono::Utc);
                Some((user, ts_raw, ts, text))
            })
            .collect();
        // 逐条脱敏 → RawMsg → 切段
        let msgs = msgs
            .into_iter()
            .map(|(user, ts_raw, ts, text)| lingtai_ingest::extract::RawMsg {
                user,
                ts_raw,
                ts,
                text: redactor.scrub(&text),
            })
            .collect::<Vec<_>>();
        st.messages += msgs.len();
        out.extend(segment_session(
            ad.agent(),
            &raw.project,
            &raw.session_key,
            msgs,
            st,
        ));
    }
    out
}

/// [`to_segments`] 的自带计数形态（没有图片描述这一步；session flush 用）。
/// 两个采集面（`session ingest`、会话结束 hook 的投递）共用的上送客户端：
/// 共享 http 构造器 + 同一超时 + 鉴权头。
pub(crate) fn capture_client(auth: Option<&str>) -> Result<reqwest::Client> {
    lingtai_llm::http::lingtai_client()
        .timeout(HTTP_TIMEOUT)
        .default_headers(lingtai_mcp::auth_headers(auth))
        .build()
        .context("构造 HTTP 客户端失败")
}

pub(crate) fn segments_of(
    ad: &dyn AgentAdapter,
    raws: Vec<lingtai_ingest::adapter::RawSegment>,
) -> (Vec<IngestSegment>, IngestStats) {
    let mut redactor = Redactor::new();
    let mut st = IngestStats::default();
    let segs = to_segments(ad, raws, &mut redactor, &mut st);
    st.segments = segs.len();
    st.redacted = redactor.hits.clone();
    (segs, st)
}

/// `--follow` 的持续采集循环：每轮 [`run_import_with`] 后把**本轮开始
/// 时刻**（RFC3339）作为下一轮的 `--since` 水位线——增量 = mtime 晚于
/// 上一轮开始时刻的文件；轮间休眠 `interval`，Ctrl-C 即退（休眠期打断，
/// 已完成轮次的写入幂等）。`rounds`：测试注入有限轮（None = 直到
/// Ctrl-C）。`on_report`：每轮摘要回调（execute 打 stdout，测试收集）。
#[allow(clippy::too_many_arguments)] // 与 run_import_with 同口径豁免
pub(crate) async fn follow_loop(
    agent: &str,
    path: Option<PathBuf>,
    since: Option<String>,
    limit: Option<usize>,
    base: &reqwest::Url,
    auth: Option<&str>,
    vision: Option<VisionCtx<'_>>,
    interval: std::time::Duration,
    rounds: Option<usize>,
    mut on_report: impl FnMut(&ImportReport),
) -> Result<()> {
    let ad = registry(agent)?;
    let mut watermark = since;
    let mut done = 0usize;
    loop {
        let round_start = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let rep = run_import_with(
            ad.clone(),
            path.clone(),
            watermark.clone(),
            limit,
            false,
            base,
            auth,
            vision,
        )
        .await?;
        on_report(&rep);
        watermark = Some(round_start);
        done += 1;
        if rounds.is_some_and(|r| done >= r) {
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = tokio::signal::ctrl_c() => { return Ok(()); }
        }
    }
}

/// 导入本体（execute 与测试共用）。`base` 为 serve 根；`auth` 可选鉴权
/// token（经 default_headers 注入）。execute 走 [`run_import_with`]
/// （注入 adapter 形态），本便捷形态仅测试消费——非测试构建免死代码告警。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn run_import(
    agent: &str,
    path: Option<PathBuf>,
    since: Option<String>,
    limit: Option<usize>,
    dry_run: bool,
    base: &reqwest::Url,
) -> Result<ImportReport> {
    let ad = registry(agent)?;
    run_import_with(ad, path, since, limit, dry_run, base, None, None).await
}

/// [`run_import`] 的 adapter 注入形态（execute 与测试共用；测试直接给
/// fixture root，不依赖默认根存在性）。`vision`：图片描述注入
/// （[`VisionCtx`]；None = 直通零漂移——既有调用面不变）。
#[allow(clippy::too_many_arguments)] // vision 一参超 7 上限（仓库既有口径）
pub(crate) async fn run_import_with(
    ad: std::sync::Arc<dyn AgentAdapter>,
    path: Option<PathBuf>,
    since: Option<String>,
    limit: Option<usize>,
    dry_run: bool,
    base: &reqwest::Url,
    auth: Option<&str>,
    vision: Option<VisionCtx<'_>>,
) -> Result<ImportReport> {
    // root 解析：--path（显式给的不存在 = 报错指路）> 默认根中存在者
    let roots: Vec<PathBuf> = match &path {
        Some(p) => {
            if !p.is_dir() {
                bail!(
                    "--path 目录不存在：{}（agent {} 默认根：{:?}）",
                    p.display(),
                    ad.agent(),
                    ad.default_roots()
                );
            }
            vec![p.clone()]
        }
        None => ad
            .default_roots()
            .into_iter()
            .filter(|r| r.is_dir())
            .collect(),
    };
    if roots.is_empty() {
        bail!(
            "agent {} 的默认扫描根不存在，用 --path <root> 指定（默认根：{:?}）",
            ad.agent(),
            ad.default_roots()
        );
    }
    let since_ts = match &since {
        Some(s) => Some(
            chrono::DateTime::parse_from_rfc3339(s)
                .map_err(|e| anyhow::anyhow!("--since 须 RFC3339，got {s:?}: {e}"))?
                .with_timezone(&chrono::Utc),
        ),
        None => None,
    };
    // 全精度（亚秒）：适配器的 since 过滤按文件 mtime 全量比较——
    // --follow 的水位线是纳秒级时刻
    let since_sys = since_ts.map(std::time::SystemTime::from);

    // 本地图片描述器（docs 内嵌 md 图与 session JSONL 占位行两面共用）——
    // 仅配置 `llm.vision` 时在场（未配置 → None，行为零漂移）
    let docs_vision = vision.as_ref().and_then(VisionStack::new);

    // 发现 + 解析 + 切段（文件级失败计 skipped 不阻断整轮）
    let mut files: Vec<SessionFile> = Vec::new();
    for r in &roots {
        files.extend(ad.list_sessions(r, since_sys)?);
    }
    if let Some(n) = limit {
        files.truncate(n);
    }
    let mut redactor = Redactor::new();
    let mut st = IngestStats::default();
    let mut all_segments: Vec<IngestSegment> = Vec::new();
    for f in &files {
        match ad.parse(f) {
            Ok(mut raws) => {
                st.files += 1;
                // session JSONL 占位行回填（非 docs agent：原料经
                // RawSegment.images 回流）——与 docs 同位（脱敏切段前），
                // 全链 fail-open
                if ad.agent() != "docs"
                    && let Some(v) = &docs_vision
                {
                    let (ok, fail) = v.describe_session_images(&mut raws).await;
                    st.images_described += ok;
                    st.images_failed += fail;
                }
                for mut raw in raws {
                    // docs 消息先过图片描述（占位行替换，fail-open 计数），
                    // 再进时间过滤/脱敏/切段——描述文本与原文走同一条后续链
                    if let Some(v) = &docs_vision {
                        let mut msgs = Vec::with_capacity(raw.messages.len());
                        for (role, text, ts) in raw.messages.drain(..) {
                            let (t2, ok, fail) = v
                                .describe_md_images(text, f.path.parent().unwrap_or(Path::new("")))
                                .await;
                            st.images_described += ok;
                            st.images_failed += fail;
                            msgs.push((role, t2, ts));
                        }
                        raw.messages = msgs;
                    }
                    all_segments.extend(to_segments(
                        ad.as_ref(),
                        vec![raw],
                        &mut redactor,
                        &mut st,
                    ));
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, file = %f.path.display(), "ingest: 解析失败跳过");
                st.skipped_files += 1;
            }
        }
    }
    st.segments = all_segments.len();
    st.redacted = redactor.hits.clone();
    let mut rep = ImportReport {
        sessions: files.len(),
        segments: st.segments,
        requests: 0,
        skipped_files: st.skipped_files,
        redacted: redactor
            .hits
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        at_first: all_segments.first().map(|s| s.at.clone()),
        at_last: all_segments.last().map(|s| s.at.clone()),
        images_described: st.images_described,
        images_failed: st.images_failed,
    };

    if dry_run {
        eprintln!("{st}");
        return Ok(rep);
    }

    // 落库：逐段 POST /api/capture（kind=transcript，payload 带 at；
    // owner 不发送——服务端身份面）
    let http = capture_client(auth)?;
    let machine = machine_name();
    let url = base.join("/api/capture").context("join /api/capture")?;
    for seg in &all_segments {
        let body = segment_body(&machine, seg);
        let resp = http
            .post(url.clone())
            .json(&body)
            .send()
            .await
            .with_context(|| format!("POST /api/capture（session {}）", seg.session_id))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            bail!(
                "POST /api/capture failed ({}) session {}: {status}: {text}",
                seg.agent,
                seg.session_id
            );
        }
        rep.requests += 1;
    }
    eprintln!("{st}");
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Claude Code 形状的最小 jsonl（两条有效消息 + 噪声）。
    const MINI: &str = r#"{"type":"queue-operation","timestamp":"2026-11-15T02:10:05.016Z"}
{"type":"user","timestamp":"2026-11-15T02:10:05.100Z","message":{"role":"user","content":"导入测试问题？"}}
{"type":"assistant","timestamp":"2026-11-15T02:10:09.500Z","message":{"role":"assistant","content":[{"type":"text","text":"导入测试回答。"}]}}
"#;

    fn fixture_root() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj-x");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sess-a.jsonl"), MINI).unwrap();
        dir
    }

    #[tokio::test]
    async fn dry_run_makes_no_requests_and_reports() {
        let root = fixture_root();
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap(); // 不可达也无妨：零请求
        let rep = run_import(
            "claude-code",
            Some(root.path().to_path_buf()),
            None,
            None,
            true,
            &base,
        )
        .await
        .unwrap();
        assert_eq!(rep.sessions, 1);
        assert_eq!(rep.segments, 1);
        assert_eq!(rep.requests, 0, "dry-run 零请求");
        assert_eq!(rep.at_first.as_deref(), Some("2026-11-15T02:10:05.100Z"));
    }

    /// 第二个会话文件（与 MINI 同形、内容不同——mtime 是增量判据）。
    const MINI_B: &str = r#"{"type":"queue-operation","timestamp":"2026-11-15T03:10:05.016Z"}
{"type":"user","timestamp":"2026-11-15T03:10:05.100Z","message":{"role":"user","content":"第二轮的问题？"}}
{"type":"assistant","timestamp":"2026-11-15T03:10:09.500Z","message":{"role":"assistant","content":[{"type":"text","text":"第二轮的回答。"}]}}
"#;

    /// --follow 的增量水位线：下一轮只看 mtime 晚于上一轮开始时刻的文件
    /// ——轮间新落的文件进下一轮，已导过的不再重发（幂等之外再省流量）。
    #[tokio::test]
    async fn follow_loop_imports_only_new_files_each_round() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(
                json!({"payload": {"session_id": "sess-a-w001"}}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        // 第二轮的新文件（宽松匹配：非 sess-a 的 capture 恰一次）
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let root = tempfile::tempdir().unwrap();
        let proj = root.path().join("proj-x");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sess-a.jsonl"), MINI).unwrap();
        let proj_path = proj.clone();
        let mut rounds = Vec::new();
        follow_loop(
            "claude-code",
            Some(root.path().to_path_buf()),
            None,
            None,
            &reqwest::Url::parse(&server.uri()).unwrap(),
            None,
            None,
            std::time::Duration::ZERO,
            Some(2),
            |rep| {
                rounds.push((rep.sessions, rep.requests));
                // 第一轮结束后落新文件：mtime 晚于第一轮开始时刻
                if rounds.len() == 1 {
                    std::fs::write(proj_path.join("sess-b.jsonl"), MINI_B).unwrap();
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(
            rounds,
            vec![(1, 1), (1, 1)],
            "每轮恰一条新会话、一次请求——第二轮不得重发第一轮的文件：{rounds:?}"
        );
    }

    #[tokio::test]
    async fn posts_capture_with_at_transcript() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(json!({"kind": "transcript"})))
            .and(body_partial_json(
                json!({"payload": {"session_id": "sess-a-w001", "agent": "claude-code", "at": "2026-11-15T02:10:05.100Z"}}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let root = fixture_root();
        let rep = run_import(
            "claude-code",
            Some(root.path().to_path_buf()),
            None,
            None,
            false,
            &reqwest::Url::parse(&server.uri()).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(rep.requests, 1);
    }

    #[tokio::test]
    async fn unsupported_agent_is_error() {
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        // qoder 2026-11-24 已支持（翻转前用其作样例）；现取仍为 stub 的家
        let err = run_import("doubao-work", None, None, None, true, &base)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("暂未支持"), "{err}");
    }

    /// qoder 已支持：--path 指不存在路径报"不存在"指引错，**不含**
    /// "暂未支持"（语义翻转锁定；显式 path 避开真根环境依赖）。
    #[tokio::test]
    async fn qoder_now_supported_with_missing_roots_hint() {
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let err = run_import(
            "qoder",
            Some(PathBuf::from("/nonexistent/qoder-nowhere")),
            None,
            None,
            true,
            &base,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(!err.contains("暂未支持"), "qoder 已支持：{err}");
        assert!(err.contains("不存在"), "{err}");
    }

    #[tokio::test]
    async fn missing_root_bails_with_hint() {
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let err = run_import(
            "claude-code",
            Some(PathBuf::from("/nonexistent/nowhere")),
            None,
            None,
            true,
            &base,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("--path"), "指路文案：{err}");
    }

    // ---- M82：docs agent 图片描述（llm.vision 注入 + 占位行替换全链） ----

    /// 1×1 红色 PNG（最小合法图——长边 1 ≤ 1568 原样透传，mime image/png）。
    const RED_PNG_1X1: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0,
        3, 1, 1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    /// docs fixture：mydocs/doc.md（给定文本）+ 同目录 pic.png（1×1 红）。
    fn docs_fixture(md_text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("mydocs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("doc.md"), md_text).unwrap();
        std::fs::write(docs.join("pic.png"), RED_PNG_1X1).unwrap();
        dir
    }

    /// 跑 docs ingest（vision mock 返回固定描述；缓存 tempdir 隔离，不触
    /// 真实 ~/.lingtai/imgcache）。返回 (rep, capture 收到的 content)。
    async fn run_docs_with_vision(
        root: &tempfile::TempDir,
        capture: &MockServer,
        vision: &MockServer,
    ) -> (ImportReport, String) {
        let cache = tempfile::tempdir().unwrap();
        let raw = cache.path().join("raw");
        let vcfg = lingtai_llm::ChatCfg {
            base_url: vision.uri(),
            model: "test-vlm".to_string(),
            ..Default::default()
        };
        let rep = run_import_with(
            registry("docs").unwrap(),
            Some(root.path().join("mydocs")),
            None,
            None,
            false,
            &reqwest::Url::parse(&capture.uri()).unwrap(),
            None,
            Some(VisionCtx {
                cfg: &vcfg,
                cache_dir: Some(cache.path()),
                raw_dir: Some(&raw),
            }),
        )
        .await
        .unwrap();
        let reqs = capture.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "docs 单文件单段单请求");
        let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
        let content = body["payload"]["content"].as_str().unwrap().to_string();
        (rep, content)
    }

    /// M82：docs ingest 全链——md 含本地图片引用，mock vision 端点收
    /// data URL、capture 收到占位行替换后文本；报表计数正确。
    #[tokio::test]
    async fn ingest_docs_describes_images_via_vision() {
        let root = docs_fixture("文档开头\n\n![logo](pic.png)\n\n文档结尾");

        let vision = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "一个红色方块"}}]
            })))
            .expect(1)
            .mount(&vision)
            .await;
        let capture = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(json!({"kind": "transcript"})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&capture)
            .await;

        let (rep, content) = run_docs_with_vision(&root, &capture, &vision).await;
        assert_eq!(rep.images_described, 1);
        assert_eq!(rep.images_failed, 0);
        assert_eq!(rep.requests, 1);
        assert!(
            content.contains("[图片 alt=\"logo\" path=\"pic.png\" sha256=\""),
            "占位行应在：{content}"
        );
        assert!(
            content.contains("] 一个红色方块"),
            "描述文本拼接：{content}"
        );
        assert!(
            !content.contains("![logo](pic.png)"),
            "原引用应被替换：{content}"
        );
        // vision 请求形状：多模态 data URL（image/png，原图 1×1 透传）
        let vreqs = vision.received_requests().await.unwrap();
        let vbody: serde_json::Value = serde_json::from_slice(&vreqs[0].body).unwrap();
        let url = vbody["messages"][1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(url.starts_with("data:image/png;base64,"), "{url}");
    }

    /// M82（T4 审查跟进项）：describer 在场 + URL/绝对路径混排——URL 与
    /// 绝对路径引用原样保留（过滤发生在文件读取前，不产 fail 计数），
    /// 本地图被替换，describer 恰一次（vision mock expect(1) 锁）。
    #[tokio::test]
    async fn ingest_docs_vision_keeps_urls_and_absolute_paths_verbatim() {
        let root = docs_fixture("![a](https://x/p.png)\n![b](/abs/p.png)\n![logo](pic.png)");

        let vision = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "一个红色方块"}}]
            })))
            .expect(1)
            .mount(&vision)
            .await;
        let capture = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/capture"))
            .and(body_partial_json(json!({"kind": "transcript"})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&capture)
            .await;

        let (rep, content) = run_docs_with_vision(&root, &capture, &vision).await;
        assert!(
            content.contains("![a](https://x/p.png)"),
            "URL 行原样保留：{content}"
        );
        assert!(
            content.contains("![b](/abs/p.png)"),
            "绝对路径行原样保留：{content}"
        );
        assert!(
            content.contains("[图片 alt=\"logo\" path=\"pic.png\" sha256=\""),
            "本地图占位行应在：{content}"
        );
        assert!(!content.contains("![logo](pic.png)"), "{content}");
        assert_eq!(rep.images_described, 1, "仅本地图一次");
        assert_eq!(rep.images_failed, 0, "URL/绝对路径不计失败");
    }
}
