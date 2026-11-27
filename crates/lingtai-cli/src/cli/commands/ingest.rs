//! ingest 子命令（R-M59-1 前身 `import`；spec §6，多 Agent 采集）：Agent
//! session 历史导入一等命令。CLI 是远程消费方——REST 调 serve 的
//! `POST /api/capture`
//! （kind=transcript，payload 带 `at` 时间保真），绝不直连 Store（铁则同
//! embed/watch）。幂等可重放：同键 (owner, machine, session_id) DELETE+
//! INSERT，内容一致判 exact 无版本污染（重复导入安全，不做前置去重查询）。
//!
//! 服务端定位与凭证同 embed/gen 链：`resolve_client`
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

use crate::config::settings::resolve_client;

/// 单请求整体超时（与 watch 同额；transcript 单段 ≤24k chars，够用）。
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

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
}

/// ingest 子命令入口：解析服务端地址后走 [`run_import`]，stdout 打一行摘要。
pub fn execute(
    agent: String,
    path: Option<PathBuf>,
    since: Option<String>,
    limit: Option<usize>,
    dry_run: bool,
    settings_path: Option<&Path>,
) -> Result<()> {
    let ad = registry(&agent)?;
    let client = resolve_client(settings_path)?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    let rt = tokio::runtime::Runtime::new()?;
    let rep = rt.block_on(run_import_with(
        ad,
        path,
        since,
        limit,
        dry_run,
        &base,
        auth.as_deref(),
    ))?;
    let red: Vec<String> = rep
        .redacted
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    println!(
        "导入{}完成：agent {} | 会话 {} | 段 {} | 请求 {} | 跳过文件 {} | 时间 {} .. {} | redacted: {}",
        if dry_run { "（dry-run）" } else { "" },
        agent,
        rep.sessions,
        rep.segments,
        rep.requests,
        rep.skipped_files,
        rep.at_first.as_deref().unwrap_or("-"),
        rep.at_last.as_deref().unwrap_or("-"),
        red.join(" ")
    );
    Ok(())
}

/// 导入本体（execute 与测试共用）。`base` 为 serve 根；`auth` 可选鉴权
/// token（M8-T2 经 default_headers 注入）。execute 走 [`run_import_with`]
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
    run_import_with(ad, path, since, limit, dry_run, base, None).await
}

/// [`run_import`] 的 adapter 注入形态（execute 与测试共用；测试直接给
/// fixture root，不依赖默认根存在性）。
pub(crate) async fn run_import_with(
    ad: std::sync::Arc<dyn AgentAdapter>,
    path: Option<PathBuf>,
    since: Option<String>,
    limit: Option<usize>,
    dry_run: bool,
    base: &reqwest::Url,
    auth: Option<&str>,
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
    let since_sys = since_ts.map(|t| {
        std::time::SystemTime::UNIX_EPOCH
            + std::time::Duration::from_secs(t.timestamp().max(0) as u64)
    });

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
            Ok(raws) => {
                st.files += 1;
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
                    all_segments.extend(segment_session(
                        ad.agent(),
                        &raw.project,
                        &raw.session_key,
                        msgs,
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
    };

    if dry_run {
        eprintln!("{st}");
        return Ok(rep);
    }

    // 落库：逐段 POST /api/capture（kind=transcript，payload 带 at；
    // owner 不发送——服务端身份面，R-M18-1）
    let http = lingtai_core::http::lingtai_client()
        .timeout(HTTP_TIMEOUT)
        .default_headers(lingtai_mcp::auth_headers(auth))
        .build()
        .context("构造 HTTP 客户端失败")?;
    let machine = machine_name();
    let url = base.join("/api/capture").context("join /api/capture")?;
    for seg in &all_segments {
        let body = json!({
            "kind": "transcript",
            "payload": {
                "machine": machine,
                "project": seg.project,
                "session_id": seg.session_id,
                "agent": seg.agent,
                "content": seg.content,
                "at": seg.at,
            }
        });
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
}
