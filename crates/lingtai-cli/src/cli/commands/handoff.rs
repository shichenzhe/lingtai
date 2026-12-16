//! handoff 子命令：交接单域——`inbox` 列发给我的活跃交接单目录（hooks 会话
//! 注入用）。拉取、路由过滤与逐单渲染同 generate 的交接单段一个单点；空
//! 结果零输出（hook 契约零噪音）；单行宽度封顶（对端自述内容无长度上界）。

use std::time::Duration;

use anyhow::{Context, Result};
use lingtai_mcp::auth_headers;

use super::generate::{
    HTTP_TIMEOUT, HandoffDigest, TRUST_MODE_ME, fetch_handoff_digests, render_handoff_entries,
};
use crate::cli::args::InboxArgs;
use crate::cli::i18n::ctf;
use crate::config::settings::resolve_client;

/// `--limit` 钳制区间：会话启动注入走上下文预算，超出的单经工具面按需取。
pub(crate) const INBOX_LIMIT_RANGE: (usize, usize) = (1, 20);

/// inbox 单行宽度上限（chars）：`from` 标注与 docs 名单由对端自述、没有长度
/// 上界——封顶保证 hook 尾行的「由用户决定」声明不被超宽行挤出上下文。
pub(crate) const INBOX_LINE_MAX_CHARS: usize = 200;

pub(crate) fn clamp_limit(n: usize) -> usize {
    n.clamp(INBOX_LIMIT_RANGE.0, INBOX_LIMIT_RANGE.1)
}

/// 收件箱文本：截断时首行指路 + 限量条目；空集 = 空串（hook 零噪音）。
/// 逐行封顶到 [`INBOX_LINE_MAX_CHARS`] 字符（agents-md 产物不经此处）。
pub(crate) fn render_inbox(digests: &[HandoffDigest], total: usize) -> String {
    let mut s = String::new();
    let hidden = total.saturating_sub(digests.len());
    if hidden > 0 {
        s.push_str(&format!(
            "{}\n",
            ctf("handoff.inbox_more", &[("n", &hidden.to_string())])
        ));
    }
    s.push_str(&render_handoff_entries(digests));
    cap_inbox_lines(&s)
}

/// 逐行封顶：超宽行截到 [`INBOX_LINE_MAX_CHARS`] 字符加省略号（按字符不
/// 按字节），短行原样，行尾换行保留。
fn cap_inbox_lines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.split_inclusive('\n') {
        let (body, eol) = match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        };
        let mut capped: String = body.chars().take(INBOX_LINE_MAX_CHARS).collect();
        if body.chars().count() > INBOX_LINE_MAX_CHARS {
            capped.push('…');
        }
        out.push_str(&capped);
        out.push_str(eol);
    }
    out
}

/// 拉取并渲染收件箱（execute 与测试共用；`base` 指向 serve 根）——超时
/// 恒 [`HTTP_TIMEOUT`]，参数化形态见 [`run_inbox_with_timeout`]。
pub(crate) async fn run_inbox(
    base: &reqwest::Url,
    auth: Option<&str>,
    machine: Option<&str>,
    agent: Option<&str>,
    limit: usize,
) -> Result<String> {
    run_inbox_with_timeout(base, auth, machine, agent, limit, HTTP_TIMEOUT).await
}

/// [`run_inbox`] 的超时参数化：整次拉取（列表 + 逐单详情）包在 `timeout`
/// 内——hook 快读档，serve 挂死不得吊住会话启动（生产恒 [`HTTP_TIMEOUT`]）。
/// client 单请求限时与整次拉取限时到点同一文案。
pub(crate) async fn run_inbox_with_timeout(
    base: &reqwest::Url,
    auth: Option<&str>,
    machine: Option<&str>,
    agent: Option<&str>,
    limit: usize,
    timeout: Duration,
) -> Result<String> {
    // 路由键空白归一为缺省（显式空串 = 不限定）——generate 同口径
    let machine = machine.map(str::trim).filter(|s| !s.is_empty());
    let agent = agent.map(str::trim).filter(|s| !s.is_empty());
    let http = lingtai_llm::http::lingtai_client()
        .timeout(timeout)
        .default_headers(auth_headers(auth))
        .build()
        .context("构造 HTTP 客户端失败")?;
    // 无鉴权信任态服务端列表全量，客户端按 trust 身份收窄（generate 同款）
    let trust_me = auth.is_none().then_some(TRUST_MODE_ME);
    let fetched = tokio::time::timeout(
        timeout,
        fetch_handoff_digests(&http, base, machine, agent, trust_me, Some(limit)),
    )
    .await;
    let (digests, total) = match fetched {
        Ok(Ok(v)) => v,
        Ok(Err(e)) if is_timeout(&e) => return Err(inbox_timeout(timeout)),
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(inbox_timeout(timeout)),
    };
    Ok(render_inbox(&digests, total))
}

/// 收件箱超时文案（两道限时共用）。
fn inbox_timeout(timeout: Duration) -> anyhow::Error {
    anyhow::anyhow!("handoff inbox 超时（{}s）", timeout.as_secs())
}

/// 错误链上是否有 reqwest 超时错误——client 的单请求限时与整次拉取限时
/// 同值，列表请求挂死时前者先到点，出口归入同一超时文案。
fn is_timeout(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout)
    })
}

pub fn execute(args: InboxArgs) -> Result<()> {
    let InboxArgs {
        machine,
        agent,
        limit,
        config,
    } = args;
    let client = resolve_client(config.as_deref())?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    let rt = tokio::runtime::Runtime::new()?;
    let text = rt.block_on(run_inbox(
        &base,
        auth.as_deref(),
        machine.as_deref(),
        agent.as_deref(),
        clamp_limit(limit),
    ))?;
    print!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn digest(id: &str, from: &str) -> HandoffDigest {
        HandoffDigest {
            id: id.into(),
            status: "pending".into(),
            from: from.into(),
            state: "迁移做到一半。".into(),
            decisions: "决策已定。".into(),
            next_steps: "下一步明确。".into(),
            pitfalls: "别动旧表。".into(),
            docs: vec!["a.md".into()],
            sessions: 1,
            team_pool: false,
            pool_claimer: None,
        }
    }

    /// `GET /api/handoffs` 列表瘦身 DTO 的 wire 形态（serve 列表面同形）。
    fn row_json(id: &str, from: &str, to: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "from_user": from, "from_machine": "mac-a", "from_agent": "claude-code",
            "to_user": to, "to_machine": null, "to_agent": null,
            "note": {"state": ["现状一。", "现状二。"], "decisions": "决策。",
                     "next_steps": "下一步。", "pitfalls": "坑。"},
            "session_refs": [], "parent_handoff_id": null, "status": "pending",
            "created_at": "2026-12-12T00:00:00Z", "accepted_at": null, "closed_at": null,
            "docs_count": 1, "memory_count": 0,
        })
    }

    #[test]
    fn inbox_is_silent_when_empty() {
        assert_eq!(render_inbox(&[], 0), "");
    }

    #[test]
    fn inbox_lists_entries_without_pointer_line_when_not_truncated() {
        let out = render_inbox(&[digest("01HXA", "alice@mac-a")], 1);
        assert!(!out.contains("handoff_list"), "未截断不出指路行：{out}");
        assert!(out.contains("### alice@mac-a"), "{out}");
        assert!(out.contains("- 单据: 01HXA"), "{out}");
    }

    #[test]
    fn inbox_leads_with_pointer_line_when_truncated() {
        let out = render_inbox(&[digest("01HXA", "alice")], 4);
        assert_eq!(
            out.lines().next().unwrap(),
            ctf("handoff.inbox_more", &[("n", "3")])
        );
        assert!(out.contains("### alice"), "{out}");
    }

    #[test]
    fn inbox_limit_is_clamped() {
        assert_eq!(
            (clamp_limit(0), clamp_limit(5), clamp_limit(99)),
            (1, 5, 20)
        );
    }

    /// 单行宽度封顶：`from` 与 docs 名单由对端自述、没有长度上界——超宽行
    /// 截到 200 chars 加省略号（≤ 201），短行原样，行尾换行保留。
    #[test]
    fn inbox_caps_every_line_width() {
        let mut wide = digest("01HXA", &"甲".repeat(500));
        wide.docs = (0..50)
            .map(|i| format!("{i:02}-{}", "b".repeat(57)))
            .collect();
        let out = render_inbox(std::slice::from_ref(&wide), 1);
        assert!(out.ends_with('\n'), "行尾换行保留：{out}");
        let capped: Vec<&str> = out.lines().filter(|l| l.chars().count() > 200).collect();
        assert!(!capped.is_empty(), "须有超宽行被截断：{out}");
        for line in out.lines() {
            assert!(line.chars().count() <= 201, "行宽须 ≤ 201 chars：{line}");
        }
        for line in &capped {
            assert_eq!(line.chars().count(), 201, "恰 200 chars + 省略号：{line}");
            assert!(line.ends_with('…'), "超宽行以省略号收尾：{line}");
        }
        // 截断保留前缀而非丢弃；短行原样
        assert!(out.contains("### 甲甲甲"), "{out}");
        assert!(out.contains("- 单据: 01HXA"), "{out}");
        assert!(out.contains("- 状态: 待接手（pending）"), "{out}");
        assert!(out.contains("- state: 迁移做到一半。"), "{out}");
        assert!(out.contains("- 随单文档: 00-bbb"), "{out}");
        assert!(out.contains("- 可下钻会话: 1 个"), "{out}");
    }

    /// 中继形态：列表（direction=in + 双态显式）→ 只对前 limit 单下钻详情
    /// （被截掉的单不发请求）→ 指路行 + 条目；鉴权头随 token 注入。
    #[tokio::test]
    async fn run_inbox_relays_list_then_detail_up_to_limit() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs"))
            .and(query_param("direction", "in"))
            .and(query_param("status", "pending,accepted"))
            .and(header("Authorization", "Bearer tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                row_json("01HXA", "alice", "default"),
                row_json("01HXB", "carol", "default"),
            ])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs/01HXA"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"docs": [{"name": "runbook.md"}]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        // 第二张被 limit 截掉：详情端点零请求
        Mock::given(method("GET"))
            .and(path("/api/handoffs/01HXB"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let out = run_inbox(&base, Some("tok"), None, None, 1).await.unwrap();
        assert!(out.contains("handoff_list"), "截断须出指路行：{out}");
        assert!(out.contains("### alice@mac-a/claude-code"), "{out}");
        assert!(
            out.contains("- 状态: 待接手（pending）"),
            "条目带状态：{out}"
        );
        assert!(out.contains("- 随单文档: runbook.md"), "{out}");
        assert!(!out.contains("carol"), "超限单不入文本：{out}");
        server.verify().await;
    }

    /// 时延有界（行为证据）：列表请求挂住时整次拉取在传入的超时处失败，
    /// 不等满上游延迟——hook 快读档，serve 挂死不得吊住会话启动。client 的
    /// 单请求限时先到点，出口归入超时文案。
    #[tokio::test]
    async fn run_inbox_is_bounded_by_timeout() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
            .expect(1)
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let started = std::time::Instant::now();
        let e = run_inbox_with_timeout(&base, None, None, None, 5, Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("超时"), "{e}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "须在超时处返回，不等满上游延迟：{:?}",
            started.elapsed()
        );
    }

    /// 整次拉取有界：单个请求都不超单请求限时，但列表 + 逐单详情累计超过
    /// 总预算——整次拉取的限时到点即失败（不等后续详情请求）。
    #[tokio::test]
    async fn run_inbox_whole_fetch_is_bounded_across_detail_requests() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                row_json("01HXA", "alice", "default"),
                row_json("01HXB", "carol", "default"),
            ])))
            .expect(1)
            .mount(&server)
            .await;
        // 每张单的详情 600ms < 700ms 限时：单请求不超时，两单累计 1200ms 超预算
        for id in ["01HXA", "01HXB"] {
            Mock::given(method("GET"))
                .and(path(format!("/api/handoffs/{id}")))
                .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(600)))
                .mount(&server)
                .await;
        }
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let started = std::time::Instant::now();
        let e = run_inbox_with_timeout(&base, None, None, None, 5, Duration::from_millis(700))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("超时"), "{e}");
        assert!(
            started.elapsed() >= Duration::from_millis(700),
            "是总预算到点而非单请求超时（单请求限时 700ms > 单请求延迟 600ms）：{:?}",
            started.elapsed()
        );
        assert!(
            started.elapsed() < Duration::from_millis(1200),
            "整次拉取在总预算处返回，不等详情请求跑完（无整次限时须等两单详情跑完，至少 1200ms）：{:?}",
            started.elapsed()
        );
    }

    /// 无 token（信任态）：服务端列表全量，客户端按 trust 身份收窄——他人
    /// 收件单不入文本、不发详情请求；未截断不出指路行。
    #[tokio::test]
    async fn run_inbox_narrows_by_trust_identity_when_unauthenticated() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": "01HXA", "from_user": "alice", "to_user": "default",
                 "note": {}, "session_refs": []},
                {"id": "01HXO", "from_user": "erin", "to_user": "other",
                 "note": {}, "session_refs": []},
            ])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs/01HXA"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"docs": []})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs/01HXO"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let out = run_inbox(&base, None, None, None, 5).await.unwrap();
        assert!(out.contains("### alice"), "{out}");
        assert!(!out.contains("erin"), "他人收件单不入目录：{out}");
        assert!(!out.contains("handoff_list"), "未截断不出指路行：{out}");
        server.verify().await;
    }
}
