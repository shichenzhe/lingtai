//! 他牌记忆/rules 导入 `lingtai memory import`（入库编排，spec §1/§3）。
//!
//! 编排链：文件收集（`--path` 目录递归 `.md`/`.mdc` 或单文件）
//! → 逐文件 [`parsers::parse_file_with_format`]（auto 先逐文件嗅探）→
//! `--scope`/`--type` 批级覆盖（覆盖含解析值；type 缺省 `semantic`）→
//! mtime（epoch 秒）→ source 键 `import:<fmt>:<rel>#<n>`（跨文件唯一，
//! n 为文件内拆条序号）→ 逐条 `POST /api/memories/upsert-by-source`。
//!
//! **body 形态按端点契约逐字段对齐**（source/title/body/type/
//! scope/tags/mtime）：直 active、confidence 0.6、source 键幂等；`mtime` 是
//! f64 epoch 秒（spec §2 的「mtime RFC3339」措辞在通道契约前让位）。
//!
//! 计数语义（客户端先行内容比对守门）：预检拉全量
//! active 条目建 source→body 映射；同 source 且 body 相同 → 不发请求计
//! 「unchanged」（服务端内容比对守门的客户端镜像——发了也是 no-op）；
//! 否则 POST，按响应分计：`created` → imported、`skipped_stale` → skipped、
//! 其余 → updated。`--dry-run` 解析 + 报告零网络；`--limit N` 全批条目
//! 截断（超出计 skipped）。逐条 400（服务端内容校验拒，如 semantic body
//! <10 字符）计 skipped 不阻断整批；其余非成功状态（鉴权/路由/服务端
//! 错误）整体失败。
//!
//! **边界（备案）**：`extra_sources`（mirror frontmatter sources /
//! agents-md 来源 ULID）无法经本通道上送——upsert-by-source 端点只收单个
//! `source` 键，update 分支仅在「请求 source 精确命中既有条目」时合并
//! sources，PATCH/edit-proposal 均不经 sources，POST /api/memories（可带
//! sources）恒落 pending 违反直 active 裁定。导入条目的机器
//! source 即 `import:` 键（溯源留驻源文件，认领口不受影响）。

pub mod parsers;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::json;

use crate::cli::args::ImportArgs;
use crate::cli::commands::list_active;
use crate::cli::i18n::{ct, ctf};
use parsers::{Format, ParsedEntry, parse_file, parse_file_with_format};

/// 单请求整体超时（与 ingest 同额）。
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// source 键前缀（非 `lt:` 前缀合法惰性；服务端
/// `memories_by_source_prefix("import:")` 现成认领口）。
const SOURCE_PREFIX: &str = "import:";
/// `--type` 缺省（spec §1）。
const DEFAULT_TYPE: &str = "semantic";

/// upsert-by-source 端点响应（`status` 键
/// 不消费——governance 门禁落 pending 的如实透出对导入方不可操作）。
#[derive(Debug, Deserialize)]
struct UpsertResponse {
    id: String,
    created: bool,
    #[serde(default)]
    skipped_stale: bool,
}

/// 导入报告（ingest `ImportReport` 风格）：`skipped` = 超 limit 截断 +
/// stale 拒更 + 400 内容校验拒；`entries` 为截断前解析总数。
#[derive(Debug, Default, PartialEq)]
pub struct ImportReport {
    /// 成功解析的文件数
    pub files: usize,
    /// 读取/解析失败跳过的文件数
    pub skipped_files: usize,
    /// 解析条目总数（limit 截断前）
    pub entries: usize,
    /// 新建（响应 created=true）
    pub imported: usize,
    /// 内容变化更新（服务端 update 分支）
    pub updated: usize,
    /// 内容相同 no-op（客户端守门零请求）
    pub unchanged: usize,
    /// 超 limit 截断 + stale + 400 拒
    pub skipped: usize,
}

/// 单文件的报告行数据（逐文件行聚合用）。
#[derive(Debug, Default)]
struct FileStat {
    /// 该文件解析条数
    parsed: usize,
    /// 进入导入窗（limit 内）
    kept: usize,
    /// 超 limit 截断
    limit_skipped: usize,
    /// 服务端 400 拒（内容校验）
    rejected: usize,
    /// 读取/解析失败原因（Some = 整文件跳过）
    failed: Option<String>,
}

/// 子命令入口：服务端定位同 ingest 链（`LINGTAI_URL`/`LINGTAI_TOKEN`
/// env > `~/.lingtai/config.toml` > 默认/不发送），编排走 [`run_with`]。
pub fn run(args: ImportArgs) -> Result<()> {
    let ImportArgs {
        format,
        path,
        scope,
        r#type,
        dry_run,
        limit,
        config,
    } = args;
    let c = crate::config::settings::resolve_client(config.as_deref())?;
    let base = reqwest::Url::parse(&c.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", c.server_url))?;
    let auth = c.effective_auth_token().map(str::to_string);
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_with(
        format,
        path,
        scope.as_deref(),
        r#type.as_deref(),
        dry_run,
        limit,
        &base,
        auth.as_deref(),
    ))?;
    Ok(())
}

/// 导入本体（run 与测试共用；`base` 为 serve 根，`auth` 可选鉴权 token）。
/// 逐文件行 + 尾部汇总行打 stdout（数据通道），告警走 tracing（stderr）。
// 参数面沿 CLI flag 直传位置风格（generate/eval 同款豁免）
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_with(
    format: Format,
    path: Option<PathBuf>,
    scope_override: Option<&str>,
    type_override: Option<&str>,
    dry_run: bool,
    limit: Option<usize>,
    base: &reqwest::Url,
    auth: Option<&str>,
) -> Result<ImportReport> {
    // 早期校验：--type/--scope 形状非法即整体失败（否则逐条必然被服务端
    // 400 拒，报告噪音无意义）
    if let Some(t) = type_override {
        lingtai_types::model::MemoryType::from_str(t)
            .map_err(|e| anyhow::anyhow!("--type 非法：{e}"))?;
    }
    if let Some(s) = scope_override.filter(|s| !is_valid_scope_shape(s)) {
        bail!("--scope 须形如 personal:<user> / team:<team> / project:<project>，got {s:?}");
    }
    // 根解析：--path 缺省 `.`；目录递归收集 .md/.mdc，文件则单文件
    let root = path.unwrap_or_else(|| PathBuf::from("."));
    if !root.exists() {
        bail!("--path 不存在：{}", root.display());
    }
    let files: Vec<PathBuf> = if root.is_dir() {
        let mut fs = collect_md_files(&root)?;
        fs.sort();
        fs
    } else {
        vec![root.clone()]
    };

    // 解析 + mtime + source 键（文件级失败计 skipped_files 不阻断整批）
    let mut rep = ImportReport::default();
    let mut stats: Vec<(String, FileStat)> = Vec::new();
    let mut pending: Vec<(usize, String, ParsedEntry, f64)> = Vec::new();
    for f in &files {
        let rel = rel_of(&root, f);
        let mtime = match file_mtime(f) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(rel = %rel, error = %e, "import: 读 mtime 失败跳过");
                rep.skipped_files += 1;
                stats.push((
                    rel,
                    FileStat {
                        failed: Some(ctf("import.why.mtime", &[("e", &format!("{e:#}"))])),
                        ..FileStat::default()
                    },
                ));
                continue;
            }
        };
        // auto 需要实际命中格式名（source 键）；显式格式直接用（避免重复嗅探）
        let parsed = if matches!(format, Format::Auto) {
            parse_file_with_format(f, format)
        } else {
            parse_file(f, format).map(|es| (format, es))
        };
        match parsed {
            Ok((fmt, entries)) => {
                rep.files += 1;
                rep.entries += entries.len();
                let idx = stats.len();
                stats.push((
                    rel.clone(),
                    FileStat {
                        parsed: entries.len(),
                        ..Default::default()
                    },
                ));
                for (n, e) in entries.into_iter().enumerate() {
                    let source =
                        format!("{SOURCE_PREFIX}{}:{}#{n}", parsers::fmt_key_name(fmt), rel);
                    pending.push((idx, source, e, mtime));
                }
            }
            Err(e) => {
                tracing::warn!(rel = %rel, error = %e, "import: 解析失败跳过");
                rep.skipped_files += 1;
                stats.push((
                    rel,
                    FileStat {
                        failed: Some(ctf("import.why.parse", &[("e", &format!("{e:#}"))])),
                        ..FileStat::default()
                    },
                ));
            }
        }
    }

    // --limit：全批条目截断（超出计 skipped，归属其所在文件行）
    let win = limit.unwrap_or(usize::MAX).min(pending.len());
    for (i, (idx, source, _, _)) in pending.iter().enumerate() {
        let st = &mut stats[*idx].1;
        if i < win {
            st.kept += 1;
        } else {
            st.limit_skipped += 1;
            rep.skipped += 1;
            tracing::debug!(source = %source, "import: 超 limit 截断");
        }
    }

    if !dry_run && win > 0 {
        let client = lingtai_llm::http::lingtai_client()
            .timeout(HTTP_TIMEOUT)
            .default_headers(lingtai_mcp::auth_headers(auth))
            .build()
            .context("构造 HTTP 客户端失败")?;
        // 预检：拉全量 active 条目（跨 scope）建 import: source → body 映射
        // ——内容比对守门；列表窗 = 分页上限，窗外
        // 条目照常 POST，仅计数归 updated 而非 unchanged——写正确性不受影响）
        let existing: HashMap<String, String> = list_active::list_all_active(&client, base, None)
            .await
            .context("import 预检拉取 /api/memories 失败")?
            .into_iter()
            .flat_map(|m| {
                let body = m.body;
                m.sources
                    .into_iter()
                    .filter(|s| s.starts_with(SOURCE_PREFIX))
                    .map(move |s| (s, body.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let url = base
            .join("/api/memories/upsert-by-source")
            .context("join /api/memories/upsert-by-source")?;
        for (idx, source, e, mtime) in pending.iter().take(win) {
            // 客户端守门：同 source 且 body 相同 → no-op 零请求（服务端
            // 内容比对守门的镜像——发了也是 Unchanged，不推高 modified_at）
            if existing.get(source).is_some_and(|b| b == &e.body) {
                rep.unchanged += 1;
                tracing::debug!(source = %source, "import: 内容相同 no-op");
                continue;
            }
            let scope = scope_override.or(e.scope.as_deref());
            let mtype = type_override.or(e.mtype.as_deref()).unwrap_or(DEFAULT_TYPE);
            let resp = client
                .post(url.clone())
                .json(&json!({
                    "source": source,
                    "title": e.title,
                    "body": e.body,
                    "type": mtype,
                    // None → null：端点 Option + serde(default) 与缺席等价（落
                    // 服务端缺省回填——单 token/无鉴权态 personal:default）
                    "scope": scope,
                    "tags": e.tags,
                    "mtime": mtime,
                    // 本家 mirror 的 TTL 读回透传（None →
                    // null 与缺席等价——端点保旧值/永续，watch 客户端零漂移）
                    "expires_at": e.expires_at,
                    // 本家 mirror 的 prospective 两键读回透传
                    //（None → null 与缺席等价——端点保旧值/普通记忆，
                    // watch 客户端零漂移；fired 状态一并还原）
                    "trigger_at": e.trigger_at,
                    "fired_at": e.fired_at,
                    // 本家 mirror 的发生时间读回透传（None → null 与缺席
                    // 等价——端点保旧 / 取创建时刻）
                    "occurred_at": e.occurred_at,
                    // 本家 mirror 的置顶位读回透传（None → null 与缺席等价
                    // ——端点保留既有行的置顶位）
                    "pinned": e.pinned,
                }))
                .send()
                .await
                .with_context(|| format!("POST /api/memories/upsert-by-source（{source}）"))?;
            let status = resp.status();
            if status == reqwest::StatusCode::BAD_REQUEST {
                // 该条内容被服务端校验拒（semantic/procedural body <10 字符
                // 等）——计 skipped 不阻断整批
                let text = resp.text().await.unwrap_or_default();
                tracing::warn!(source = %source, status = %status, body = %text,
                    "import: 条目被服务端校验拒（计入 skipped）");
                rep.skipped += 1;
                stats[*idx].1.rejected += 1;
                continue;
            }
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                bail!("POST /api/memories/upsert-by-source failed ({source}): {status}: {text}");
            }
            let up: UpsertResponse = resp
                .json()
                .await
                .context("decode /api/memories/upsert-by-source response")?;
            if up.skipped_stale {
                tracing::warn!(source = %source, id = %up.id,
                    "import: 服务端条目较新（skipped_stale），保留服务端版本");
                rep.skipped += 1;
            } else if up.created {
                rep.imported += 1;
            } else {
                rep.updated += 1;
            }
        }
    }

    // 报告：逐文件行（条数 / 跳过原因）+ 尾部汇总行（stdout 数据通道）
    for (rel, st) in &stats {
        if let Some(why) = &st.failed {
            println!("{}", ctf("import.skip_file", &[("rel", rel), ("why", why)]));
            continue;
        }
        let mut notes = Vec::new();
        if st.limit_skipped > 0 {
            notes.push(ctf(
                "import.note.limit",
                &[("n", &st.limit_skipped.to_string())],
            ));
        }
        if st.rejected > 0 {
            notes.push(ctf(
                "import.note.rejected",
                &[("n", &st.rejected.to_string())],
            ));
        }
        let note = if notes.is_empty() {
            String::new()
        } else {
            ctf(
                "import.note.wrap",
                &[("notes", &notes.join(&ct("import.note.joiner")))],
            )
        };
        println!(
            "{}",
            ctf(
                "import.file_count",
                &[("rel", rel), ("n", &st.parsed.to_string()), ("note", &note)]
            )
        );
    }
    if dry_run {
        println!(
            "{}",
            ctf(
                "import.dry_done",
                &[
                    ("files", &rep.files.to_string()),
                    ("entries", &rep.entries.to_string()),
                    ("win", &win.to_string()),
                    ("skipped", &rep.skipped.to_string()),
                    ("failed", &rep.skipped_files.to_string()),
                ],
            )
        );
    } else {
        println!(
            "{}",
            ctf(
                "import.done",
                &[
                    ("files", &rep.files.to_string()),
                    ("entries", &rep.entries.to_string()),
                    ("imported", &rep.imported.to_string()),
                    ("updated", &rep.updated.to_string()),
                    ("unchanged", &rep.unchanged.to_string()),
                    ("skipped", &rep.skipped.to_string()),
                    ("failed", &rep.skipped_files.to_string()),
                ],
            )
        );
    }
    Ok(rep)
}

/// 递归收集 dir 下全部 `.md`/`.mdc` 文件（大小写不敏感——与 sniff 的
/// `.mdc` 判定同宽）。目录符号链接不跟随（`symlink_metadata` 判真身，
/// 防 `--path` 下含 symlink 环无限递归；文件 symlink 照常收集——读时
/// 失败走文件级 skipped 容错）。
fn collect_md_files(dir: &Path) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            // entry.file_type() 基于 symlink_metadata——目录 symlink 的
            // file_type() 是 symlink 而非 dir，is_dir() 恒 false 即不跟随。
            if entry.file_type()?.is_dir() {
                walk(&path, out)?;
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("mdc"))
            {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, &mut out)?;
    Ok(out)
}

/// 文件相对根的 POSIX 形路径（目录根 strip_prefix；单文件根取文件名——
/// 绝不把绝对路径带进 source 键；分隔符统一 `/`，`lt:file:` 键同口径）。
fn rel_of(root: &Path, file: &Path) -> String {
    let rel = match file.strip_prefix(root) {
        Ok(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new(file.file_name().unwrap_or_default()),
    };
    rel.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// 文件 mtime → epoch 秒（与历史同步实现的 file_mtime 同形；本模块私有）。
fn file_mtime(path: &Path) -> Result<f64> {
    let t = std::fs::metadata(path)
        .with_context(|| format!("stat {}", path.display()))?
        .modified()
        .with_context(|| format!("mtime of {}", path.display()))?;
    Ok(t.duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64())
}

/// scope 形状判定（NewMemory::is_valid_scope 同规则：personal/team/project
/// 三形 + 非空段）——`--scope` 早期失败用。
fn is_valid_scope_shape(s: &str) -> bool {
    matches!(s.split_once(':'), Some(("personal" | "team" | "project", unit)) if !unit.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 混合 fixture：clinerules 双 `##` 条 + mirror 单条。
    fn mixed_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("rules.md"),
            "## 构建规范\n\n构建正文足够长。\n\n## 测试规范\n\n测试正文足够长。\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("export")).unwrap();
        std::fs::write(
            root.join("export/mirror.md"),
            "---\ntype: semantic\nscope: personal:hjx\ntags: [\"镜像\"]\noccurred_at: 2024-03-12T01:00:00.000000000Z\npinned: true\n---\n\n# 镜像标题\n\n镜像正文足够长。\n",
        )
        .unwrap();
        dir
    }

    #[tokio::test]
    async fn dry_run_parses_and_makes_zero_requests() {
        let dir = mixed_dir();
        // 不可达地址也无妨：dry-run 零网络
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let rep = run_with(
            Format::Auto,
            Some(dir.path().to_path_buf()),
            None,
            None,
            true,
            None,
            &base,
            None,
        )
        .await
        .unwrap();
        assert_eq!(rep.files, 2);
        assert_eq!(rep.entries, 3, "clinerules 2 条 + mirror 1 条");
        assert_eq!(
            (rep.imported, rep.updated, rep.unchanged, rep.skipped),
            (0, 0, 0, 0)
        );
    }

    #[tokio::test]
    async fn limit_truncates_batch_and_counts_skipped() {
        let dir = mixed_dir();
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let rep = run_with(
            Format::Auto,
            Some(dir.path().to_path_buf()),
            None,
            None,
            true,
            Some(1),
            &base,
            None,
        )
        .await
        .unwrap();
        assert_eq!(rep.entries, 3, "截断前解析总数不变");
        assert_eq!(rep.skipped, 2, "超 limit 的 2 条计 skipped");
    }

    #[tokio::test]
    async fn missing_path_bails_with_hint() {
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let err = run_with(
            Format::Auto,
            Some(PathBuf::from("/nonexistent/import-nowhere")),
            None,
            None,
            true,
            None,
            &base,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("--path"), "指路文案：{err}");
    }

    /// wiremock 服务端：GET /api/memories 回空列表（预检守门）。
    async fn mock_serve_with_empty_list() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/memories"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn upserts_each_entry_with_watch_aligned_body() {
        let dir = mixed_dir();
        let server = mock_serve_with_empty_list().await;
        // 逐条断言 body 形态（watch 消费方逐字段对齐）：source 键 / type
        // 缺省 semantic / scope null（mirror 条的 personal:hjx 单独锁）
        Mock::given(method("POST"))
            .and(path("/api/memories/upsert-by-source"))
            .and(body_partial_json(json!({
                "source": "import:clinerules:rules.md#0",
                "title": "构建规范",
                "body": "构建正文足够长。",
                "type": "semantic",
                "scope": null,
                "tags": [],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "01AAAAAAAAAAAAAAAAAAAAAAAA", "created": true, "skipped_stale": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/memories/upsert-by-source"))
            .and(body_partial_json(json!({
                "source": "import:mirror:export/mirror.md#0",
                "type": "semantic",
                "scope": "personal:hjx",
                "tags": ["镜像"],
                "occurred_at": "2024-03-12T01:00:00.000000000Z",
                "pinned": true,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "01BBBBBBBBBBBBBBBBBBBBBBBB", "created": true, "skipped_stale": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/memories/upsert-by-source"))
            .and(body_partial_json(
                json!({ "source": "import:clinerules:rules.md#1" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "01CCCCCCCCCCCCCCCCCCCCCCCC", "created": true, "skipped_stale": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        let rep = run_with(
            Format::Auto,
            Some(dir.path().to_path_buf()),
            None,
            None,
            false,
            None,
            &reqwest::Url::parse(&server.uri()).unwrap(),
            None,
        )
        .await
        .unwrap();
        assert_eq!((rep.imported, rep.unchanged, rep.skipped), (3, 0, 0));
    }

    #[tokio::test]
    async fn rerun_with_identical_body_is_all_unchanged_zero_posts() {
        let dir = mixed_dir();
        let server = MockServer::start().await;
        // 预检列表回三条同 body 条目（sources 带 import: 键）→ 全部 no-op
        let dto = |source: &str, body: &str| {
            json!({
                "id": "01DDDDDDDDDDDDDDDDDDDDDDDD", "type": "semantic",
                "scope": "personal:default", "title": null, "body": body,
                "confidence": 0.6, "status": "active", "tags": [],
                "sources": [source], "modified_at": "2026-11-27T00:00:00Z",
            })
        };
        Mock::given(method("GET"))
            .and(path("/api/memories"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                dto("import:clinerules:rules.md#0", "构建正文足够长。"),
                dto("import:clinerules:rules.md#1", "测试正文足够长。"),
                dto(
                    "import:mirror:export/mirror.md#0",
                    "# 镜像标题\n\n镜像正文足够长。"
                ),
            ])))
            .mount(&server)
            .await;
        // upsert 一次都不该发生（内容比对守门）
        Mock::given(method("POST"))
            .and(path("/api/memories/upsert-by-source"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let rep = run_with(
            Format::Auto,
            Some(dir.path().to_path_buf()),
            None,
            None,
            false,
            None,
            &reqwest::Url::parse(&server.uri()).unwrap(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            (rep.imported, rep.updated, rep.unchanged, rep.skipped),
            (0, 0, 3, 0)
        );
    }

    #[tokio::test]
    async fn explicit_type_and_scope_override_beat_parsed_values() {
        // mirror 解析值 type=semantic / scope=personal:hjx → --type procedural
        // / --scope project:x 显式覆盖（覆盖含解析值，spec §1）
        let dir = mixed_dir();
        let server = mock_serve_with_empty_list().await;
        Mock::given(method("POST"))
            .and(path("/api/memories/upsert-by-source"))
            .and(body_partial_json(json!({
                "source": "import:mirror:export/mirror.md#0",
                "type": "procedural",
                "scope": "project:x",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "01EEEEEEEEEEEEEEEEEEEEEEEE", "created": true, "skipped_stale": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/memories/upsert-by-source"))
            .and(body_partial_json(
                json!({ "type": "procedural", "scope": "project:x" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "01FFFFFFFFFFFFFFFFFFFFFFFF", "created": true, "skipped_stale": false
            })))
            .expect(2)
            .mount(&server)
            .await;
        run_with(
            Format::Auto,
            Some(dir.path().to_path_buf()),
            Some("project:x"),
            Some("procedural"),
            false,
            None,
            &reqwest::Url::parse(&server.uri()).unwrap(),
            None,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn illegal_scope_or_type_fails_early() {
        let base = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let err = run_with(
            Format::Auto,
            None,
            Some("bogus-scope"),
            None,
            true,
            None,
            &base,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("--scope"), "{err}");
        let err = run_with(
            Format::Auto,
            None,
            None,
            Some("blog"),
            true,
            None,
            &base,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("--type"), "{err}");
    }

    /// 单文件根的 rel 取文件名——绝对路径绝不进 source 键（跨机/跨目录
    /// 幂等的前提）。
    #[test]
    fn rel_of_single_file_root_uses_file_name() {
        assert_eq!(
            rel_of(
                std::path::Path::new("/tmp/x/fresh.md"),
                std::path::Path::new("/tmp/x/fresh.md")
            ),
            "fresh.md"
        );
        assert_eq!(
            rel_of(
                std::path::Path::new("/tmp/x"),
                std::path::Path::new("/tmp/x/sub/a.md")
            ),
            "sub/a.md"
        );
    }
}
