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
mod tests {
    use super::*;
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_memory::Lingtai;
    use lingtai_server::{AppState, build_router};
    use lingtai_types::model::Memory;
    use lingtai_types::model::{HandoffRecord, MemoryStatus, MemoryType, NewHandoff, NewMemory};
    use std::sync::Arc;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 播种一条记忆（title/body/scope/type/status 精确可控）。
    fn mem(
        type_: MemoryType,
        scope: &str,
        title: &str,
        body: &str,
        status: MemoryStatus,
    ) -> NewMemory {
        NewMemory {
            type_,
            scope: scope.into(),
            title: Some(title.into()),
            body: body.into(),
            confidence: 0.9,
            status,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        }
    }

    /// 起假 serve：in-process `build_router`（tempdir 数据目录）于 127.0.0.1:0
    /// 随机端口——generate 生产路径走 reqwest 真实 HTTP，tower oneshot 无法承载
    /// （同 doctor 测试的先例：走真实 HTTP 的一律起真 listener）。记忆播种经
    /// 共享的 `Lingtai` 门面（ui_state 同款），active/pending 精确可控。
    async fn spawn_serve(lt: Arc<Lingtai>) -> reqwest::Url {
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router(AppState {
            system_config: Default::default(),
            lt,
            governance: lingtai_server::governance::GovernanceGate::default(),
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

    /// 播种固定语料：semantic active ×2（team + personal，验证省略 --scope
    /// 时跨全部 scope）+ procedural active ×1 + pending semantic/procedural
    /// 各 1（不得混入）。semantic/procedural body ≥10 字（模型校验）。
    #[allow(clippy::type_complexity)]
    async fn seed(lt: &Lingtai) -> (Memory, Memory, Memory, Memory, Memory) {
        let s_team = lt
            .add(mem(
                MemoryType::Semantic,
                "team:eng",
                "包管理器统一用 pnpm",
                "依赖安装与脚本执行统一使用 pnpm，禁止 npm/yarn 混用。",
                MemoryStatus::Active,
            ))
            .await
            .unwrap();
        let s_personal = lt
            .add(mem(
                MemoryType::Semantic,
                "personal:hjx",
                "个人回答语言偏好",
                "回答一律使用中文，代码注释也用中文书写。",
                MemoryStatus::Active,
            ))
            .await
            .unwrap();
        let p_team = lt
            .add(mem(
                MemoryType::Procedural,
                "team:eng",
                "发布前回归流程",
                "发布前先跑全量测试，全部通过后打 tag，最后执行发布脚本。",
                MemoryStatus::Active,
            ))
            .await
            .unwrap();
        let s_pending = lt
            .add(mem(
                MemoryType::Semantic,
                "team:eng",
                "待审的语义记忆标题",
                "这条还在 pending 审核，绝不能混进任何生成产物。",
                MemoryStatus::Pending,
            ))
            .await
            .unwrap();
        let p_pending = lt
            .add(mem(
                MemoryType::Procedural,
                "team:eng",
                "待审的流程记忆标题",
                "pending 的 procedural 同样不得混入生成产物里来。",
                MemoryStatus::Pending,
            ))
            .await
            .unwrap();
        (s_team, s_personal, p_team, s_pending, p_pending)
    }

    #[tokio::test]
    async fn agents_md_renders_active_sections_and_excludes_pending() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let (s_team, s_personal, p_team, s_pending, p_pending) = seed(&lt).await;
        let base = spawn_serve(lt).await;

        let out = data.path().join("AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(out.clone()),
            None,
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();

        let md = std::fs::read_to_string(&out).unwrap();
        // 头部 + 元信息行（省略 scope → all scopes、条目数 = 3 条 active）
        assert!(md.contains("# LingTai Agent Memories"), "{md}");
        assert!(md.contains("all scopes"), "{md}");
        assert!(md.contains("3"), "元信息行应含条目数 3：{md}");
        // 两个分节标题
        assert!(md.contains("## 规则（semantic）"), "{md}");
        assert!(md.contains("## 流程（procedural）"), "{md}");
        // 3 个条目标题（跨 scope：team 与 personal 的 active 均含）
        for t in ["包管理器统一用 pnpm", "个人回答语言偏好", "发布前回归流程"]
        {
            assert!(md.contains(&format!("### {t}")), "缺条目标题 {t}：\n{md}");
        }
        // 3 个来源 id 尾行
        for id in [
            s_team.id.as_str(),
            s_personal.id.as_str(),
            p_team.id.as_str(),
        ] {
            assert!(
                md.contains(&format!("> 来源: {id}")),
                "缺来源行 {id}：\n{md}"
            );
        }
        // 正文也在
        assert!(md.contains("禁止 npm/yarn 混用"), "{md}");
        // pending 语义/程序与各自 id 均不得出现
        assert!(
            !md.contains("待审的语义记忆标题"),
            "pending 不得混入：\n{md}"
        );
        assert!(
            !md.contains("待审的流程记忆标题"),
            "pending 不得混入：\n{md}"
        );
        assert!(!md.contains(&s_pending.id), "pending id 不得出现：\n{md}");
        assert!(!md.contains(&p_pending.id), "pending id 不得出现：\n{md}");
    }

    #[tokio::test]
    async fn claude_md_marker_section_matches_agents_md_bytes() {
        // M88（D1 回注）：用户裁定「与 AGENTS.md 同构」——render 层最强锁法
        // 是同一库态下 claude-md 的 marker 段内产物与 agents-md 整文件产出
        // 逐字节相等（渲染/段拼装全复用的回归防线：任何后续只改一边的漂移
        // 在此当场红）。快审 F1 后 claude-md 文件级多了 marker 壳（用户
        // 内容保留语义），同构面收敛到段内。
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        seed(&lt).await;
        let base = spawn_serve(lt).await;

        let agents = data.path().join("AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(agents.clone()),
            None,
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let claude = data.path().join("CLAUDE.md");
        run(
            GenerateTarget::ClaudeMd,
            Some(claude.clone()),
            None,
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();

        let a = std::fs::read_to_string(&agents).unwrap();
        assert!(!a.is_empty(), "agents-md 产出不应为空");
        let c = std::fs::read_to_string(&claude).unwrap();
        // 新文件场景：整个文件 = 恰一段 marker（无区外用户内容）
        assert_eq!(
            c,
            format!("{MEM_MD_MARKER_START}\n{a}{MEM_MD_MARKER_END}\n"),
            "新文件应恰为 marker 段包裹的同构产物"
        );
    }

    #[tokio::test]
    async fn claude_md_preserves_user_content_and_converges() {
        // 快审 F1 修复锁：CLAUDE.md 是人机共写文件——①段外用户手写内容
        // 原样保留（绝不被覆写清空）②重跑收敛为恰一段（幂等重同步，
        // 记忆变化经 marker 段更新，install 记忆规范段同款语义）。
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        seed(&lt).await;
        let base = spawn_serve(lt).await;

        let claude = data.path().join("CLAUDE.md");
        std::fs::write(
            &claude,
            "# 项目指令\n\n本文件承载用户手写指令，gen 不得触碰。\n",
        )
        .unwrap();
        let run_gen = || async {
            run(
                GenerateTarget::ClaudeMd,
                Some(claude.clone()),
                None,
                None,
                None,
                None,
                &base,
                None,
            )
            .await
            .unwrap();
        };
        run_gen().await;
        let first = std::fs::read_to_string(&claude).unwrap();
        // ① 用户内容原样保留在前
        assert!(
            first.starts_with("# 项目指令\n\n本文件承载用户手写指令，gen 不得触碰。\n"),
            "用户手写内容应原样保留：\n{first}"
        );
        // ② 段在，且含 active 记忆
        assert!(first.contains(MEM_MD_MARKER_START), "{first}");
        assert!(first.contains("包管理器统一用 pnpm"), "{first}");
        // ③ 重跑收敛：恰一段、用户内容仍在
        run_gen().await;
        let second = std::fs::read_to_string(&claude).unwrap();
        assert_eq!(
            second.matches(MEM_MD_MARKER_START).count(),
            1,
            "重跑应收敛为恰一段：\n{second}"
        );
        assert!(
            second.starts_with("# 项目指令\n\n本文件承载用户手写指令，gen 不得触碰。\n"),
            "重跑后用户内容仍应保留：\n{second}"
        );
        // ④ 段内产物两轮一致（库态未变）
        let extract = |t: &str| -> String {
            let s = t.find(MEM_MD_MARKER_START).unwrap() + MEM_MD_MARKER_START.len() + 1;
            let e = t.rfind(MEM_MD_MARKER_END).unwrap();
            t[s..e].to_string()
        };
        assert_eq!(extract(&first), extract(&second), "库态未变段内容应一致");
    }

    #[test]
    fn claude_md_write_clears_orphan_end_marker_lines() {
        // M93 T3（M88-M2 薄加固）：strip_marker_sections 段删除后顺带清孤立
        // END 残行——单源在 install 侧，此处以 write_claude_md 消费面复验 generate
        // marker 对同覆盖（段前/段后各一处孤立 END，重同步后仅段尾一处）。
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("CLAUDE.md");
        std::fs::write(
            &claude,
            format!(
                "# 用户\n{MEM_MD_MARKER_END}\n{MEM_MD_MARKER_START}\n旧清单\n{MEM_MD_MARKER_END}\n尾巴\n{MEM_MD_MARKER_END}\n"
            ),
        )
        .unwrap();
        write_claude_md(&claude, "新清单\n").unwrap();
        let md = std::fs::read_to_string(&claude).unwrap();
        assert_eq!(
            md.matches(MEM_MD_MARKER_END).count(),
            1,
            "孤立 END 残行应清除、仅段尾一处：\n{md}"
        );
        assert!(
            md.contains("# 用户") && md.contains("尾巴"),
            "段外用户内容保留：\n{md}"
        );
        assert!(
            md.contains("新清单") && !md.contains("旧清单"),
            "段内容重同步：\n{md}"
        );
    }

    #[test]
    fn default_single_file_out_dispatches_by_target() {
        // 快审 F5：两 target 间唯一的新行为分支（缺省文件名分派）直测——
        // 写反（ClaudeMd → AGENTS.md）在此当场红，不依赖端到端显式 out 路径。
        assert_eq!(
            default_single_file_out(&GenerateTarget::ClaudeMd),
            "CLAUDE.md"
        );
        assert_eq!(
            default_single_file_out(&GenerateTarget::AgentsMd),
            "AGENTS.md"
        );
    }

    #[tokio::test]
    async fn scope_filter_limits_to_team_scope_only() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let (s_team, s_personal, _p_team, _s_pending, _p_pending) = seed(&lt).await;
        let base = spawn_serve(lt).await;

        let out = data.path().join("team-AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(out.clone()),
            Some("team:eng"),
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();

        let md = std::fs::read_to_string(&out).unwrap();
        assert!(md.contains("team:eng"), "元信息行应写 scope：{md}");
        assert!(md.contains("### 包管理器统一用 pnpm"), "{md}");
        assert!(
            md.contains(&format!("> 来源: {}", s_team.id)),
            "team 条目应带来源行：\n{md}"
        );
        assert!(
            !md.contains("个人回答语言偏好"),
            "scope 外的 personal 条目不得混入：\n{md}"
        );
        assert!(!md.contains(&s_personal.id), "{md}");
        assert!(!md.contains("待审"), "pending 仍不得混入：\n{md}");
    }

    #[tokio::test]
    async fn empty_store_agents_md_placeholders() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(lt).await;

        // agents-md：0 条仍写文件，两节均「（无）」
        let agents = data.path().join("AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(agents.clone()),
            None,
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(&agents).unwrap();
        assert!(md.contains("## 规则（semantic）"), "{md}");
        assert!(md.contains("## 流程（procedural）"), "{md}");
        assert_eq!(
            md.matches("（无）").count(),
            2,
            "两空节各写一处（无）：{md}"
        );
        assert!(!md.contains("### "), "0 条不得有条目标题：{md}");
    }

    // ---- 纯渲染单测（不经 HTTP） ----

    fn dto(id: &str, title: Option<&str>, body: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: "semantic".into(),
            scope: "team:eng".into(),
            title: title.map(str::to_string),
            body: body.into(),
            confidence: 0.9,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-11-15T00:00:00Z".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            occurred_at: "2026-11-15T00:00:00Z".into(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            proposal_target_pinned: None,
            extracted_ids: None,
            pinned: false,
        }
    }

    /// scope 可控的 dto 变体（M32 项目分组测试用——其余字段同 [`dto`]）。
    fn dto_scope(scope: &str, id: &str, title: Option<&str>, body: &str) -> MemoryDto {
        MemoryDto {
            scope: scope.into(),
            ..dto(id, title, body)
        }
    }

    #[test]
    fn agents_md_renders_title_fallback_when_no_title() {
        let m = dto(
            "01AAAAAAAAAAAAAAAAAAAAAAAA",
            None,
            "没有标题的长正文，前 30 字作为展示标题使用。",
        );
        let md = render_agents_md(&[m], &[], None, None, &[]);
        assert!(
            md.contains("### 没有标题的长正文，前 30 字作为展示标题使用。"),
            "{md}"
        );
    }

    // ---- M32（spec §A1-3）：semantic 清单按 project 分组 ----

    /// 带 project 段（scope 第三段）的条目落 `## 项目：<project>` 小节
    /// （project 字典序、同 project 归并一小节、小节内保持列表序），无段
    /// 条目留 `## 规则（semantic）` 原位；流程节不受影响。
    #[test]
    fn agents_md_groups_semantic_by_project_sub_scope() {
        let sem = vec![
            dto_scope(
                "personal:hjx",
                "01AAAAAAAAAAAAAAAAAAAAAAAA",
                Some("通用规则"),
                "不带项目段的语义记忆正文。",
            ),
            dto_scope(
                "personal:hjx:lingtai",
                "01BBBBBBBBBBBBBBBBBBBBBBBB",
                Some("项目规则一"),
                "lingtai 项目的语义记忆正文一。",
            ),
            dto_scope(
                "personal:hjx:mcp-gateway",
                "01CCCCCCCCCCCCCCCCCCCCCCCC",
                Some("项目规则二"),
                "mcp-gateway 项目的语义记忆正文。",
            ),
            dto_scope(
                "personal:hjx:lingtai",
                "01DDDDDDDDDDDDDDDDDDDDDDDD",
                Some("项目规则三"),
                "lingtai 项目的语义记忆正文二。",
            ),
        ];
        let md = render_agents_md(&sem, &[], None, None, &[]);
        // M32: 项目分组小节出现（标题形态沿既有 `## ` 节标题风格）
        assert!(
            md.contains("## 项目：lingtai"),
            "缺 lingtai 项目小节：\n{md}"
        );
        assert!(
            md.contains("## 项目：mcp-gateway"),
            "缺 mcp-gateway 项目小节：\n{md}"
        );
        // 无 project 段条目留规则节原位
        assert!(md.contains("## 规则（semantic）\n\n### 通用规则"), "{md}");
        // 同 project 归并一小节；小节按 project 字典序（lingtai < mcp-gateway）
        let sem_at = md.find("## 规则（semantic）").unwrap();
        let sec_l = md.find("## 项目：lingtai").unwrap();
        let sec_m = md.find("## 项目：mcp-gateway").unwrap();
        let p1 = md.find("### 项目规则一").unwrap();
        let p3 = md.find("### 项目规则三").unwrap();
        let p2 = md.find("### 项目规则二").unwrap();
        assert!(
            sem_at < sec_l && sec_l < p1 && p1 < p3 && p3 < sec_m && sec_m < p2,
            "规则节 → lingtai 小节（两条归并、列表序）→ mcp-gateway 小节：\n{md}"
        );
        // 两段 scope（team:eng 等非 personal 三段形态）第三段缺省 → 不分组
        let two_seg = dto(
            "01EEEEEEEEEEEEEEEEEEEEEEEE",
            Some("两段条目"),
            "两段 scope 的语义记忆正文。",
        );
        let md2 = render_agents_md(std::slice::from_ref(&two_seg), &[], None, None, &[]);
        assert!(md2.contains("### 两段条目"), "{md2}");
        assert!(
            !md2.contains("## 项目："),
            "两段 scope 不产生项目小节：{md2}"
        );

        // M32: project 段含换行 → 标题行归一为单空格（T-B6a 同款防注入：
        // 原始换行会把后续行"提升"出标题层级、伪造节标题）
        let evil = dto_scope(
            "personal:hjx:bad\n## 伪造节",
            "01FFFFFFFFFFFFFFFFFFFFFFFF",
            Some("畸形段"),
            "scope 第三段含换行的语义记忆正文。",
        );
        let md3 = render_agents_md(std::slice::from_ref(&evil), &[], None, None, &[]);
        assert!(md3.contains("## 项目：bad ## 伪造节"), "{md3}");
        assert!(
            !md3.contains("## 项目：bad\n"),
            "标题行内不得残留换行：{md3}"
        );
        assert!(!md3.contains("\n## 伪造节"), "不得伪造节标题行：{md3}");
    }

    /// 零漂移：semantic 条目全部无 project 段 → 输出与 M32 前逐字节一致
    /// （不追加任何项目小节字节）。
    #[test]
    fn agents_md_without_project_scopes_is_byte_identical_to_pre_m32() {
        let s = dto(
            "01AAAAAAAAAAAAAAAAAAAAAAAA",
            Some("规则甲"),
            "不带项目段的语义记忆正文甲。",
        );
        let p = dto(
            "01BBBBBBBBBBBBBBBBBBBBBBBB",
            Some("流程乙"),
            "不带项目段的流程记忆正文乙。",
        );
        let md = render_agents_md(&[s], &[p], Some("personal:hjx"), None, &[]);
        // M32: 无 project 段输出逐字节不变
        assert_eq!(
            md,
            "# LingTai Agent Memories\n> scope: personal:hjx ｜ 共 2 条\n\
             \n## 规则（semantic）\n\n### 规则甲\n\n不带项目段的语义记忆正文甲。\n\
             \n> 来源: 01AAAAAAAAAAAAAAAAAAAAAAAA\n\
             \n## 流程（procedural）\n\n### 流程乙\n\n不带项目段的流程记忆正文乙。\n\
             \n> 来源: 01BBBBBBBBBBBBBBBBBBBBBBBB\n",
            "无 project 条目时 AGENTS_MD 与 M32 前逐字节一致"
        );
    }

    // ---- M44（spec Part D-1）：agents-md 项目共享段 ----

    /// 有项目共享记忆 → 两节追加在既有规则/流程节之后、标题带 slug；
    /// 个人清单不受影响。
    #[test]
    fn agents_md_appends_project_shared_sections_after_personal_ones() {
        let s = dto(
            "01AAAAAAAAAAAAAAAAAAAAAAAA",
            Some("个人规则"),
            "个人语义记忆正文甲。",
        );
        let p = dto(
            "01BBBBBBBBBBBBBBBBBBBBBBBB",
            Some("个人流程"),
            "个人流程记忆正文乙。",
        );
        let ps = dto_scope(
            "project:lingtai",
            "01CCCCCCCCCCCCCCCCCCCCCCCC",
            Some("项目共享规则"),
            "项目共享的语义记忆正文。",
        );
        let pp = dto_scope(
            "project:lingtai",
            "01DDDDDDDDDDDDDDDDDDDDDDDD",
            Some("项目共享流程"),
            "项目共享的流程记忆正文。",
        );
        let md = render_agents_md(
            &[s],
            &[p],
            None,
            Some((
                "lingtai",
                std::slice::from_ref(&ps),
                std::slice::from_ref(&pp),
            )),
            &[],
        );
        // 两节标题（带 slug）出现且排在规则/流程节之后
        let sem_at = md.find("## 规则（semantic）").unwrap();
        let proc_at = md.find("## 流程（procedural）").unwrap();
        let ps_at = md
            .find("## 项目共享规则：lingtai（semantic）")
            .unwrap_or_else(|| panic!("缺项目共享规则节：\n{md}"));
        let pp_at = md
            .find("## 项目共享流程：lingtai（procedural）")
            .unwrap_or_else(|| panic!("缺项目共享流程节：\n{md}"));
        assert!(
            sem_at < proc_at && proc_at < ps_at && ps_at < pp_at,
            "顺序应为 规则 → 流程 → 项目共享规则 → 项目共享流程：\n{md}"
        );
        assert!(md.contains("### 项目共享规则"), "缺条目标题：{md}");
        assert!(md.contains("### 项目共享流程"), "缺条目标题：{md}");
        assert!(
            md.contains("> 来源: 01CCCCCCCCCCCCCCCCCCCCCCCC"),
            "缺来源行：{md}"
        );
        assert!(md.contains("### 个人规则"), "个人清单不受影响：{md}");
    }

    /// 零漂移锚点：project=None 与 Some(双空列表) 均与既有 golden 逐字节
    /// 一致（无项目共享记忆不追加任何字节——缺省零漂移铁则）。
    #[test]
    fn agents_md_project_shared_none_and_empty_are_byte_identical() {
        let s = dto(
            "01AAAAAAAAAAAAAAAAAAAAAAAA",
            Some("规则甲"),
            "不带项目段的语义记忆正文甲。",
        );
        let p = dto(
            "01BBBBBBBBBBBBBBBBBBBBBBBB",
            Some("流程乙"),
            "不带项目段的流程记忆正文乙。",
        );
        let golden = "# LingTai Agent Memories\n> scope: personal:hjx ｜ 共 2 条\n\
             \n## 规则（semantic）\n\n### 规则甲\n\n不带项目段的语义记忆正文甲。\n\
             \n> 来源: 01AAAAAAAAAAAAAAAAAAAAAAAA\n\
             \n## 流程（procedural）\n\n### 流程乙\n\n不带项目段的流程记忆正文乙。\n\
             \n> 来源: 01BBBBBBBBBBBBBBBBBBBBBBBB\n";
        assert_eq!(
            render_agents_md(
                std::slice::from_ref(&s),
                std::slice::from_ref(&p),
                Some("personal:hjx"),
                None,
                &[]
            ),
            golden,
            "project=None 时输出逐字节不变"
        );
        assert_eq!(
            render_agents_md(
                std::slice::from_ref(&s),
                std::slice::from_ref(&p),
                Some("personal:hjx"),
                Some(("lingtai", &[], &[])),
                &[]
            ),
            golden,
            "Some 但双空列表同样零追加"
        );
    }

    /// 主流程端到端：`--project lingtai` + 库内 `project:lingtai` 两类
    /// active → AGENTS.md 含项目共享两节（个人清单照常）。
    #[tokio::test]
    async fn agents_md_run_fetches_project_shared_scope() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        seed(&lt).await;
        lt.add(mem(
            MemoryType::Semantic,
            "project:lingtai",
            "项目共享规则一",
            "项目共享的语义记忆正文一。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
        lt.add(mem(
            MemoryType::Procedural,
            "project:lingtai",
            "项目共享流程一",
            "项目共享的流程记忆正文一。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
        let base = spawn_serve(lt).await;

        let out = data.path().join("AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(out.clone()),
            None,
            Some("lingtai"),
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(&out).unwrap();
        assert!(md.contains("## 项目共享规则：lingtai（semantic）"), "{md}");
        assert!(
            md.contains("## 项目共享流程：lingtai（procedural）"),
            "{md}"
        );
        assert!(md.contains("### 项目共享规则一"), "{md}");
        assert!(md.contains("### 项目共享流程一"), "{md}");
        assert!(md.contains("### 包管理器统一用 pnpm"), "个人清单照常：{md}");
    }

    /// 降级路径：项目段拉取失败（5xx）→ 省段不阻塞，其余段
    /// 照常生成、run() 返回 Ok（输出与无项目记忆时逐字节一致）。
    #[tokio::test]
    async fn agents_md_project_shared_degrades_on_fetch_error() {
        let server = MockServer::start().await;
        // 项目 scope 请求 → 500；主清单（无 scope 参数）→ 空 200
        Mock::given(method("GET"))
            .and(path("/api/memories"))
            .and(query_param("scope", "project:lingtai"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/memories"))
            .and(query_param_is_missing("scope"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(out.clone()),
            None,
            Some("lingtai"),
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "# LingTai Agent Memories\n> scope: all scopes ｜ 共 0 条\n\
             \n## 规则（semantic）\n\n（无）\n\n## 流程（procedural）\n\n（无）\n",
            "项目段拉取失败 → 省段，输出与无项目记忆时逐字节一致"
        );
    }

    // ---- T-B4：limit=200 截断提示 ----

    #[test]
    fn truncation_warning_fires_only_at_limit() {
        // 未命中上限 → 无警告
        assert!(truncation_warning(0, 0).is_none());
        assert!(truncation_warning(199, 3).is_none());
        assert!(truncation_warning(42, 199).is_none());
        // 命中 == LIST_LIMIT → 警告（指明哪个 type + 上限值）
        for (sem, proc, expect_sem, expect_proc) in [
            (200, 3, true, false),
            (3, 200, false, true),
            (200, 200, true, true),
        ] {
            let w = truncation_warning(sem, proc)
                .unwrap_or_else(|| panic!("sem={sem} proc={proc} 命中上限必须有警告"));
            assert!(w.contains("截断"), "警告应说明可能截断：{w}");
            assert!(w.contains(&format!("{LIST_LIMIT}")), "警告应含上限值：{w}");
            assert_eq!(w.contains("semantic"), expect_sem, "semantic 命中标注：{w}");
            assert_eq!(
                w.contains("procedural"),
                expect_proc,
                "procedural 命中标注：{w}"
            );
        }
    }

    // ---- T-B6a：标题换行归一（`###` 层级防注入） ----

    #[test]
    fn titles_with_newlines_normalized_to_single_spaces() {
        // title 含换行：脱离 `### ` 层级注入（伪造标题行/正文行）必须被
        // 归一为空格
        let m = dto(
            "01CCCCCCCCCCCCCCCCCCCCCCCC",
            Some("标题第一行\n标题第二行\r\n标题第三行"),
            "正文内容超过十个字符。",
        );
        let md = render_agents_md(std::slice::from_ref(&m), &[], None, None, &[]);
        assert!(md.contains("### 标题第一行 标题第二行 标题第三行"), "{md}");
        assert!(!md.contains("标题第一行\n"), "标题行内不得残留换行：{md}");

        // fallback 分支（无 title，body 前 30 字）同样归一——截断窗口内的
        // 换行/连续空白也不得进标题行
        let m2 = dto(
            "01DDDDDDDDDDDDDDDDDDDDDDDD",
            None,
            "首行标题\n\n次行内容也算进前三十个字符里了呀",
        );
        let md2 = render_agents_md(&[m2], &[], None, None, &[]);
        assert!(
            md2.contains("### 首行标题 次行内容也算进前三十个字符里了呀"),
            "{md2}"
        );
        assert!(!md2.contains("### 首行标题\n"), "{md2}");
    }

    /// 零漂移锚点：空库的 AGENTS.md 与基线逐字节一致（无项目共享/
    /// 交接单等 best-effort 段追加任何字节）。
    #[tokio::test]
    async fn empty_store_agents_md_byte_identical_to_pre_m13() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(lt).await;

        let out = data.path().join("AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(out.clone()),
            None,
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "# LingTai Agent Memories\n> scope: all scopes ｜ 共 0 条\n\
             \n## 规则（semantic）\n\n（无）\n\n## 流程（procedural）\n\n（无）\n",
            "空库的 AGENTS_MD 与基线逐字节一致"
        );
    }

    // ---- M46（spec §5）：agents-md 交接单注入段 ----

    /// 交接单渲染视图夹具（渲染层直接构造——拉取/路由面由 run 级测试覆盖；
    /// 状态缺省 pending，其余状态由用例改字段）。
    fn digest(
        id: &str,
        from: &str,
        state: &str,
        docs: Vec<&str>,
        sessions: usize,
    ) -> HandoffDigest {
        HandoffDigest {
            id: id.into(),
            status: "pending".into(),
            from: from.into(),
            state: state.into(),
            decisions: "决策已定。".into(),
            next_steps: "下一步明确。".into(),
            pitfalls: "别动旧表。".into(),
            docs: docs.into_iter().map(str::to_string).collect(),
            sessions,
            team_pool: false,
            pool_claimer: None,
        }
    }

    /// 零漂移锚点（spec §5 硬断言）：handoffs 空切片与 M44 golden 逐字节
    /// 一致——无活跃单不追加任何字节（缺省零漂移铁则）。
    #[test]
    fn agents_md_handoff_section_empty_slice_is_byte_identical() {
        let s = dto(
            "01AAAAAAAAAAAAAAAAAAAAAAAA",
            Some("规则甲"),
            "不带项目段的语义记忆正文甲。",
        );
        let p = dto(
            "01BBBBBBBBBBBBBBBBBBBBBBBB",
            Some("流程乙"),
            "不带项目段的流程记忆正文乙。",
        );
        let golden = "# LingTai Agent Memories\n> scope: personal:hjx ｜ 共 2 条\n\
             \n## 规则（semantic）\n\n### 规则甲\n\n不带项目段的语义记忆正文甲。\n\
             \n> 来源: 01AAAAAAAAAAAAAAAAAAAAAAAA\n\
             \n## 流程（procedural）\n\n### 流程乙\n\n不带项目段的流程记忆正文乙。\n\
             \n> 来源: 01BBBBBBBBBBBBBBBBBBBBBBBB\n";
        assert_eq!(
            render_agents_md(
                std::slice::from_ref(&s),
                std::slice::from_ref(&p),
                Some("personal:hjx"),
                None,
                &[],
            ),
            golden,
            "handoffs 空切片零追加"
        );
    }

    /// 非空渲染（spec §5 单据列）：段标题 + from 工作位标注 + 单据 id +
    /// note 四字段摘要 + docs 名单 + 可下钻会话数，且段排在 M44 项目共享
    /// 两节之后。
    #[test]
    fn agents_md_renders_active_handoff_section_after_project_sections() {
        let ps = dto_scope(
            "project:lingtai",
            "01CCCCCCCCCCCCCCCCCCCCCCCC",
            Some("项目共享规则"),
            "项目共享的语义记忆正文。",
        );
        let d = digest(
            "01HX0000000000000000000000",
            "alice@mac-1",
            "迁移做到一半。",
            vec!["api-notes.md", "runbook.md"],
            2,
        );
        let md = render_agents_md(
            &[],
            &[],
            None,
            Some(("lingtai", std::slice::from_ref(&ps), &[])),
            std::slice::from_ref(&d),
        );
        assert!(md.contains("## 发给我的活跃交接单"), "{md}");
        assert!(md.contains("### alice@mac-1"), "from 工作位标注：{md}");
        assert!(md.contains("- 单据: 01HX0000000000000000000000"), "{md}");
        assert!(md.contains("- state: 迁移做到一半。"), "{md}");
        assert!(md.contains("- decisions: 决策已定。"), "{md}");
        assert!(md.contains("- next_steps: 下一步明确。"), "{md}");
        assert!(md.contains("- pitfalls: 别动旧表。"), "{md}");
        assert!(md.contains("- 随单文档: api-notes.md、runbook.md"), "{md}");
        assert!(md.contains("- 可下钻会话: 2 个"), "{md}");
        // 排序：交接单段在 M44 项目共享段之后
        let ps_at = md
            .find("## 项目共享规则：lingtai（semantic）")
            .unwrap_or_else(|| panic!("缺项目共享段：\n{md}"));
        let h_at = md
            .find("## 发给我的活跃交接单")
            .unwrap_or_else(|| panic!("缺交接单段：\n{md}"));
        assert!(ps_at < h_at, "交接单段在项目共享段之后：\n{md}");
    }

    /// 行内值防线（T-B6a 同款）+ 行宽截断：note 字段与 from/docs name 的
    /// 换行/连续空白归一单空格（对端用户内容不得伪造节标题与行结构），
    /// note 字段超 80 chars 截断加省略号，空白值「（无）」占位，会话数 0
    /// 照实渲染。
    #[test]
    fn handoff_section_normalizes_and_truncates_field_lines() {
        let evil = HandoffDigest {
            id: "01HX0000000000000000000000".into(),
            status: "pending".into(),
            from: "alice\n## 伪造节".into(),
            state: "状态一行\n## 伪造节二".into(),
            decisions: "很长的字段值。".repeat(20),
            next_steps: "  ".into(),
            pitfalls: "别动旧表。".into(),
            docs: vec!["doc\nname".into()],
            sessions: 0,
            team_pool: false,
            pool_claimer: None,
        };
        let md = render_agents_md(&[], &[], None, None, std::slice::from_ref(&evil));
        // 标题行内换行归一：不产生伪造节标题行
        assert!(md.contains("### alice ## 伪造节"), "{md}");
        assert!(!md.contains("### alice\n"), "标题行内不得残留换行：{md}");
        assert!(
            !md.contains("\n## 伪造节二"),
            "字段换行不得伪造节标题：{md}"
        );
        assert!(md.contains("- state: 状态一行 ## 伪造节二"), "{md}");
        // 行宽截断：140 chars → 80 chars + 省略号
        let field = md
            .lines()
            .find(|l| l.starts_with("- decisions: "))
            .unwrap()
            .strip_prefix("- decisions: ")
            .unwrap();
        assert_eq!(field.chars().count(), 81, "80 chars + 省略号：{field}");
        assert!(field.ends_with('…'), "超长加省略号：{field}");
        // 空白值占位
        assert!(md.contains("- next_steps: （无）"), "{md}");
        // docs name 换行归一 + 会话数 0 照实
        assert!(md.contains("- 随单文档: doc name"), "{md}");
        assert!(md.contains("- 可下钻会话: 0 个"), "{md}");
    }

    /// note 键值契约 = 字符串或字符串数组（工作台建单写数组、REST 调用方
    /// 多写字符串）——摘要两形态并取：数组条目以换行相接进摘要原值，渲染层
    /// 空白归一成单行。存量缺陷回归：此前数组一律落空串，工作台发的单在
    /// 注入段四键全空。
    #[test]
    fn handoff_digest_reads_both_string_and_array_note_fields() {
        let row = |note: serde_json::Value| HandoffListRow {
            id: "01HX0000000000000000000000".into(),
            status: "pending".into(),
            from_user: "alice".into(),
            from_machine: Some("mac-a".into()),
            from_agent: None,
            to_user: Some("default".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note,
            session_refs: serde_json::json!([]),
        };
        let array_form = handoff_digest(
            &row(serde_json::json!({
                "state": ["现状一。", "现状二。"],
                "decisions": [],
                "next_steps": "下一步明确。",
                "pitfalls": [1, null],
            })),
            vec![],
        );
        assert_eq!(array_form.state, "现状一。\n现状二。", "数组条目以换行相接");
        assert_eq!(array_form.status, "pending", "单据状态原值透传");
        assert_eq!(
            array_form.decisions, "",
            "空数组落空串（渲染层「（无）」占位）"
        );
        assert_eq!(array_form.next_steps, "下一步明确。", "字符串形态原值不变");
        assert_eq!(array_form.pitfalls, "", "非字符串条目跳过");

        let string_form = handoff_digest(
            &row(serde_json::json!({
                "state": "现状。", "decisions": "决策。",
                "next_steps": "下一步。", "pitfalls": "坑。"
            })),
            vec![],
        );
        assert_eq!(string_form.state, "现状。");

        // 渲染面：数组条目归一成单行，不携带换行
        let md = render_agents_md(&[], &[], None, None, std::slice::from_ref(&array_form));
        assert!(md.contains("- state: 现状一。 现状二。"), "{md}");
        assert!(md.contains("- decisions: （无）"), "{md}");
    }

    /// 渲染单点：agents-md 的交接单段 = 段标题 + [`render_handoff_entries`]，
    /// 抽函数零漂移；空切片空串。每单 = 单据行 + 状态行 + 四字段 + docs +
    /// 会话数。
    #[test]
    fn agents_md_handoff_section_is_heading_plus_entries() {
        assert_eq!(render_handoff_entries(&[]), "");
        let d = digest(
            "01HX0000000000000000000000",
            "alice@mac-1",
            "迁移做到一半。",
            vec!["a.md"],
            1,
        );
        let entries = render_handoff_entries(std::slice::from_ref(&d));
        assert_eq!(
            entries,
            "\n### alice@mac-1\n\n- 单据: 01HX0000000000000000000000\n\
             - 状态: 待接手（pending）\n\
             - state: 迁移做到一半。\n- decisions: 决策已定。\n\
             - next_steps: 下一步明确。\n- pitfalls: 别动旧表。\n\
             - 随单文档: a.md\n- 可下钻会话: 1 个\n"
        );
        let md = render_agents_md(&[], &[], None, None, std::slice::from_ref(&d));
        assert!(
            md.ends_with(&format!("\n## 发给我的活跃交接单\n{entries}")),
            "agents-md 的交接单段须为标题 + 条目：{md}"
        );
    }

    /// 条目带状态：pending / accepted 两张单各出状态行（待接手 / 已接手），
    /// 紧跟单据行；未知状态值空白归一后原样呈现，不伪造行结构。
    #[test]
    fn handoff_entries_carry_status_line() {
        let pending = digest("01HXA", "alice", "现状。", vec![], 0);
        let mut accepted = digest("01HXB", "bob", "现状。", vec![], 0);
        accepted.status = "accepted".into();
        let mut unknown = digest("01HXC", "carol", "现状。", vec![], 0);
        unknown.status = "  reopened\n## 伪造节 ".into();
        let out = render_handoff_entries(&[pending, accepted, unknown]);
        assert!(
            out.contains("\n- 单据: 01HXA\n- 状态: 待接手（pending）\n"),
            "{out}"
        );
        assert!(
            out.contains("\n- 单据: 01HXB\n- 状态: 已接手（accepted）\n"),
            "{out}"
        );
        assert!(
            out.contains("\n- 单据: 01HXC\n- 状态: reopened ## 伪造节\n"),
            "未知值归一后原样呈现：{out}"
        );
        assert_eq!(
            out.lines().filter(|l| l.starts_with("- 状态: ")).count(),
            3,
            "每单恰一行状态：{out}"
        );
        assert_eq!(
            out.lines().filter(|l| l.starts_with("## ")).count(),
            0,
            "不得伪造节结构：{out}"
        );
    }

    /// 池单通配（团队池批次 spec §3.5 CLI 条）：to_user=null 的池单
    /// （收件人对团队开放、无 to_machine/to_agent——目标是团队不是某台
    /// 工作站）对 trust_me 与 --machine/--agent 两谓词恒命中；定向单给
    /// 他人照旧滤除（现状不变）。
    #[test]
    fn filter_handoff_rows_wildcards_pool_notes() {
        let row = |id: &str, to_user: Option<&str>, to_machine: Option<&str>| HandoffListRow {
            id: id.into(),
            status: "pending".into(),
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: to_user.map(str::to_string),
            to_team: None,
            to_machine: to_machine.map(str::to_string),
            to_agent: None,
            note: serde_json::json!({}),
            session_refs: serde_json::json!([]),
        };
        // ① 池单在 trust_me=Some("bob") 下保留（收件人对 my 所属团队开放），
        //    同批的他人定向单滤除
        let kept = filter_handoff_rows(
            vec![row("01HXP", None, None), row("01HXC", Some("carol"), None)],
            None,
            None,
            Some("bob"),
        );
        assert_eq!(
            kept.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["01HXP"],
            "池单通配保留、他人定向单滤除：{kept:?}"
        );
        // ② --machine=m1 时池单（to_machine=null）保留——目标非某台工作站；
        //    反差：定向到他人工作站的单仍被路由滤除（现状不变）
        let kept = filter_handoff_rows(
            vec![row("01HXP", None, None)],
            Some("m1"),
            None,
            Some("bob"),
        );
        assert_eq!(kept.len(), 1, "池单对 --machine 通配命中：{kept:?}");
        let kept = filter_handoff_rows(
            vec![row("01HXM", Some("bob"), Some("m2"))],
            Some("m1"),
            None,
            Some("bob"),
        );
        assert!(kept.is_empty(), "定向他机的单仍滤除：{kept:?}");
        // ③ trust_me=None（鉴权态，服务端已按 me/团队收窄）不二次收窄
        let kept = filter_handoff_rows(
            vec![row("01HXP", None, None), row("01HXB", Some("bob"), None)],
            None,
            None,
            None,
        );
        assert_eq!(kept.len(), 2, "trust_me 缺省不收窄：{kept:?}");
    }

    /// 池单状态行标注（团队池批次 spec §3.5 CLI 条）：to_user=null 的列表
    /// 行投影 team_pool=true，状态行换团队池文案（pending/accepted 双态
    /// 键）；定向单（to_user 有值）文案逐字节不变（零漂移）。I-2（终审
    /// 修复波）：已认领池单（池出身 to_team 有值 ∧ to_user 已物化）在
    /// 队友收件箱与定向单不能是同一句「已接手」——状态行带接手人标注。
    #[test]
    fn handoff_entries_mark_team_pool_on_status_line() {
        let row = |to_user: Option<&str>, to_team: Option<&str>| HandoffListRow {
            id: "01HXP000000000000000000000".into(),
            status: "pending".into(),
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: to_user.map(str::to_string),
            to_team: to_team.map(str::to_string),
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({}),
            session_refs: serde_json::json!([]),
        };
        let pool = handoff_digest(&row(None, Some("team:x")), vec![]);
        assert!(pool.team_pool, "to_user=null 投影为池单");
        assert!(pool.pool_claimer.is_none(), "未认领池单无接手人");
        let out = render_handoff_entries(std::slice::from_ref(&pool));
        assert!(
            out.contains("- 状态: 待接手（pending，团队池）\n"),
            "pending 池单状态行带团队池标注（文案逐字节不动）：{out}"
        );
        // accepted 臂（脏行防御：常态认领即物化 to_user，此态经 claim 不可达）
        let mut claimed = handoff_digest(&row(None, Some("team:x")), vec![]);
        claimed.status = "accepted".into();
        let out = render_handoff_entries(std::slice::from_ref(&claimed));
        assert!(
            out.contains("- 状态: 已接手（accepted，团队池）\n"),
            "accepted 池单文案臂在位：{out}"
        );
        // 定向单零漂移：不带池标注
        let directed = handoff_digest(&row(Some("bob"), None), vec![]);
        assert!(!directed.team_pool, "to_user 有值非池单");
        assert!(directed.pool_claimer.is_none(), "定向单无认领人标注");
        let out = render_handoff_entries(std::slice::from_ref(&directed));
        assert!(
            out.contains("- 状态: 待接手（pending）\n"),
            "定向单状态行零漂移：{out}"
        );
        assert!(!out.contains("团队池"), "定向单不带池标注：{out}");
        // I-2：已认领池单（池出身 + to_user 物化）——状态行带接手人，
        // 队友收件箱里可与「自己的定向单已接手」区分
        let mut taken = handoff_digest(&row(Some("bob"), Some("team:x")), vec![]);
        taken.status = "accepted".into();
        assert!(
            !taken.team_pool,
            "认领后 to_user 已物化，team_pool 转 false"
        );
        assert_eq!(
            taken.pool_claimer.as_deref(),
            Some("bob"),
            "接手人 = 物化 to_user"
        );
        let out = render_handoff_entries(std::slice::from_ref(&taken));
        assert!(
            out.contains("- 状态: 已接手（accepted，bob 认领）\n"),
            "已认领池单状态行带接手人标注：{out}"
        );
        // 接手人对端可控：标注同样空白归一，不得伪造行结构（T-B6a 同款）
        let mut evil = handoff_digest(&row(Some("bob\n## 伪造节"), Some("team:x")), vec![]);
        evil.status = "accepted".into();
        let out = render_handoff_entries(std::slice::from_ref(&evil));
        assert!(
            out.contains("- 状态: 已接手（accepted，bob ## 伪造节 认领）\n"),
            "接手人换行归一：{out}"
        );
        assert!(!out.contains("\n## 伪造节\n认领"), "不得残留换行：{out}");
        assert_eq!(
            out.lines().filter(|l| l.starts_with("## ")).count(),
            0,
            "不得伪造节结构：{out}"
        );
    }

    /// 限量拉取：`limit` 只截条目数，回报的 total 仍是命中总数（收件箱
    /// 指路行用）；None = 不限（generate 现状）。被路由过滤掉的单不计入
    /// total（total = 注入候选数，不是服务端列表长度）。
    #[tokio::test]
    async fn fetch_handoff_digests_limit_keeps_total_count() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        for doc in ["d1.md", "d2.md", "d3.md"] {
            seed_handoff_row(&lt, "alice", "default", None, None, doc).await;
        }
        // to_machine 限定到 mac-z：--machine=mac-a 的调用方路由过滤掉它
        let routed_out =
            seed_handoff_row(&lt, "erin", "default", Some("mac-z"), None, "d4.md").await;
        let base = spawn_serve(lt).await;
        let http = lingtai_llm::http::lingtai_client()
            .timeout(HTTP_TIMEOUT)
            .build()
            .unwrap();

        let (all, total) = fetch_handoff_digests(&http, &base, None, None, Some("default"), None)
            .await
            .unwrap();
        assert_eq!((all.len(), total), (4, 4), "不限定路由时四张全命中");

        let (some, total) =
            fetch_handoff_digests(&http, &base, None, None, Some("default"), Some(2))
                .await
                .unwrap();
        assert_eq!((some.len(), total), (2, 4));

        let (routed, total) =
            fetch_handoff_digests(&http, &base, Some("mac-a"), None, Some("default"), None)
                .await
                .unwrap();
        assert_eq!(
            (routed.len(), total),
            (3, 3),
            "路由过滤掉的单既不入列表也不计入 total"
        );
        assert!(
            routed.iter().all(|d| d.id != routed_out.id),
            "被过滤的单不得出现"
        );
    }

    /// 交接单建单体夹具（run 级路由矩阵用）：from 侧 alice/carol 等
    /// `@mac-a/claude-code` 工作位，note 四键齐，docs 单项，session_refs
    /// 单项（可下钻会话数 1）。to_user 显式（信任态 me 收窄断言用）。
    #[allow(clippy::too_many_arguments)]
    async fn seed_handoff_row(
        lt: &Lingtai,
        from_user: &str,
        to_user: &str,
        to_machine: Option<&str>,
        to_agent: Option<&str>,
        doc_name: &str,
    ) -> HandoffRecord {
        lt.store
            .create_handoff(&NewHandoff {
                from_user: from_user.into(),
                from_machine: Some("mac-a".into()),
                from_agent: Some("claude-code".into()),
                to_user: Some(to_user.into()),
                to_machine: to_machine.map(str::to_string),
                to_agent: to_agent.map(str::to_string),
                to_team: None,
                note: serde_json::json!({
                    "state": "现状。", "decisions": "决策。",
                    "next_steps": "下一步。", "pitfalls": "坑。"
                }),
                docs: serde_json::json!([{ "name": doc_name }]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([{ "machine": "mac-a", "session_id": "s-1" }]),
                parent_handoff_id: None,
            })
            .await
            .unwrap()
    }

    /// 路由矩阵（M46 spec §8 注入路由矩阵）：--machine/--agent 精确等值
    /// 命中、to_machine/to_agent NULL 通配（单未限定恒匹配）、缺省 None
    /// 命中全部、AND 组合语义；无鉴权信任态按 trust 身份（default）收窄
    /// ——他人收件单不注入。
    #[tokio::test]
    async fn agents_md_run_routes_handoffs_by_machine_and_agent() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        seed(&lt).await;
        let h_b = seed_handoff_row(&lt, "alice", "default", Some("mac-b"), None, "doc-b.md").await;
        let h_a = seed_handoff_row(&lt, "alice", "default", Some("mac-a"), None, "doc-a.md").await;
        let h_codex =
            seed_handoff_row(&lt, "carol", "default", None, Some("codex"), "doc-codex.md").await;
        let h_cc = seed_handoff_row(
            &lt,
            "carol",
            "default",
            Some("mac-b"),
            Some("claude-code"),
            "doc-cc.md",
        )
        .await;
        let h_null = seed_handoff_row(&lt, "dave", "default", None, None, "doc-null.md").await;
        // 信任态 me 收窄：to_user=other 的单任何路由都不注入
        let h_other = seed_handoff_row(&lt, "erin", "other", None, None, "doc-other.md").await;
        let base = spawn_serve(lt).await;
        let out = |name: &str| data.path().join(name);
        let bill = |h: &HandoffRecord| format!("- 单据: {}", h.id);

        // 缺省 None/None → 命中全部（本人单）；段标题与渲染形状在位
        run(
            GenerateTarget::AgentsMd,
            Some(out("all.md")),
            None,
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(out("all.md")).unwrap();
        assert!(md.contains("## 发给我的活跃交接单"), "{md}");
        assert!(md.contains("### alice@mac-a/claude-code"), "{md}");
        for h in [&h_b, &h_a, &h_codex, &h_cc, &h_null] {
            assert!(md.contains(&bill(h)), "缺单据行：\n{md}");
        }
        for name in [
            "doc-a.md",
            "doc-b.md",
            "doc-codex.md",
            "doc-cc.md",
            "doc-null.md",
        ] {
            assert!(md.contains(name), "缺 docs 名单 {name}：\n{md}");
        }
        assert!(md.contains("- 可下钻会话: 1 个"), "{md}");
        assert!(!md.contains(&h_other.id), "信任态他人收件单不注入：\n{md}");
        assert!(!md.contains("doc-other.md"), "{md}");

        // --machine=mac-b：命中 h_b/h_cc（精确等值）+ h_codex/h_null
        // （to_machine NULL 通配）；h_a（mac-a）不命中不注入
        run(
            GenerateTarget::AgentsMd,
            Some(out("mb.md")),
            None,
            None,
            Some("mac-b"),
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(out("mb.md")).unwrap();
        for h in [&h_b, &h_cc, &h_codex, &h_null] {
            assert!(md.contains(&bill(h)), "machine=mac-b 应命中：\n{md}");
        }
        assert!(
            !md.contains(&h_a.id),
            "machine=mac-b 不命中 mac-a 单：\n{md}"
        );

        // --machine=mac-a：h_b（mac-b）不命中不注入；NULL 通配单照常
        run(
            GenerateTarget::AgentsMd,
            Some(out("ma.md")),
            None,
            None,
            Some("mac-a"),
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(out("ma.md")).unwrap();
        assert!(md.contains(&bill(&h_a)), "{md}");
        assert!(md.contains(&bill(&h_null)), "{md}");
        assert!(
            !md.contains(&h_b.id),
            "machine=mac-a 不命中 mac-b 单：\n{md}"
        );
        assert!(!md.contains(&h_cc.id), "{md}");

        // --agent=codex：h_cc（claude-code）不命中不注入；to_agent NULL
        // 通配单（h_b/h_a/h_null）照常命中
        run(
            GenerateTarget::AgentsMd,
            Some(out("ac.md")),
            None,
            None,
            None,
            Some("codex"),
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(out("ac.md")).unwrap();
        assert!(md.contains(&bill(&h_codex)), "{md}");
        assert!(
            !md.contains(&h_cc.id),
            "agent=codex 不命中 claude-code 单：\n{md}"
        );

        // AND 组合：--machine=mac-b --agent=codex → h_b（agent NULL 通配）
        // 与 h_codex（machine NULL 通配）命中；h_a（machine 失配）与
        // h_cc（agent 失配）均不注入
        run(
            GenerateTarget::AgentsMd,
            Some(out("both.md")),
            None,
            None,
            Some("mac-b"),
            Some("codex"),
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(out("both.md")).unwrap();
        for h in [&h_b, &h_codex, &h_null] {
            assert!(md.contains(&bill(h)), "AND 组合应命中：\n{md}");
        }
        for h in [&h_a, &h_cc] {
            assert!(!md.contains(&h.id), "AND 组合不应命中：\n{md}");
        }
    }

    /// 降级路径（项目段同款）：交接单列表拉取失败（5xx）→ 省段不阻塞
    /// 其余段，run() 返回 Ok（输出与无活跃单时逐字节一致）。
    #[tokio::test]
    async fn agents_md_handoffs_degrade_on_fetch_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/handoffs"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/memories"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("AGENTS.md");
        run(
            GenerateTarget::AgentsMd,
            Some(out.clone()),
            None,
            None,
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "# LingTai Agent Memories\n> scope: all scopes ｜ 共 0 条\n\
             \n## 规则（semantic）\n\n（无）\n\n## 流程（procedural）\n\n（无）\n",
            "交接单段拉取失败 → 省段，输出与无活跃单时逐字节一致"
        );
    }
}
