//! generate 子命令：从 serve 的 active 记忆渲染 Agent 规则文件
//! （`AGENTS.md` / `CLAUDE.md`）。generate 是 CLI 远程消费方——**只走 REST**
//! （T6 的列表端点 `GET /api/memories`），绝不直连 Store。
//!
//! - 数据获取：semantic 与 procedural 各一次请求（端点单 type），均
//!   `status=active`、`limit=200`；`--scope` 省略时**整个 query 参数不传**
//!   （端点对空串参数报 400——绝不传空串；CLI 侧把空白 scope 归一为省略）。
//! - agents-md：单文件，`## 规则（semantic）` / `## 流程（procedural）`
//!   两分节，空节写「（无）」；0 条仍写文件。semantic 清单按 scope 第三段
//!   （project）分组（spec §A1-3）：带 project 段的条目落 `## 项目：<project>`
//!   小节（字典序），无段条目留规则节原位——全部条目无 project 段时输出
//!   逐字节不变（零漂移）。agents-md 另含项目共享两节（spec Part D-1）
//!   `## 项目共享规则：<slug>（semantic）` / `## 项目共享流程：<slug>`
//!   `（procedural）`——slug 取 `--project`（缺省 basename $PWD，与 hooks
//!   session-end 的 project 列同口径），按 `scope=project:<slug>` 各拉
//!   一类清单，追加在既有节之后；双空列表或拉取失败（warn 省段不阻塞）
//!   → 不追加任何字节（零漂移）。agents-md 再追加 `## 发给我的活跃交接单`
//!   段（spec §5）——`GET /api/handoffs?direction=in&status=pending,accepted`
//!   拉收件箱活跃单，按 `--machine`/`--agent` 路由过滤（`(to_machine IS NULL
//!   OR == --machine) AND (to_agent IS NULL OR == --agent)`，单侧 NULL =
//!   该维不限定恒匹配；参数缺省 None=不限定路由，无隐式 hostname 探测
//!   ——避免 hostname 漂移破坏路由可复现性），docs 名单经详情端点逐单
//!   补拉；空集或拉取失败（warn 省段不阻塞）→ 不追加任何字节（零漂移）。
//!   无鉴权信任态服务端列表全量（direction 不参与）→客户端按 trust 身份
//!   （身份链 default）收窄 to_user；团队池单（to_user=null）两谓词通配
//!   命中（目标是团队不是某个人/某台工作站），状态行加「（团队池）」标注。
//! - claude-md：与 agents-md 同构（仅缺省输出文件名不同）；落盘走
//!   marker 段合并（见 [`write_claude_md`]）——CLAUDE.md 生态位是人机
//!   共写文件，段外用户手写内容原样保留。
//! - 服务端定位与 doctor 同链：`resolve_client`（`LINGTAI_URL` env >
//!   `~/.lingtai/config.toml` > 默认）+ 全部请求共享一个超时 Client。

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lingtai_mcp::MemoryDto;

use crate::cli::args::{GenerateArgs, GenerateTarget};
use crate::cli::i18n::{ct, ctf};
use crate::config::settings::resolve_client;

/// agents-md 缺省输出文件（cwd 下）。
pub const DEFAULT_AGENTS_MD: &str = "AGENTS.md";
/// claude-md 缺省输出文件（cwd 下——Claude Code 天然装载
/// CLAUDE.md；渲染与 agents-md 同构，仅缺省文件名不同，用户裁定 2026-11-28）。
pub const DEFAULT_CLAUDE_MD: &str = "CLAUDE.md";
/// claude-md 的记忆清单 marker 段对（快审 F1 修复：CLAUDE.md 生态位是
/// 「人机共写文件」——install 的记忆规范段同款合并语义，generate 只收敛替换
/// 本 marker 段，段外用户手写内容原样保留；与 install 的
/// `lingtai:memory-spec` 段对刻意不同名，install/generate 互不删对方段）。
pub const MEM_MD_MARKER_START: &str = "<!-- lingtai:memories -->";
pub const MEM_MD_MARKER_END: &str = "<!-- /lingtai:memories -->";

/// 单文件两 target 的缺省输出文件名分派（快审 F5：抽纯函数直测——
/// 这是 claude-md 与 agents-md 间唯一的新行为分支）。
fn default_single_file_out(target: &GenerateTarget) -> &'static str {
    match target {
        GenerateTarget::ClaudeMd => DEFAULT_CLAUDE_MD,
        _ => DEFAULT_AGENTS_MD,
    }
}

/// claude-md 落盘（marker 段合并，install 记忆规范段同款收敛算法）：
/// 含 marker 先清空全部旧段（未闭合报错），未含则原文件为 base；
/// 尾部空行归一后追加恰一段 `\n{START}\n{render 产物}\n{END}\n`。
/// 用户手写内容永不触碰——重跑 = 段内容重同步（clean-then-build 的
/// 区块版）。
fn write_claude_md(path: &Path, rendered: &str) -> Result<()> {
    use crate::cli::commands::install::{read_or_empty, strip_marker_sections};
    let existing = read_or_empty(path)?;
    let base = if existing.contains(MEM_MD_MARKER_START) {
        strip_marker_sections(&existing, MEM_MD_MARKER_START, MEM_MD_MARKER_END, path)?.0
    } else {
        existing
    };
    let mut new_md = base;
    while new_md.ends_with("\n\n") {
        new_md.pop();
    }
    if !new_md.is_empty() {
        if !new_md.ends_with('\n') {
            new_md.push('\n');
        }
        new_md.push('\n');
    }
    new_md.push_str(&format!(
        "{MEM_MD_MARKER_START}\n{rendered}{MEM_MD_MARKER_END}\n"
    ));
    std::fs::write(path, new_md).with_context(|| format!("写 {} 失败", path.display()))
}
/// 列表拉取上限（对外契约：与端点缺省 100 不同，generate 固定 200）。
const LIST_LIMIT: usize = 200;
/// 两次列表请求共用的整体超时（doctor 同款共享超时 Client 模式；
/// limit=200 的响应体大于 doctor 的探活请求，放宽到 10s）。
pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// 无鉴权信任态的 me（交接单段 trust 收窄用）：身份链 serve 处
/// 理器未鉴权分支恒 `lingtai_types::DEFAULT_OWNER`（"default"）
/// ——generate 只走 REST 不直连 serve 处理器，经 lingtai-types 单源同引。
pub(crate) const TRUST_MODE_ME: &str = lingtai_types::DEFAULT_OWNER;

/// generate 子命令入口：解析服务端地址后走 [`run`]。
pub fn execute(args: GenerateArgs) -> Result<()> {
    let GenerateArgs {
        target,
        out,
        scope,
        project,
        machine,
        agent,
        config,
    } = args;
    let client = resolve_client(config.as_deref())?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run(
        target,
        out,
        scope.as_deref(),
        project.as_deref(),
        machine.as_deref(),
        agent.as_deref(),
        &base,
        auth.as_deref(),
    ))
}

/// 语义/流程两类列表是否命中 LIST_LIMIT 上限 → 截断警告
/// 文案（未命中返回 None）。纯函数，run() 与测试共用；命中即提示——
/// 服务端条目多于上限时本轮未全量拉取，产物可能不完整。
fn truncation_warning(semantic_len: usize, procedural_len: usize) -> Option<String> {
    let hit: Vec<&str> = [("semantic", semantic_len), ("procedural", procedural_len)]
        .into_iter()
        .filter(|(_, n)| *n >= LIST_LIMIT)
        .map(|(kind, _)| kind)
        .collect();
    if hit.is_empty() {
        return None;
    }
    Some(ctf(
        "gen.truncation",
        &[
            ("kinds", &hit.join(&ct("gen.truncation_joiner"))),
            ("limit", &LIST_LIMIT.to_string()),
        ],
    ))
}

/// 拉取 + 渲染 + 落盘 + stdout 汇总（execute 与测试共用；`base` 指向 serve
/// 根；`auth` 为可选鉴权 token——经 default_headers 注入全部请求；
/// `machine`/`agent` 为交接单注入路由键（spec §5，缺省 None=不限定
/// 路由——空白值归一为缺省，无隐式 hostname 探测）。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run(
    target: GenerateTarget,
    out: Option<PathBuf>,
    scope: Option<&str>,
    project: Option<&str>,
    machine: Option<&str>,
    agent: Option<&str>,
    base: &reqwest::Url,
    auth: Option<&str>,
) -> Result<()> {
    // 空白 scope 视为省略（跨全部 scope）——绝不把空串发给端点（400 语义）
    let scope = scope.map(str::trim).filter(|s| !s.is_empty());
    // 路由键空白同 scope 口径归一（显式空串 = 不限定）
    let machine = machine.map(str::trim).filter(|s| !s.is_empty());
    let agent = agent.map(str::trim).filter(|s| !s.is_empty());
    let http = lingtai_llm::http::lingtai_client()
        .timeout(HTTP_TIMEOUT)
        .default_headers(lingtai_mcp::auth_headers(auth))
        .build()
        .context("构造 HTTP 客户端失败")?;
    let semantic = fetch_active(&http, base, "semantic", scope).await?;
    let procedural = fetch_active(&http, base, "procedural", scope).await?;
    let total = semantic.len() + procedural.len();
    // T-B4：命中 LIST_LIMIT → stderr 提示可能截断（不阻断生成）
    if let Some(w) = truncation_warning(semantic.len(), procedural.len()) {
        eprintln!("{w}");
    }

    // claude-md 与 agents-md 同构合并臂——项目共享/交接单两
    // best-effort 段与渲染完全复用（用户裁定「与 AGENTS.md 同构」），
    // 仅缺省输出文件名与落盘语义不同。项目共享段（spec Part D-1）
    // ——`scope=project:<slug>` 两类清单 best-effort 拉取（失败省段
    // 不阻塞其余段）
    let project = match fetch_project_shared(&http, base, project).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "{}",
                ctf("gen.project_unavailable", &[("e", &format!("{e:#}"))])
            );
            None
        }
    };
    // 交接单段（spec §5）——best-effort 拉取（项目段同款降级：失败 warn
    // 省段不阻塞其余段）；无鉴权信任态服务端列表全量（direction 不参与），
    // 客户端按 trust 身份收窄 to_user
    let trust_me = auth.is_none().then_some(TRUST_MODE_ME);
    let (handoffs, _) =
        match fetch_handoff_digests(&http, base, machine, agent, trust_me, None).await {
            Ok(v) => v,
            Err(e) => {
                eprintln!(
                    "{}",
                    ctf("gen.handoff_unavailable", &[("e", &format!("{e:#}"))])
                );
                (Vec::new(), 0)
            }
        };
    let path = out.unwrap_or_else(|| PathBuf::from(default_single_file_out(&target)));
    let rendered = render_agents_md(
        &semantic,
        &procedural,
        scope,
        project.as_ref().map(|p| {
            (
                p.slug.as_str(),
                p.semantic.as_slice(),
                p.procedural.as_slice(),
            )
        }),
        &handoffs,
    );
    // 两 target 落盘语义分派——agents-md 是纯产物
    // 文件（往返设计背书，整文件覆写零漂移）；claude-md 走
    // marker 段合并（CLAUDE.md 生态位是人机共写文件，段外用户
    // 内容原样保留——install 记忆规范段同款收敛算法）。
    match target {
        GenerateTarget::ClaudeMd => write_claude_md(&path, &rendered)?,
        GenerateTarget::AgentsMd => std::fs::write(&path, rendered)
            .with_context(|| format!("写 {} 失败", path.display()))?,
    }
    println!(
        "{}",
        ctf(
            "gen.generated",
            &[
                ("path", &path.display().to_string()),
                ("n", &total.to_string())
            ]
        )
    );
    Ok(())
}

/// 项目共享段数据（spec Part D-1）：slug + `project:<slug>` scope 的
/// scope 为 None 时整个参数不传（空串参数是端点的 400 语义）。
async fn fetch_active(
    http: &reqwest::Client,
    base: &reqwest::Url,
    type_: &str,
    scope: Option<&str>,
) -> Result<Vec<MemoryDto>> {
    let mut url = base.join("/api/memories").context("join /api/memories")?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("type", type_);
        q.append_pair("status", "active");
        if let Some(s) = scope {
            q.append_pair("scope", s);
        }
        q.append_pair("limit", &LIST_LIMIT.to_string());
    }
    let resp = http
        .get(url)
        .send()
        .await
        .with_context(|| format!("GET /api/memories（type={type_}&status=active）"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("GET /api/memories failed (type={type_}, status=active): {status}: {body}");
    }
    resp.json::<Vec<MemoryDto>>()
        .await
        .with_context(|| format!("decode /api/memories response (type={type_})"))
}

/// 项目共享段数据（spec Part D-1）：slug + `project:<slug>` scope 的
/// semantic/procedural 两列表（渲染层裁定去留：双空零追加——零漂移铁则）。
struct ProjectShared {
    slug: String,
    semantic: Vec<MemoryDto>,
    procedural: Vec<MemoryDto>,
}

/// 项目共享段拉取（spec Part D-1）：slug 先取 `--project` 显式值
/// （空白归一为省略，scope 同款），缺省 basename(current_dir)——与 hooks
/// session-end 的 project 列同口径；随后按 `scope=project:<slug>` 各拉
/// semantic/procedural 一类。cwd 不可得或无文件名段 → Ok(None)（省段；
/// 在文件系统根目录跑 generate 属病态用法，静默降级不添噪）。任一请求失败
/// → Err（调用方降级：warn 省段不阻塞）。
async fn fetch_project_shared(
    http: &reqwest::Client,
    base: &reqwest::Url,
    project: Option<&str>,
) -> Result<Option<ProjectShared>> {
    let slug = match project.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(s.to_string()),
        None => std::env::current_dir()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
    };
    let Some(slug) = slug else {
        return Ok(None);
    };
    let scope = format!("project:{slug}");
    let semantic = fetch_active(http, base, "semantic", Some(&scope)).await?;
    let procedural = fetch_active(http, base, "procedural", Some(&scope)).await?;
    Ok(Some(ProjectShared {
        slug,
        semantic,
        procedural,
    }))
}

// ---- agents-md 交接单注入段（spec §5） ----

/// 交接单渲染视图（spec §5）：generate 经 REST 拉取的列表 / 详情 DTO 投影
/// 出的最小渲染面，与存储层 `HandoffRecord` 分离；note 四字段两形态并取
/// （[`note_field`]），行宽截断与空白归一在渲染层。
pub(crate) struct HandoffDigest {
    /// 单据 id（ULID）——accept/done 等动作面的引用键
    pub(crate) id: String,
    /// 单据状态原值——列表只取活跃双态，其余值渲染层原样呈现
    pub(crate) status: String,
    /// 发起人工作位标注（`alice@mac-1/claude-code` 形态；machine/agent
    /// 缺省段省略——`alice` / `alice@mac-1` / `alice/claude-code`）
    pub(crate) from: String,
    /// note 四字段摘要：state / decisions / next_steps / pitfalls
    pub(crate) state: String,
    pub(crate) decisions: String,
    pub(crate) next_steps: String,
    pub(crate) pitfalls: String,
    /// 随单文档 name 名单（列表瘦身 DTO 无 docs——经详情端点补拉）
    pub(crate) docs: Vec<String>,
    /// 可下钻会话数（session_refs 数组长度；非数组形态计 0——脏行防御）
    pub(crate) sessions: usize,
    /// 团队池单（列表行 to_user 为 null——收件人对团队开放）：状态行
    /// 「（团队池）」标注的判定位；认领后 serve 物化 to_user 即转 false。
    pub(crate) team_pool: bool,
    /// 已认领池单的接手人（I-2：池出身 to_team 有值 ∧ to_user 已物化
    /// ——认领后单据仍在队友收件箱，状态行加「x 认领」标注以区分）。
    pub(crate) pool_claimer: Option<String>,
}

/// `GET /api/handoffs` 列表瘦身 DTO 的消费面：只取渲染/路由所需键。
/// docs/memory_snapshots 在列表形态以 docs_count 计数键替代且数组整体
/// 缺席——docs 名单走详情端点补拉；未知/additive 键 serde 缺省容忍。
#[derive(serde::Deserialize, Debug)]
pub(crate) struct HandoffListRow {
    id: String,
    #[serde(default)]
    status: String,
    from_user: String,
    from_machine: Option<String>,
    from_agent: Option<String>,
    /// 受赠人（REST DTO 可空序列化；团队池单 = null——trust_me 收窄对
    /// null 通配、Digest 投影 team_pool 判定位）。
    to_user: Option<String>,
    /// 池单出身标记（REST DTO 恒带；旧 serve 缺键容忍缺省 null）
    /// ——与 to_user 组合投影 Digest.pool_claimer（I-2）。
    #[serde(default)]
    to_team: Option<String>,
    to_machine: Option<String>,
    to_agent: Option<String>,
    note: serde_json::Value,
    session_refs: serde_json::Value,
}

/// `GET /api/handoffs/{id}` 详情全量 DTO 的消费面：只取 docs（name 名单）。
#[derive(serde::Deserialize)]
struct HandoffDetail {
    docs: serde_json::Value,
}

/// `GET /api/handoffs?direction=in&status=pending,accepted` → 收件箱活跃
/// 单瘦身列表。status 双态显式传参（不依赖端点缺省漂移）；
/// direction=in 鉴权态由服务端按 to_user=me 收窄，无鉴权信任态服务端
/// 全量（direction 不参与）——信任态收窄由调用方客户端侧补（[`run`]）。
async fn fetch_handoff_list(
    http: &reqwest::Client,
    base: &reqwest::Url,
) -> Result<Vec<HandoffListRow>> {
    let mut url = base.join("/api/handoffs").context("join /api/handoffs")?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("direction", "in");
        q.append_pair("status", "pending,accepted");
    }
    let resp = http.get(url).send().await.context("GET /api/handoffs")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("GET /api/handoffs failed: {status}: {body}");
    }
    resp.json::<Vec<HandoffListRow>>()
        .await
        .context("decode /api/handoffs response")
}

/// `GET /api/handoffs/{id}` → 随单文档 name 名单（列表瘦身 DTO 无
/// docs 数组——名单必须逐单下钻一跳详情）。id 形态防御：ULID 不得含
/// 路径段——服务端异常数据不得越出 /api/handoffs 前缀。
async fn fetch_handoff_docs(
    http: &reqwest::Client,
    base: &reqwest::Url,
    id: &str,
) -> Result<Vec<String>> {
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        bail!("非法交接单 id（不能作 URL 路径段）: {id:?}");
    }
    let url = base
        .join(&format!("/api/handoffs/{id}"))
        .context("join /api/handoffs/{id}")?;
    let resp = http
        .get(url)
        .send()
        .await
        .with_context(|| format!("GET /api/handoffs/{id}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("GET /api/handoffs/{id} failed: {status}: {body}");
    }
    let detail = resp
        .json::<HandoffDetail>()
        .await
        .with_context(|| format!("decode /api/handoffs/{id} response"))?;
    Ok(detail
        .docs
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| {
                    d.get("name")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default())
}

/// 注入路由判定（spec §5）：`(to_machine IS NULL OR == --machine) AND
/// (to_agent IS NULL OR == --agent)`——单侧 NULL = 该维不限定（恒匹配）；
/// 参数 None = 该维不限定路由（恒匹配）。双方有值才精确等值。
fn handoff_route_matches(
    to_machine: Option<&str>,
    to_agent: Option<&str>,
    machine: Option<&str>,
    agent: Option<&str>,
) -> bool {
    let dim = |to: Option<&str>, want: Option<&str>| match (to, want) {
        (_, None) => true,
        (None, Some(_)) => true,
        (Some(t), Some(w)) => t == w,
    };
    dim(to_machine, machine) && dim(to_agent, agent)
}

/// note 键值契约 = 字符串或字符串数组（工作台建单写数组、REST 调用方多写
/// 字符串）——两形态并取；其余形态 → 空串（渲染层「（无）」占位）。
fn note_field(note: &serde_json::Value, key: &str) -> String {
    match note.get(key) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 列表行 + 详情 docs 名单 → 渲染视图：from 按 `user@machine/agent` 组装
/// （空白段视为缺省）；note 四字段经 [`note_field`] 两形态并取；会话数 =
/// session_refs 数组长度（非数组形态计 0）。
fn handoff_digest(row: &HandoffListRow, docs: Vec<String>) -> HandoffDigest {
    fn seg(v: &Option<String>) -> Option<&str> {
        v.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
    let mut from = row.from_user.clone();
    if let Some(m) = seg(&row.from_machine) {
        from.push('@');
        from.push_str(m);
    }
    if let Some(a) = seg(&row.from_agent) {
        from.push('/');
        from.push_str(a);
    }
    HandoffDigest {
        id: row.id.clone(),
        status: row.status.clone(),
        from,
        state: note_field(&row.note, "state"),
        decisions: note_field(&row.note, "decisions"),
        next_steps: note_field(&row.note, "next_steps"),
        pitfalls: note_field(&row.note, "pitfalls"),
        docs,
        sessions: row.session_refs.as_array().map_or(0, Vec::len),
        team_pool: row.to_user.is_none(),
        // 池出身（to_team 有值）且 to_user 已物化 = 已被认领的池单——
        // 认领人即物化后的 to_user（I-2：认领不收窄可见性，队友收件箱
        // 里的已认领池单须能看出接手人是谁）
        pool_claimer: row
            .to_team
            .as_ref()
            .filter(|_| row.to_user.is_some())
            .and_then(|_| row.to_user.clone()),
    }
}

/// 路由过滤（[`handoff_route_matches`]）+ 信任态收窄（to_user == trust_me
/// ——serve 未鉴权分支列表全量，收窄在客户端）。池单（to_user 为 null，
/// 收件人对团队开放）两谓词恒命中：trust_me 侧 null 通配（池单不是发给
/// 某个人，团队人人可认领）；route 侧无需池单前置支——池单无
/// to_machine/to_agent，而 [`handoff_route_matches`] 的 dim 对单侧 null
/// 恒真（天然通配）。
pub(crate) fn filter_handoff_rows(
    rows: Vec<HandoffListRow>,
    machine: Option<&str>,
    agent: Option<&str>,
    trust_me: Option<&str>,
) -> Vec<HandoffListRow> {
    rows.into_iter()
        .filter(|row| {
            handoff_route_matches(
                row.to_machine.as_deref(),
                row.to_agent.as_deref(),
                machine,
                agent,
            ) && trust_me.is_none_or(|me| row.to_user.as_deref().is_none_or(|to| to == me))
        })
        .collect()
}

/// 交接单段拉取编排（spec §5）：活跃单列表 → [`filter_handoff_rows`] → 前
/// `limit` 单逐单下钻详情补 docs 名单（None = 不限；单笔失败 warn 省该单）。
/// 返回（摘要列表, 命中总数）——总数不受 limit 影响；列表失败由调用方降级。
pub(crate) async fn fetch_handoff_digests(
    http: &reqwest::Client,
    base: &reqwest::Url,
    machine: Option<&str>,
    agent: Option<&str>,
    trust_me: Option<&str>,
    limit: Option<usize>,
) -> Result<(Vec<HandoffDigest>, usize)> {
    let rows = filter_handoff_rows(
        fetch_handoff_list(http, base).await?,
        machine,
        agent,
        trust_me,
    );
    let total = rows.len();
    let mut digests = Vec::new();
    for row in rows.iter().take(limit.unwrap_or(usize::MAX)) {
        let docs = match fetch_handoff_docs(http, base, &row.id).await {
            Ok(d) => d,
            Err(e) => {
                eprintln!(
                    "{}",
                    ctf(
                        "gen.handoff_detail_fail",
                        &[("id", &row.id), ("e", &format!("{e:#}"))]
                    )
                );
                continue;
            }
        };
        digests.push(handoff_digest(row, docs));
    }
    Ok((digests, total))
}

/// agents-md 全文：头部 + 元信息行 + 规则/流程
/// 两分节（空节写「（无）」）+ 项目共享两节（可选，spec Part D-1）。
/// semantic
/// 清单经 [`semantic_sections`] 按 project 分组（无 project 条目时同样
/// 逐字节不变）。`project` 为 None 或双空列表时同样不追加任何
/// 字节（缺省零漂移）；非空时在既有节之后追加
/// `## 项目共享规则：<slug>（semantic）` / `## 项目共享流程：<slug>`
/// `（procedural）` 两节（经 [`section`]→[`section_of`]，与既有节同一
/// 渲染形状；slug 进 `## ` 层级行按 T-B6a 归一——仅展示，不改拉取键）。
/// `handoffs` 非空时在项目共享两节之后追加
/// `## 发给我的活跃交接单` 段（每单：from 工作位标注标题 + 单据 id + 状态 +
/// note 四字段摘要 + docs 名单 + 可下钻会话数）；空切片不追加任何字节
/// （缺省零漂移铁则）。行内值防线同 T-B6a：from/note 字段/docs name
/// 来自对端用户，进 `### ` 层级行与列表行前一律空白归一（换行会把后续
/// 行"提升"出结构伪造节标题）；note 字段另按 [`HANDOFF_FIELD_MAX_CHARS`]
/// 截断行宽（spec「各截断合理行宽」）。
pub(crate) fn render_agents_md(
    semantic: &[MemoryDto],
    procedural: &[MemoryDto],
    scope: Option<&str>,
    project: Option<(&str, &[MemoryDto], &[MemoryDto])>,
    handoffs: &[HandoffDigest],
) -> String {
    let mut md = String::new();
    md.push_str("# LingTai Agent Memories\n");
    md.push_str(&format!(
        "> scope: {} ｜ 共 {} 条\n",
        scope.unwrap_or("all scopes"),
        semantic.len() + procedural.len()
    ));
    md.push_str(&semantic_sections(semantic));
    md.push_str(&section("## 流程（procedural）", procedural));
    // None 或双空列表零追加（缺省零漂移铁则）
    if let Some((slug, sem, proc)) = project.filter(|(_, s, p)| !s.is_empty() || !p.is_empty()) {
        let display = slug.split_whitespace().collect::<Vec<_>>().join(" ");
        md.push_str(&section(
            &format!("## 项目共享规则：{display}（semantic）"),
            sem,
        ));
        md.push_str(&section(
            &format!("## 项目共享流程：{display}（procedural）"),
            proc,
        ));
    }
    // 交接单注入段——project 段之后追加；空切片
    // 零追加（缺省零漂移铁则）。行内值一律经 inline_norm/handoff_field
    // 归一（T-B6a 防线：对端用户内容不得伪造行/节结构）
    if !handoffs.is_empty() {
        md.push_str("\n## 发给我的活跃交接单\n");
        md.push_str(&render_handoff_entries(handoffs));
    }
    md
}

/// 交接单段的逐单条目（不含段标题——标题由消费面给）：单据 id + 状态 +
/// note 摘要 + docs 名单 + 会话数。行内值一律经 inline_norm/handoff_field
/// 归一（T-B6a 防线：对端用户内容不得伪造行/节结构）。
pub(crate) fn render_handoff_entries(handoffs: &[HandoffDigest]) -> String {
    let mut s = String::new();
    for d in handoffs {
        s.push_str(&format!("\n### {}\n", inline_norm(&d.from)));
        s.push_str(&format!("\n- 单据: {}\n", d.id));
        s.push_str(&format!(
            "- 状态: {}\n",
            handoff_status_label(&d.status, d.team_pool, d.pool_claimer.as_deref())
        ));
        for (label, value) in [
            ("state", d.state.as_str()),
            ("decisions", d.decisions.as_str()),
            ("next_steps", d.next_steps.as_str()),
            ("pitfalls", d.pitfalls.as_str()),
        ] {
            s.push_str(&format!("- {label}: {}\n", handoff_field(value)));
        }
        let docs = if d.docs.is_empty() {
            "（无）".to_string()
        } else {
            d.docs
                .iter()
                .map(|n| inline_norm(n))
                .collect::<Vec<_>>()
                .join("、")
        };
        s.push_str(&format!("- 随单文档: {docs}\n"));
        s.push_str(&format!("- 可下钻会话: {} 个\n", d.sessions));
    }
    s
}

/// 单据状态的注入文案：活跃双态给中文标注（池单换团队池文案——
/// `gen.handoff_status_*_pool` 键），其余值空白归一后原样呈现（脏行
/// 防御——不得携带换行伪造行结构）。已认领池单（池出身 ∧ to_user 已
/// 物化）优先走带接手人的键（I-2——认领不收窄可见性，队友收件箱里的
/// 已认领池单与自己的定向单不能是同一句「已接手」）；`pool_claimer`
/// 的接手人同样过 [`inline_norm`]（对端用户名，不得伪造行结构）。
fn handoff_status_label(status: &str, team_pool: bool, pool_claimer: Option<&str>) -> String {
    if let (Some(claimer), "accepted") = (pool_claimer, status) {
        return ctf(
            "gen.handoff_status_accepted_pool_claimed",
            &[("claimer", &inline_norm(claimer))],
        );
    }
    match (status, team_pool) {
        ("pending", false) => "待接手（pending）".to_string(),
        ("accepted", false) => "已接手（accepted）".to_string(),
        ("pending", true) => ct("gen.handoff_status_pending_pool"),
        ("accepted", true) => ct("gen.handoff_status_accepted_pool"),
        (other, _) => inline_norm(other),
    }
}

/// scope 的 project 段（spec §A1-3）：第三段 `split(':').nth(2)`
/// （`personal:<owner>:<project>` 的 project——与 encode 产侧/upgrade
/// 继承同一抽取口径）。两段 scope / 空第三段 → None（不分组）。
fn project_of(scope: &str) -> Option<&str> {
    let p = scope.split(':').nth(2)?;
    (!p.is_empty()).then_some(p)
}

/// semantic 清单 + 项目小节（spec §A1-3）：scope 带第三段 project
/// 的条目落 `## 项目：<project>` 小节（标题形态沿既有 `## ` 节标题风格；
/// project 按字典序排小节——确定性，同 project 归并一小节、小节内保持
/// 列表序），无段条目留 `## 规则（semantic）` 原位。全部条目均无
/// project 段 → 不追加任何项目小节（输出逐字节一致）；条目
/// 全落项目小节时规则节写「（无）」（节恒渲染，空节占位惯例）。
fn semantic_sections(semantic: &[MemoryDto]) -> String {
    let mut plain: Vec<&MemoryDto> = Vec::new();
    let mut by_project: std::collections::BTreeMap<&str, Vec<&MemoryDto>> =
        std::collections::BTreeMap::new();
    for m in semantic {
        // 项目分组（spec §A1-3）——scope 第三段决定归属小节
        match project_of(&m.scope) {
            Some(p) => by_project.entry(p).or_default().push(m),
            None => plain.push(m),
        }
    }
    let mut s = section_of("## 规则（semantic）", &plain);
    for (project, mems) in &by_project {
        // 标题行归一换行/连续空白（T-B6a 同款防注入：project 段进 `## `
        // 层级行，原始换行会把后续行"提升"出标题层级伪造正文结构；分组
        // 键仍取原始段——归一只作用于展示）
        let display = project.split_whitespace().collect::<Vec<_>>().join(" ");
        s.push_str(&section_of(&format!("## 项目：{display}"), mems));
    }
    s
}

/// 单分节：标题行 + 各条目（或空节占位「（无）」）；条目间空行分隔。
/// 分组条目切片是借用聚合（`&[&MemoryDto]`），本体下沉
/// [`section_of`]；本函数保持 `&[MemoryDto]` 入参（procedural 等整列表
/// 调用点零漂移）。
fn section(heading: &str, mems: &[MemoryDto]) -> String {
    section_of(heading, &mems.iter().collect::<Vec<_>>())
}

/// [`section`] 的借用聚合内核（semantic 项目分组共用同一渲染形状）。
fn section_of(heading: &str, mems: &[&MemoryDto]) -> String {
    let mut s = format!("\n{heading}\n");
    if mems.is_empty() {
        s.push_str("\n（无）\n");
    } else {
        for m in mems {
            s.push_str(&format!(
                "\n### {}\n\n{}\n\n> 来源: {}\n",
                display_title(m),
                m.body.trim(),
                m.id
            ));
        }
    }
    s
}

/// 展示标题：非空 title 优先，否则 body 前 30 字（超长加省略号，
/// 与 search 表格的 title_or_body 同口径）。
/// 换行/连续空白一律归一为单空格：标题要进 `### `/`# `
/// 层级行——原始换行会把后续行"提升"出标题层级，伪造正文结构（注入）。
fn display_title(m: &MemoryDto) -> String {
    let raw = match m.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_string(),
        None => {
            let body = m.body.trim();
            let mut s: String = body.chars().take(30).collect();
            if body.chars().count() > 30 {
                s.push('…');
            }
            s
        }
    };
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// note 四字段摘要的行宽上限（chars，spec §5「各截断合理行宽」）：
/// 80 列是 agents-md 消费终端的常规行宽。
const HANDOFF_FIELD_MAX_CHARS: usize = 80;

/// 行内值空白归一（T-B6a 同款：换行/连续空白 → 单空格——对端用户内容
/// 不得携带换行进产物伪造行结构）。
fn inline_norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// note 四字段摘要行（spec §5）：空白归一先行 + chars 计截断
/// （display_title 的 30 字同口径计数单位），超长加省略号；空白值
/// （缺键/非字符串/纯空白）→「（无）」占位。
fn handoff_field(v: &str) -> String {
    let norm = inline_norm(v);
    if norm.is_empty() {
        return "（无）".to_string();
    }
    let mut s: String = norm.chars().take(HANDOFF_FIELD_MAX_CHARS).collect();
    if norm.chars().count() > HANDOFF_FIELD_MAX_CHARS {
        s.push('…');
    }
    s
}

#[cfg(test)]
#[path = "generate_tests.rs"]
mod tests;
