//! gen 子命令：从 serve 的 active 记忆渲染 Agent 规则文件
//! （`AGENTS.md` / Cursor rules）。gen 是 CLI 远程消费方——**只走 REST**
//! （T6 的列表端点 `GET /api/memories`），绝不直连 Store。
//!
//! - 数据获取：semantic 与 procedural 各一次请求（端点单 type），均
//!   `status=active`、`limit=200`；`--scope` 省略时**整个 query 参数不传**
//!   （端点对空串参数报 400——绝不传空串；CLI 侧把空白 scope 归一为省略）。
//! - agents-md：单文件，`## 规则（semantic）` / `## 流程（procedural）`
//!   两分节，空节写「（无）」；0 条仍写文件。M13-TB 起头部另含
//!   `## 最近会话摘要（L0·未经审核）` 段——`GET /api/l0` 成功才包含
//!   （404/503/请求失败 → 降级省段不阻塞其余段，stderr 一行提示；
//!   零 transcripts 的空摘要同样无该段——缺省空库输出与 M13 前逐字节
//!   一致）。**cursor-rules 目标不拉 L0、不加该段**（spec §12.9-2）。
//!   M32（spec §A1-3）起 semantic 清单按 scope 第三段（project）分组：
//!   带 project 段的条目落 `## 项目：<project>` 小节（字典序），无段条目
//!   留规则节原位——全部条目无 project 段时输出逐字节不变（零漂移）。
//!   M44（spec Part D-1）起 agents-md 另含项目共享两节
//!   `## 项目共享规则：<slug>（semantic）` / `## 项目共享流程：<slug>`
//!   `（procedural）`——slug 取 `--project`（缺省 basename $PWD，与 hooks
//!   session-end 的 project 列同口径），按 `scope=project:<slug>` 各拉
//!   一类清单，追加在既有节之后；双空列表或拉取失败（warn 省段不阻塞，
//!   L0 同款降级）→ 不追加任何字节（零漂移）。**cursor-rules 目标不做
//!   项目拉取、不加该两节**。
//! - cursor-rules：每条一文件 `<out>/lingtai-<id>.md`（frontmatter 仅
//!   `description` 一键，无 paths 无 triggers）；0 条不建目录。
//! - 服务端定位与 doctor 同链：`resolve_client`（`LINGTAI_URL` env >
//!   `~/.lingtai/config.toml` > 默认）+ 全部请求共享一个超时 Client。

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lingtai_mcp::MemoryDto;

use crate::cli::args::GenTarget;
use crate::config::settings::resolve_client;

/// agents-md 缺省输出文件（cwd 下）。
pub const DEFAULT_AGENTS_MD: &str = "AGENTS.md";
/// cursor-rules 缺省输出目录（cwd 下）。
pub const DEFAULT_CURSOR_RULES_DIR: &str = ".cursor/rules";
/// 列表拉取上限（对外契约：与端点缺省 100 不同，gen 固定 200）。
const LIST_LIMIT: usize = 200;
/// 两次列表请求共用的整体超时（doctor 同款共享超时 Client 模式；
/// limit=200 的响应体大于 doctor 的探活请求，放宽到 10s）。
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// gen 子命令入口：解析服务端地址后走 [`run`]。
pub fn execute(
    target: GenTarget,
    out: Option<PathBuf>,
    scope: Option<String>,
    project: Option<String>,
    settings_path: Option<&Path>,
) -> Result<()> {
    let client = resolve_client(settings_path)?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run(
        target,
        out,
        scope.as_deref(),
        project.as_deref(),
        &base,
        auth.as_deref(),
    ))
}

/// T-B4（T8-M1）：语义/流程两类列表是否命中 LIST_LIMIT 上限 → 截断警告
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
    Some(format!(
        "警告：{} 列表命中 {LIST_LIMIT} 条拉取上限，结果可能截断（服务端条目多于上限时未全量拉取）",
        hit.join(" 与 ")
    ))
}

/// 拉取 + 渲染 + 落盘 + stdout 汇总（execute 与测试共用；`base` 指向 serve 根；
/// `auth` 为可选鉴权 token——M8-T2 经 default_headers 注入全部请求）。
pub(crate) async fn run(
    target: GenTarget,
    out: Option<PathBuf>,
    scope: Option<&str>,
    project: Option<&str>,
    base: &reqwest::Url,
    auth: Option<&str>,
) -> Result<()> {
    // 空白 scope 视为省略（跨全部 scope）——绝不把空串发给端点（400 语义）
    let scope = scope.map(str::trim).filter(|s| !s.is_empty());
    let http = reqwest::Client::builder()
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

    match target {
        GenTarget::AgentsMd => {
            // L0 段（M13-TB）：best-effort 拉取——失败（含 404 开关关 /
            // 503 LLM 失败 / 网络错）降级省段，绝不阻塞其余段（spec
            // §12.9-2 降级路径；端点语义见 serve l0 模块）
            let l0 = match fetch_l0(&http, base).await {
                Ok(l) => Some(l),
                Err(e) => {
                    eprintln!("提示：L0 会话摘要不可用（{e:#}），本次生成不含该段");
                    None
                }
            };
            // M44（spec Part D-1）：项目共享段——`scope=project:<slug>` 两类
            // 清单 best-effort 拉取（L0 同款降级：失败省段不阻塞其余段）
            let project = match fetch_project_shared(&http, base, project).await {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("提示：项目共享段不可用（{e:#}），本次生成不含该段");
                    None
                }
            };
            let path = out.unwrap_or_else(|| PathBuf::from(DEFAULT_AGENTS_MD));
            std::fs::write(
                &path,
                render_agents_md(
                    &semantic,
                    &procedural,
                    scope,
                    l0.as_ref(),
                    project.as_ref().map(|p| {
                        (
                            p.slug.as_str(),
                            p.semantic.as_slice(),
                            p.procedural.as_slice(),
                        )
                    }),
                ),
            )
            .with_context(|| format!("写 {} 失败", path.display()))?;
            println!("已生成 {}（{} 条 active 记忆）", path.display(), total);
        }
        GenTarget::CursorRules => {
            // cursor rules 不加 L0（spec §12.9-2）——连请求都不发
            let dir = out.unwrap_or_else(|| PathBuf::from(DEFAULT_CURSOR_RULES_DIR));
            let paths = write_cursor_rules(&semantic, &procedural, &dir)?;
            for p in &paths {
                println!("{}", p.display());
            }
            println!(
                "共生成 {} 个规则文件（scope: {}）",
                paths.len(),
                scope.unwrap_or("all scopes")
            );
        }
    }
    Ok(())
}

/// `GET /api/memories?type=<t>&status=active[&scope=<s>]&limit=200` → Dto 列表。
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

/// L0 会话摘要（`GET /api/l0` 的消费面——`generated_at`/`cached` 键
/// 忽略，只取正文）。
#[derive(serde::Deserialize, Debug)]
pub(crate) struct L0Summary {
    pub(crate) summary: String,
}

/// `GET /api/l0` → L0 摘要（M13-TB）。失败即 `Err`（网络错 / 非 2xx /
/// 解码失败）——调用方降级省段，不阻塞生成。
async fn fetch_l0(http: &reqwest::Client, base: &reqwest::Url) -> Result<L0Summary> {
    let url = base.join("/api/l0").context("join /api/l0")?;
    let resp = http.get(url).send().await.context("GET /api/l0")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("GET /api/l0 failed: {status}: {body}");
    }
    resp.json::<L0Summary>()
        .await
        .context("decode /api/l0 response")
}

/// 项目共享段数据（M44 spec Part D-1）：slug + `project:<slug>` scope 的
/// semantic/procedural 两列表（渲染层裁定去留：双空零追加——零漂移铁则）。
struct ProjectShared {
    slug: String,
    semantic: Vec<MemoryDto>,
    procedural: Vec<MemoryDto>,
}

/// 项目共享段拉取（M44 spec Part D-1）：slug 先取 `--project` 显式值
/// （空白归一为省略，scope 同款），缺省 basename(current_dir)——与 hooks
/// session-end 的 project 列同口径；随后按 `scope=project:<slug>` 各拉
/// semantic/procedural 一类。cwd 不可得或无文件名段 → Ok(None)（省段；
/// 在文件系统根目录跑 gen 属病态用法，静默降级不添噪）。任一请求失败
/// → Err（调用方 L0 同款降级：warn 省段不阻塞）。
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

/// agents-md 全文：头部 + 元信息行 + L0 段（可选，M13-TB）+ 规则/流程
/// 两分节（空节写「（无）」）+ 项目共享两节（可选，M44 spec Part D-1）。
/// `l0` 为 None 或空摘要时**不追加任何字节**——与 M13 前的输出逐字节
/// 一致（零 transcripts 的零漂移铁则）。M32（spec §A1-3）起 semantic
/// 清单经 [`semantic_sections`] 按 project 分组（无 project 条目时同样
/// 逐字节不变）。M44 起 `project` 为 None 或双空列表时同样不追加任何
/// 字节（缺省零漂移）；非空时在既有节之后追加
/// `## 项目共享规则：<slug>（semantic）` / `## 项目共享流程：<slug>`
/// `（procedural）` 两节（经 [`section`]→[`section_of`]，与既有节同一
/// 渲染形状；slug 进 `## ` 层级行按 T-B6a 归一——仅展示，不改拉取键）。
pub(crate) fn render_agents_md(
    semantic: &[MemoryDto],
    procedural: &[MemoryDto],
    scope: Option<&str>,
    l0: Option<&L0Summary>,
    project: Option<(&str, &[MemoryDto], &[MemoryDto])>,
) -> String {
    let mut md = String::new();
    md.push_str("# LingTai Agent Memories\n");
    md.push_str(&format!(
        "> scope: {} ｜ 共 {} 条\n",
        scope.unwrap_or("all scopes"),
        semantic.len() + procedural.len()
    ));
    if let Some(summary) = l0.map(|l| l.summary.trim()).filter(|s| !s.is_empty()) {
        md.push_str(&format!("\n## 最近会话摘要（L0·未经审核）\n\n{summary}\n"));
    }
    md.push_str(&semantic_sections(semantic));
    md.push_str(&section("## 流程（procedural）", procedural));
    // M44（spec Part D-1）：None 或双空列表零追加（缺省零漂移铁则）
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
    md
}

/// scope 的 project 段（M32，spec §A1-3）：第三段 `split(':').nth(2)`
/// （`personal:<owner>:<project>` 的 project——与 encode 产侧/upgrade
/// 继承同一抽取口径）。两段 scope / 空第三段 → None（不分组）。
fn project_of(scope: &str) -> Option<&str> {
    let p = scope.split(':').nth(2)?;
    (!p.is_empty()).then_some(p)
}

/// semantic 清单 + 项目小节（M32，spec §A1-3）：scope 带第三段 project
/// 的条目落 `## 项目：<project>` 小节（标题形态沿既有 `## ` 节标题风格；
/// project 按字典序排小节——确定性，同 project 归并一小节、小节内保持
/// 列表序），无段条目留 `## 规则（semantic）` 原位。全部条目均无
/// project 段 → 不追加任何项目小节（输出与 M32 前逐字节一致）；条目
/// 全落项目小节时规则节写「（无）」（节恒渲染，空节占位惯例）。
fn semantic_sections(semantic: &[MemoryDto]) -> String {
    let mut plain: Vec<&MemoryDto> = Vec::new();
    let mut by_project: std::collections::BTreeMap<&str, Vec<&MemoryDto>> =
        std::collections::BTreeMap::new();
    for m in semantic {
        // M32: 项目分组（spec §A1-3）——scope 第三段决定归属小节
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
/// M32 起分组条目切片是借用聚合（`&[&MemoryDto]`），本体下沉
/// [`section_of`]；本函数保持 `&[MemoryDto]` 入参（procedural 等整列表
/// 调用点零漂移）。
fn section(heading: &str, mems: &[MemoryDto]) -> String {
    section_of(heading, &mems.iter().collect::<Vec<_>>())
}

/// [`section`] 的借用聚合内核（M32 semantic 项目分组共用同一渲染形状）。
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

/// 每条一文件 `<dir>/lingtai-<id>.md`，返回生成路径（顺序同入参）。
/// 0 条时不创建目录（--out 目录仅在有条目时创建）。
///
/// 生成前先清理**本工具命名空间**的旧产物（`lingtai-*.md`，T-B6b/T8-M3）：
/// 上轮生成、本轮已不在服务端的规则文件必须清掉——重生成不得留"幽灵规则"。
/// 只清 `lingtai-` 前缀的 `.md`：--out 目录属用户，其他文件一律不动。
pub(crate) fn write_cursor_rules(
    semantic: &[MemoryDto],
    procedural: &[MemoryDto],
    dir: &Path,
) -> Result<Vec<PathBuf>> {
    if dir.is_dir() {
        for entry in std::fs::read_dir(dir)
            .with_context(|| format!("扫描规则目录 {} 失败", dir.display()))?
        {
            let path = entry?.path();
            let stale = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("lingtai-") && n.ends_with(".md"));
            if stale {
                std::fs::remove_file(&path)
                    .with_context(|| format!("清理旧规则文件 {} 失败", path.display()))?;
            }
        }
    }
    let mems: Vec<&MemoryDto> = semantic.iter().chain(procedural.iter()).collect();
    if mems.is_empty() {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(dir).with_context(|| format!("创建规则目录 {} 失败", dir.display()))?;
    let mut paths = Vec::with_capacity(mems.len());
    for m in mems {
        // id 是 ULID（Crockford base32），文件名安全；此处仅防御性拒绝
        // 路径分隔符与相对段（gen 消费 REST，服务端异常数据不得越出 --out 目录）
        if m.id.is_empty() || m.id.contains(['/', '\\']) || m.id.contains("..") {
            bail!("非法记忆 id（不能作文件名）: {:?}", m.id);
        }
        let path = dir.join(format!("lingtai-{}.md", m.id));
        std::fs::write(&path, render_cursor_rule(m))
            .with_context(|| format!("写 {} 失败", path.display()))?;
        paths.push(path);
    }
    Ok(paths)
}

/// 单条 cursor rule 文件：frontmatter（仅 `description` 一键）+ 空行 +
/// 标题行 + 正文。description 用 JSON 双引号串（YAML 兼容），title 里的
/// 冒号/引号/换行不会裂出第二个键。
pub(crate) fn render_cursor_rule(m: &MemoryDto) -> String {
    let title = display_title(m);
    let description = serde_json::to_string(&title).unwrap_or_else(|_| "\"\"".into());
    format!(
        "---\ndescription: {description}\n---\n\n# {title}\n\n{}\n",
        m.body.trim()
    )
}

/// 展示标题：非空 title 优先，否则 body 前 30 字（超长加省略号，
/// 与 search 表格的 title_or_body 同口径）。
/// 换行/连续空白一律归一为单空格（T-B6a，T8-M2）：标题要进 `### `/`# `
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

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_core::Lingtai;
    use lingtai_core::llm::{ChatCfg, ChatClient};
    use lingtai_core::model::Memory;
    use lingtai_core::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript};
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_serve::l0::GenState;
    use lingtai_serve::{AppState, build_router};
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
        }
    }

    /// 起假 serve：in-process `build_router`（tempdir 数据目录）于 127.0.0.1:0
    /// 随机端口——gen 生产路径走 reqwest 真实 HTTP，tower oneshot 无法承载
    /// （同 doctor 测试的先例：走真实 HTTP 的一律起真 listener）。记忆播种经
    /// 共享的 `Lingtai` 门面（ui_state 同款），active/pending 精确可控。
    async fn spawn_serve(lt: Arc<Lingtai>) -> reqwest::Url {
        spawn_serve_with_gen(lt, lingtai_serve::l0::GenState::default()).await
    }

    /// 同 [`spawn_serve`]，但显式注入 `/api/l0` 运行态（M13-TB 的 L0 段
    /// 测试用——chat 指向 wiremock / 关开关等）。
    async fn spawn_serve_with_gen(
        lt: Arc<Lingtai>,
        l0: lingtai_serve::l0::GenState,
    ) -> reqwest::Url {
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router(AppState {
            lt,
            governance: lingtai_serve::governance::GovernanceGate::default(),
            l0,
            mcp: MemServer {
                backend,
                default_scope: "personal:default".into(),
            },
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
            GenTarget::AgentsMd,
            Some(out.clone()),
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
    async fn cursor_rules_writes_one_file_per_active_memory() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let (s_team, s_personal, p_team, _s_pending, p_pending) = seed(&lt).await;
        let base = spawn_serve(lt).await;

        let rules = data.path().join(".cursor/rules");
        run(
            GenTarget::CursorRules,
            Some(rules.clone()),
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();

        // 3 条 active 各一文件，文件名 lingtai-<id>.md
        let mut files = 0;
        for m in [&s_team, &s_personal, &p_team] {
            let f = rules.join(format!("lingtai-{}.md", m.id));
            let content = std::fs::read_to_string(&f).unwrap();
            assert!(
                content.starts_with("---\n"),
                "应以 frontmatter 开头：{content}"
            );
            assert!(
                content.contains("description:"),
                "frontmatter 缺 description：{content}"
            );
            assert!(
                !content.contains("paths"),
                "frontmatter 不得含 paths：{content}"
            );
            assert!(
                !content.contains("triggers"),
                "frontmatter 不得含 triggers：{content}"
            );
            assert!(
                content.contains(m.title.as_ref().unwrap().as_str()),
                "缺标题：{content}"
            );
            assert!(content.contains(m.body.trim()), "缺正文：{content}");
            files += 1;
        }
        assert_eq!(files, 3);
        // pending 不产文件；目录内恰 3 个文件
        assert!(!rules.join(format!("lingtai-{}.md", p_pending.id)).exists());
        assert_eq!(std::fs::read_dir(&rules).unwrap().count(), 3);
    }

    #[tokio::test]
    async fn scope_filter_limits_to_team_scope_only() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let (s_team, s_personal, _p_team, _s_pending, _p_pending) = seed(&lt).await;
        let base = spawn_serve(lt).await;

        let out = data.path().join("team-AGENTS.md");
        run(
            GenTarget::AgentsMd,
            Some(out.clone()),
            Some("team:eng"),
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
    async fn empty_store_agents_md_placeholders_and_no_cursor_dir() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(lt).await;

        // agents-md：0 条仍写文件，两节均「（无）」
        let agents = data.path().join("AGENTS.md");
        run(
            GenTarget::AgentsMd,
            Some(agents.clone()),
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

        // cursor-rules：0 条不建目录
        let rules = data.path().join("rules");
        run(
            GenTarget::CursorRules,
            Some(rules.clone()),
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        assert!(!rules.exists(), "0 条时不得创建 --out 目录");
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
        let md = render_agents_md(&[m], &[], None, None, None);
        assert!(
            md.contains("### 没有标题的长正文，前 30 字作为展示标题使用。"),
            "{md}"
        );
    }

    #[test]
    fn cursor_rule_frontmatter_escapes_yaml_specials() {
        // title 含冒号/引号：description 必须是带引号的标量（冒号裸写会产生第二个 YAML 键）
        let m = dto(
            "01BBBBBBBBBBBBBBBBBBBBBBBB",
            Some("标题: 带\"引号\"与#井号"),
            "正文内容超过十个字符。",
        );
        let rule = render_cursor_rule(&m);
        assert!(
            rule.starts_with("---\ndescription: \""),
            "description 应为双引号标量：{rule}"
        );
        assert!(
            rule.contains("---\n\n# "),
            "frontmatter 后应有空行 + 标题行：{rule}"
        );
        assert!(!rule.contains("paths"), "{rule}");
        assert!(!rule.contains("triggers"), "{rule}");
    }

    #[test]
    fn write_cursor_rules_rejects_unsafe_ids() {
        let bad = dto("../etc/passwd", Some("t"), "正文内容超过十个字符。");
        let dir = tempfile::tempdir().unwrap();
        assert!(
            write_cursor_rules(&[bad], &[], dir.path()).is_err(),
            "含路径段的 id 必须被拒（防越出 --out 目录）"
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
        let md = render_agents_md(&sem, &[], None, None, None);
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
        let md2 = render_agents_md(std::slice::from_ref(&two_seg), &[], None, None, None);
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
        let md3 = render_agents_md(std::slice::from_ref(&evil), &[], None, None, None);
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
        let md = render_agents_md(&[s], &[p], Some("personal:hjx"), None, None);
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
            None,
            Some((
                "lingtai",
                std::slice::from_ref(&ps),
                std::slice::from_ref(&pp),
            )),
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
                None
            ),
            golden,
            "project=None 时输出逐字节不变"
        );
        assert_eq!(
            render_agents_md(
                std::slice::from_ref(&s),
                std::slice::from_ref(&p),
                Some("personal:hjx"),
                None,
                Some(("lingtai", &[], &[]))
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
            GenTarget::AgentsMd,
            Some(out.clone()),
            None,
            Some("lingtai"),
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

    /// 降级路径（L0 同款）：项目段拉取失败（5xx）→ 省段不阻塞，其余段
    /// 照常生成、run() 返回 Ok（输出与无项目记忆时逐字节一致）。
    #[tokio::test]
    async fn agents_md_project_shared_degrades_on_fetch_error() {
        let server = MockServer::start().await;
        // 项目 scope 请求 → 500；主清单（无 scope 参数）→ 空 200；/api/l0 → 404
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
        Mock::given(method("GET"))
            .and(path("/api/l0"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("AGENTS.md");
        run(
            GenTarget::AgentsMd,
            Some(out.clone()),
            None,
            Some("lingtai"),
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
        // title 含换行：脱离 `### `/`# ` 层级注入（伪造标题行/正文行）必须被
        // 归一为空格——agents-md 与 cursor-rules 两条渲染路径同口径
        let m = dto(
            "01CCCCCCCCCCCCCCCCCCCCCCCC",
            Some("标题第一行\n标题第二行\r\n标题第三行"),
            "正文内容超过十个字符。",
        );
        let md = render_agents_md(std::slice::from_ref(&m), &[], None, None, None);
        assert!(md.contains("### 标题第一行 标题第二行 标题第三行"), "{md}");
        assert!(!md.contains("标题第一行\n"), "标题行内不得残留换行：{md}");

        let rule = render_cursor_rule(&m);
        assert!(
            rule.contains("# 标题第一行 标题第二行 标题第三行"),
            "{rule}"
        );
        // frontmatter description 是 JSON 串（换行转义），标题行本体不得带换行
        let title_line = rule.lines().find(|l| l.starts_with("# ")).unwrap();
        assert_eq!(title_line, "# 标题第一行 标题第二行 标题第三行");

        // fallback 分支（无 title，body 前 30 字）同样归一——截断窗口内的
        // 换行/连续空白也不得进标题行
        let m2 = dto(
            "01DDDDDDDDDDDDDDDDDDDDDDDD",
            None,
            "首行标题\n\n次行内容也算进前三十个字符里了呀",
        );
        let md2 = render_agents_md(&[m2], &[], None, None, None);
        assert!(
            md2.contains("### 首行标题 次行内容也算进前三十个字符里了呀"),
            "{md2}"
        );
        assert!(!md2.contains("### 首行标题\n"), "{md2}");
    }

    // ---- T-B6b：cursor-rules 生成前清理本工具命名空间旧文件 ----

    #[test]
    fn cursor_rules_cleans_stale_lingtai_files_but_keeps_others() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();
        // 上一轮生成的旧规则（id 已不在服务端）+ 用户自置文件
        std::fs::write(
            dir.path().join("lingtai-01OLDDDDDDDDDDDDDDDDDDDDDD.md"),
            "旧规则",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("lingtai-01EXPIREDDDDDDDDDDDDDDDDD.md"),
            "另一条旧规则",
        )
        .unwrap();
        std::fs::write(dir.path().join("user-rule.md"), "用户自己的规则文件").unwrap();
        std::fs::write(dir.path().join("lingtai-notes.txt"), "非 .md 的同前缀文件").unwrap();

        let m = dto(
            "01EEEEEEEEEEEEEEEEEEEEEEEE",
            Some("现行规则"),
            "现行规则的正文内容。",
        );
        let paths = write_cursor_rules(&[m], &[], dir.path()).unwrap();

        // 旧 lingtai-*.md 已清；用户文件与非 .md 同前缀文件不动
        assert!(
            !dir.path()
                .join("lingtai-01OLDDDDDDDDDDDDDDDDDDDDDD.md")
                .exists(),
            "旧规则文件必须清理"
        );
        assert!(
            !dir.path()
                .join("lingtai-01EXPIREDDDDDDDDDDDDDDDDD.md")
                .exists(),
            "旧规则文件必须清理"
        );
        assert!(
            dir.path().join("user-rule.md").exists(),
            "非本工具命名空间文件不得动"
        );
        assert!(
            dir.path().join("lingtai-notes.txt").exists(),
            "非 .md 的同前缀文件不得动"
        );
        assert_eq!(paths.len(), 1);
        assert!(paths[0].ends_with("lingtai-01EEEEEEEEEEEEEEEEEEEEEEEE.md"));
    }

    #[test]
    fn cursor_rules_cleans_stale_files_even_when_zero_memories() {
        // 0 条 active 重生成：旧 lingtai-*.md 也必须清掉（不得留幽灵规则）；
        // 不新建目录、不动用户文件
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();
        std::fs::write(
            dir.path().join("lingtai-01GONEGONEGONEGONEGONEGON.md"),
            "幽灵规则",
        )
        .unwrap();
        std::fs::write(dir.path().join("keep.md"), "用户文件").unwrap();

        let paths = write_cursor_rules(&[], &[], dir.path()).unwrap();
        assert!(paths.is_empty());
        assert!(
            !dir.path()
                .join("lingtai-01GONEGONEGONEGONEGONEGON.md")
                .exists(),
            "0 条重生成也必须清幽灵规则"
        );
        assert!(dir.path().join("keep.md").exists());
    }

    // ---- M13-TB：L0 段（AGENTS_MD 头部；cursor rules 不加） ----

    async fn seed_transcript(lt: &Lingtai, session: &str, content: &str) {
        lt.store
            .upsert_transcript(&NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: session.into(),
                agent: "claude-code".into(),
                content: content.into(),
            })
            .await
            .unwrap();
    }

    /// 假 chat：`/chat/completions` 恒回 `content`（200），返回接好线的
    /// GenState（chat 在位）。
    async fn gen_with_chat(content: &str) -> GenState {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": content}}]
            })))
            .mount(&server)
            .await;
        GenState {
            chat: Some(std::sync::Arc::new(
                ChatClient::new(&ChatCfg {
                    base_url: server.uri(),
                    model: "test-chat-model".into(),
                    api_key: None,
                    enable_thinking: None,
                })
                .unwrap(),
            )),
            ..GenState::default()
        }
    }

    /// L0 段在头部：`## 最近会话摘要（L0·未经审核）` 位于规则分节之前、
    /// 正文为端点返回的摘要；cursor rules 目标不加该段。
    #[tokio::test]
    async fn agents_md_includes_l0_head_section_when_endpoint_succeeds() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        seed(&lt).await;
        seed_transcript(&lt, "s-1", "会话内容：讨论了迁移方案。").await;
        let base = spawn_serve_with_gen(
            Arc::clone(&lt),
            gen_with_chat("会话要点一：迁移方案敲定。\n会话要点二：回滚脚本就绪。").await,
        )
        .await;

        let out = data.path().join("AGENTS.md");
        run(
            GenTarget::AgentsMd,
            Some(out.clone()),
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(&out).unwrap();
        let l0_at = md.find("## 最近会话摘要（L0·未经审核）").expect(&md);
        let rules_at = md.find("## 规则（semantic）").expect(&md);
        assert!(l0_at < rules_at, "L0 段在规则分节之前：{md}");
        assert!(md.contains("会话要点一：迁移方案敲定。"), "{md}");
        assert!(md.contains("会话要点二：回滚脚本就绪。"), "{md}");
        assert!(
            md.contains("### 包管理器统一用 pnpm"),
            "其余段不受影响：{md}"
        );

        // cursor rules 不加 L0（spec §12.9-2）：文件正文不得含该段
        let rules = data.path().join("rules");
        run(
            GenTarget::CursorRules,
            Some(rules.clone()),
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        for entry in std::fs::read_dir(&rules).unwrap() {
            let content = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(
                !content.contains("L0·未经审核"),
                "cursor rules 不加 L0：{content}"
            );
        }
    }

    /// 降级路径：503（LLM 失败）与 404（`[gen] l0 = false`）→ 无该段、
    /// 其余段照常生成、run() 返回 Ok（不阻塞）。
    #[tokio::test]
    async fn agents_md_l0_degrades_on_503_and_404_without_blocking() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        seed(&lt).await;
        seed_transcript(&lt, "s-1", "有 transcripts 才会真的打到 LLM。").await;

        // 503：chat 在位但上游 5xx
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(500).set_body_string("upstream down"))
            .mount(&server)
            .await;
        let gen_503 = GenState {
            chat: Some(Arc::new(
                ChatClient::new(&ChatCfg {
                    base_url: server.uri(),
                    model: "test-chat-model".into(),
                    api_key: None,
                    enable_thinking: None,
                })
                .unwrap(),
            )),
            ..GenState::default()
        };
        let base = spawn_serve_with_gen(Arc::clone(&lt), gen_503).await;
        let out = data.path().join("a-503.md");
        run(
            GenTarget::AgentsMd,
            Some(out.clone()),
            None,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(&out).unwrap();
        assert!(!md.contains("L0·未经审核"), "503 → 降级省段：{md}");
        assert!(
            md.contains("### 包管理器统一用 pnpm"),
            "其余段不受阻塞：{md}"
        );

        // 404：`[gen] l0 = false`（R-M13-6 配置性关停）
        let gen_off = GenState {
            l0: false,
            ..GenState::default()
        };
        let base_off = spawn_serve_with_gen(Arc::clone(&lt), gen_off).await;
        let out = data.path().join("a-404.md");
        run(
            GenTarget::AgentsMd,
            Some(out.clone()),
            None,
            None,
            &base_off,
            None,
        )
        .await
        .unwrap();
        let md = std::fs::read_to_string(&out).unwrap();
        assert!(!md.contains("L0·未经审核"), "404 → 降级省段：{md}");
        assert!(md.contains("## 流程（procedural）"), "其余段不受阻塞：{md}");
    }

    /// 零 transcripts 零漂移：缺省配置（l0 开、无 chat、空库）的 AGENTS_MD
    /// 与 M13 前逐字节一致（空摘要形态不追加任何字节）。
    #[tokio::test]
    async fn empty_store_agents_md_byte_identical_to_pre_m13() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(lt).await;

        let out = data.path().join("AGENTS.md");
        run(
            GenTarget::AgentsMd,
            Some(out.clone()),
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
            "零 transcripts 的 AGENTS_MD 与 M13 前逐字节一致"
        );
    }

    /// 纯渲染：Some(非空) → 段在头；Some(空白摘要) / None → 无段。
    #[test]
    fn render_l0_section_presence_rules() {
        let m = dto(
            "01AAAAAAAAAAAAAAAAAAAAAAAA",
            Some("标题"),
            "正文内容超过十个字符。",
        );
        let l0 = L0Summary {
            summary: "  摘要正文。\n".into(),
        };
        let md = render_agents_md(std::slice::from_ref(&m), &[], None, Some(&l0), None);
        assert!(
            md.contains("## 最近会话摘要（L0·未经审核）\n\n摘要正文。\n"),
            "{md}"
        );
        // 空白摘要 → 无段（零 transcripts 空形态同路径）
        let blank = L0Summary {
            summary: "   ".into(),
        };
        let md = render_agents_md(&[m], &[], None, Some(&blank), None);
        assert!(!md.contains("L0"), "空白摘要不得出段：{md}");
    }
}
