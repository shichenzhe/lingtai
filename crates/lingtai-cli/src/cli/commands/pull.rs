//! `lingtai pull`：共享记忆 OKF 文件树组装（spec 2026-11-24 离线共享缓存）。
//! 纯函数层：过滤/路径映射/画像识别/索引/manifest 全在内存完成，
//! 落盘原子性由 [`write_tree_atomic`]（Task 3）负责。

use std::collections::{BTreeMap, HashSet};

use lingtai_mcp::MemoryDto;

use crate::cli::args::PullArgs;
use crate::cli::i18n::ctf;

/// 五类 type 的子目录名，兼作 scope 段保留字（防子 scope 与 type 目录撞名）。
pub(crate) const TYPE_DIRS: [&str; 5] = ["semantic", "procedural", "episodic", "feedback", "user"];
/// 文件名保留字（同上防撞）。
pub(crate) const RESERVED_FILES: [&str; 3] = ["MEMORY.md", "profile.md", "manifest.toml"];

/// 拉取元信息（manifest 素材）。
pub(crate) struct PullMeta {
    pub generated_at: String, // RFC3339（客户端本地时钟）
    pub server_url: String,
    pub identity: String, // default_user，不落 token
}

pub(crate) fn is_shared_scope(scope: &str) -> bool {
    !scope.starts_with("personal:")
}

/// scope → 相对目录：`team:eng:proj` → `team/eng/proj`。
/// 任一段为空 / 为 `.` 或 `..` / 含 `/` `\` `\0` / 命中保留字 → None（调用方
/// 跳过并 warn；`.`/`..` 段会拼出越出缓存根的 rel，触发 write_tree_atomic
/// 包含性检查整树 bail 而非逐条跳过，违背 spec A1——源头拒）。
pub(crate) fn scope_dir(scope: &str) -> Option<String> {
    let mut parts = Vec::new();
    for seg in scope.split(':') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains(['/', '\\', '\0'])
            || TYPE_DIRS.contains(&seg)
            || RESERVED_FILES.contains(&seg)
        {
            return None;
        }
        parts.push(seg);
    }
    Some(parts.join("/"))
}

/// 画像派生单键：user 型且 sources 含 `lt:profile:` 前缀（与 dream 测试同口径）。
pub(crate) fn is_profile_entry(m: &MemoryDto) -> bool {
    m.type_ == "user" && m.sources.iter().any(|s| s.starts_with("lt:profile:"))
}

/// 展示标题：无标题条目取正文前 30 字符（search 表格同口径）。
pub(crate) fn display_title(m: &MemoryDto) -> String {
    m.title
        .clone()
        .unwrap_or_else(|| m.body.chars().take(30).collect())
}

/// YAML 安全双引号串：单行化（换行 → 空格）+ 转义 `\`、`"` 与 C0 控制字符
/// （`\uXXXX` 四位十六进制大写——TOML basic string 与 YAML 双引号串均认）。
fn yaml_str(s: &str) -> String {
    use std::fmt::Write as _;
    let one_line = s.replace(['\r', '\n'], " ");
    let escaped = one_line.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = String::with_capacity(escaped.len() + 2);
    out.push('"');
    for c in escaped.chars() {
        if ('\u{0000}'..='\u{001F}').contains(&c) {
            let _ = write!(out, "\\u{:04X}", c as u32);
        } else {
            out.push(c);
        }
    }
    out.push('"');
    out
}

/// dir 已由调用方（build_tree）经 scope_dir 验证，此处只拼条目相对路径。
fn entry_rel(dir: &str, m: &MemoryDto) -> String {
    if is_profile_entry(m) {
        format!("{dir}/profile.md")
    } else {
        format!("{dir}/{}/{}.md", m.type_, m.id)
    }
}

fn entry_content(m: &MemoryDto) -> String {
    let tags = m
        .tags
        .iter()
        .map(|t| yaml_str(t))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "---\nid: {}\ntype: {}\nscope: {}\nstatus: {}\ntitle: {}\ntags: [{}]\nmodified_at: {}\n---\n\n{}\n\n> 来源: {}\n",
        yaml_str(&m.id),
        yaml_str(&m.type_),
        yaml_str(&m.scope),
        yaml_str(&m.status),
        yaml_str(m.title.as_deref().unwrap_or("")),
        tags,
        yaml_str(&m.modified_at),
        m.body,
        m.id,
    )
}

/// 组装整棵 OKF 树（相对路径 → 内容，BTreeMap 迭代即字典序稳定）。
/// 跳过的 scope（路径非法/保留字）逐条 tracing::warn，不进树、不计数；
/// personal 前缀等非共享 scope 直接过滤（共享副本不含个人记忆）。
pub(crate) fn build_tree(entries: &[MemoryDto], meta: &PullMeta) -> Vec<(String, String)> {
    // 确定性排序：同 scope 同 type 按 id（profile 覆盖语义 = 同 scope 后写胜，
    // 排序保证唯一结果）
    let mut sorted: Vec<&MemoryDto> = entries.iter().collect();
    sorted.sort_by(|a, b| (&a.scope, &a.type_, &a.id).cmp(&(&b.scope, &b.type_, &b.id)));

    // rel → 内容（普通条目）
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    // scope → (dir, 条目数)；scope 索引二次遍历用
    let mut scopes: BTreeMap<String, (String, usize)> = BTreeMap::new();
    // (scope, dir) → type → 条目展示行
    let mut index_rows: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    // 已计数的 profile scope（T4 审查 Minor 收口）：同 scope 多条 lt:profile:
    // 条目后写胜只剩一个 profile.md，逐条 +1 会虚高 total——重复条目不再
    // 递增计数（文件仍后写覆盖）
    let mut counted_profiles = HashSet::new();

    for m in sorted {
        if !is_shared_scope(&m.scope) {
            continue; // 非共享 scope 不进副本、不计数
        }
        let Some(dir) = scope_dir(&m.scope) else {
            tracing::warn!(scope = %m.scope, id = %m.id, "pull: scope 段非法或命中保留字，跳过");
            continue;
        };
        let rel = entry_rel(&dir, m);
        files.insert(rel.clone(), entry_content(m));
        let e = scopes.entry(m.scope.clone()).or_insert((dir.clone(), 0));
        // profile 条目同 scope 只计一次（后写覆盖文件，计数不重复）
        let count_this = if is_profile_entry(m) {
            counted_profiles.insert(m.scope.clone())
        } else {
            true
        };
        if count_this {
            e.1 += 1;
        }
        // 索引行链接用 scope 相对路径（spec A3：`- [标题](<type>/<ULID>.md)`），
        // 索引文件与条目同目录，根前缀会让链接失效
        let link = if is_profile_entry(m) {
            "profile.md".to_string()
        } else {
            format!("{}/{}.md", m.type_, m.id)
        };
        index_rows
            .entry(m.scope.clone())
            .or_default()
            .entry(if is_profile_entry(m) {
                "profile".to_string()
            } else {
                m.type_.clone()
            })
            .or_default()
            .push(format!("- [{}]({})", display_title(m), link));
    }

    // scope 级索引
    for (scope, (dir, count)) in &scopes {
        let mut body = format!("# {scope}（{count} 条）\n");
        for (type_, rows) in index_rows.get(scope).unwrap() {
            if type_ == "profile" {
                continue; // 画像单键不在列表重复（文件本体即 profile.md）
            }
            body.push_str(&format!("\n## {type_}（{} 条）\n\n", rows.len()));
            for r in rows {
                body.push_str(r);
                body.push('\n');
            }
        }
        files.insert(format!("{dir}/MEMORY.md"), body);
    }

    // 根索引：BTreeMap 迭代即 scope 字典序（spec A3 裁定口径）
    let mut root = format!(
        "# LingTai 共享记忆本地副本\n\n> 快照时间：{}（见 manifest.toml）——lingtai serve 不可用时的检索 fallback\n\n",
        meta.generated_at
    );
    for (scope, (dir, count)) in &scopes {
        root.push_str(&format!("- {scope}（{count} 条）→ {dir}/MEMORY.md\n"));
    }
    files.insert("MEMORY.md".into(), root);

    // manifest
    let total: usize = scopes.values().map(|(_, n)| *n).sum();
    let mut man = format!(
        "generated_at = {}\nserver_url = {}\nidentity = {}\ntotal = {total}\n\n[scopes]\n",
        yaml_str(&meta.generated_at),
        yaml_str(&meta.server_url),
        yaml_str(&meta.identity),
    );
    for (scope, (_, count)) in &scopes {
        man.push_str(&format!("{} = {count}\n", yaml_str(scope)));
    }
    files.insert("manifest.toml".into(), man);

    files.into_iter().collect()
}

/// 原子落盘：非空无 manifest 的目录拒绝（防误删用户文件）；写入同父临时
/// 目录 → 旧树换名 → 换入 → 删旧（窗口最小）；失败清理临时目录、尽力回滚。
pub(crate) fn write_tree_atomic(
    root: &std::path::Path,
    files: &[(String, String)],
) -> anyhow::Result<()> {
    use anyhow::Context;
    if root.exists() {
        let nonempty = std::fs::read_dir(root)
            .with_context(|| format!("read {}", root.display()))?
            .next()
            .is_some();
        if nonempty && !root.join("manifest.toml").exists() {
            anyhow::bail!(
                "目标目录 {} 非空且无 manifest.toml（疑似非 lingtai 管理的目录），\
                 请换 --out 指定空目录或专用目录",
                root.display()
            );
        }
    }
    let unique = format!(
        "{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let tag = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into());
    let parent = root
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    std::fs::create_dir_all(&parent).with_context(|| format!("create {}", parent.display()))?;
    let tmp = parent.join(format!(".lingtai-pull-tmp-{tag}-{unique}"));
    let old = parent.join(format!(".lingtai-pull-old-{tag}-{unique}"));
    let cleanup = |d: &std::path::Path| {
        if d.exists() {
            if let Err(e) = std::fs::remove_dir_all(d) {
                tracing::warn!(path = %d.display(), error = %e, "pull: 清理目录失败，残留待人工清理");
            }
        }
    };
    // 1) 全量写 tmp（任何失败 → 清 tmp 返回 Err，root 未动）。
    //    包含性检查：rel 的每个路径组件必须是 Normal——CurDir（`.`）、
    //    ParentDir（`..`）、RootDir（绝对路径）、Prefix（Windows 盘符）一并
    //    拒（防上游脏数据越出缓存根写文件，与 watch is_safe_rel 同教义）。
    //    不用 canonicalize+starts_with：Path::starts_with 逐组件字面比较、
    //    不归一化 `..`，拦不住 `../x`。
    let write_all = || -> anyhow::Result<()> {
        for (rel, content) in files {
            let rel_path = std::path::Path::new(rel);
            if !rel_path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                anyhow::bail!("rel 越出缓存根: {rel}");
            }
            let p = tmp.join(rel);
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("create {}", dir.display()))?;
            }
            std::fs::write(&p, content).with_context(|| format!("write {}", p.display()))?;
        }
        Ok(())
    };
    if let Err(e) = write_all() {
        cleanup(&tmp);
        return Err(e);
    }
    // 2) 换入：root → old，tmp → root；第二步失败回滚 old → root
    let had_old = root.exists();
    if had_old {
        if let Err(e) = std::fs::rename(root, &old) {
            cleanup(&tmp);
            return Err(e)
                .with_context(|| format!("rename {} → {}", root.display(), old.display()));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, root) {
        if had_old {
            // 尽力回滚 old → root；失败 warn 指出 old 残留路径（并发窗口的
            // 败者可见，人工核对后清理）
            if let Err(rb) = std::fs::rename(&old, root) {
                tracing::warn!(
                    path = %old.display(),
                    error = %rb,
                    "pull: rename 回滚失败，old 目录残留待人工清理"
                );
            }
        }
        cleanup(&tmp);
        return Err(e).with_context(|| format!("rename {} → {}", tmp.display(), root.display()));
    }
    cleanup(&old);
    Ok(())
}

/// 拉全量 → 过滤组装 → 原子落盘（watch 叠加与 CLI execute 共用）。
pub(crate) async fn refresh_shared_cache(
    client: &reqwest::Client,
    base: &reqwest::Url,
    root: &std::path::Path,
    meta: &PullMeta,
) -> anyhow::Result<usize> {
    let all = crate::cli::commands::watch::list_all_active(client, base, None).await?;
    let shared: Vec<lingtai_mcp::MemoryDto> = all
        .into_iter()
        .filter(|m| is_shared_scope(&m.scope))
        .collect();
    let files = build_tree(&shared, meta);
    let n = files
        .iter()
        .filter(|(p, _)| p.ends_with(".md") && *p != "MEMORY.md" && !p.ends_with("/MEMORY.md"))
        .count();
    write_tree_atomic(root, &files)?;
    Ok(n)
}

/// `--out` > `[client] shared_cache_dir`（非空）> `~/.lingtai/shared-cache`。
fn cache_root(
    out: Option<std::path::PathBuf>,
    c: &crate::config::settings::ClientSettings,
) -> anyhow::Result<std::path::PathBuf> {
    if let Some(o) = out {
        return Ok(o);
    }
    if !c.shared_cache_dir.trim().is_empty() {
        return Ok(std::path::PathBuf::from(c.shared_cache_dir.trim()));
    }
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("HOME 未设置，无法定位缺省缓存目录；用 --out 显式指定"))?;
    Ok(home.join(".lingtai").join("shared-cache"))
}

pub fn execute(args: PullArgs) -> anyhow::Result<()> {
    let PullArgs { out, config } = args;
    use anyhow::Context;
    let c = crate::config::settings::resolve_client(config.as_deref())?;
    let root = cache_root(out, &c)?;
    let base = reqwest::Url::parse(&c.server_url)
        .with_context(|| format!("invalid server_url {:?}", c.server_url))?;
    let client = lingtai_llm::http::lingtai_client()
        .timeout(crate::cli::commands::watch::HTTP_TIMEOUT)
        .default_headers(lingtai_mcp::auth_headers(c.effective_auth_token()))
        .build()
        .context("构造 HTTP 客户端失败")?;
    let meta = PullMeta {
        generated_at: chrono::Utc::now().to_rfc3339(),
        server_url: c.server_url.clone(),
        identity: c.default_user.clone(),
    };
    let rt = tokio::runtime::Runtime::new()?;
    let n = rt.block_on(refresh_shared_cache(&client, &base, &root, &meta))?;
    println!(
        "{}",
        ctf(
            "pull.done",
            &[("n", &n.to_string()), ("path", &root.display().to_string())]
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use lingtai_memory::Lingtai;
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn dto(id: &str, type_: &str, scope: &str, title: Option<&str>, body: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: type_.into(),
            scope: scope.into(),
            title: title.map(str::to_string),
            body: body.into(),
            confidence: 0.6,
            status: "active".into(),
            tags: vec!["rust".into()],
            sources: vec![],
            modified_at: "2026-11-24T00:00:00+08:00".into(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            extracted_ids: None,
        }
    }

    fn meta() -> PullMeta {
        PullMeta {
            generated_at: "2026-11-24T12:00:00+08:00".into(),
            server_url: "http://127.0.0.1:8420".into(),
            identity: "default".into(),
        }
    }

    fn paths(files: &[(String, String)]) -> Vec<&str> {
        files.iter().map(|(p, _)| p.as_str()).collect()
    }

    #[test]
    fn personal_scopes_filtered_out() {
        let files = build_tree(
            &[
                dto("A", "semantic", "personal:hjx", None, "x"),
                dto("B", "semantic", "personal:alice:proj", None, "x"),
                dto("C", "semantic", "team:eng", None, "x"),
            ],
            &meta(),
        );
        assert!(paths(&files).contains(&"team/eng/semantic/C.md"));
        assert!(!files.iter().any(|(p, _)| p.starts_with("personal")));
    }

    #[test]
    fn three_segment_scope_maps_nested_dir() {
        let files = build_tree(
            &[dto("D", "procedural", "team:eng:proj", Some("流程"), "b")],
            &meta(),
        );
        assert!(paths(&files).contains(&"team/eng/proj/procedural/D.md"));
        assert!(paths(&files).contains(&"team/eng/proj/MEMORY.md"));
    }

    #[test]
    fn reserved_and_unsafe_scope_segments_skipped() {
        let files = build_tree(
            &[
                dto("E", "semantic", "team:eng:semantic", None, "x"), // 保留字段
                dto("F", "semantic", "team:en/g", None, "x"),         // 路径非法字符
                dto("G", "semantic", "team::x", None, "x"),           // 空段
                dto("H", "semantic", "team:..", None, "x"),           // ParentDir 段
                dto("I", "semantic", "team:eng:.", None, "x"),
            ], // CurDir 段
            &meta(),
        );
        // 全部跳过：只剩根索引与 manifest（空 scopes 表）
        assert!(!files.iter().any(|(p, _)| p.starts_with("team/")));
    }

    #[test]
    fn profile_entry_renders_profile_md() {
        let mut m = dto("P", "user", "team:eng", Some("画像"), "画像正文");
        m.sources = vec!["lt:profile:team:eng".into()];
        let plain_user = dto("U", "user", "team:eng", None, "普通偏好");
        let files = build_tree(&[m, plain_user], &meta());
        assert!(paths(&files).contains(&"team/eng/profile.md"));
        assert!(paths(&files).contains(&"team/eng/user/U.md"));
    }

    #[test]
    fn entry_content_has_frontmatter_and_source_line() {
        let files = build_tree(
            &[dto("C1", "semantic", "team:eng", Some("标题"), "正文")],
            &meta(),
        );
        let (_, c) = files
            .iter()
            .find(|(p, _)| p == "team/eng/semantic/C1.md")
            .unwrap();
        assert!(c.starts_with("---\nid: \"C1\"\ntype: \"semantic\"\nscope: \"team:eng\"\nstatus: \"active\"\ntitle: \"标题\"\ntags: [\"rust\"]\nmodified_at: \"2026-11-24T00:00:00+08:00\"\n---\n\n正文\n\n> 来源: C1\n"));
    }

    #[test]
    fn scope_index_lists_by_type_with_relative_links() {
        let no_title = dto(
            "N1",
            "semantic",
            "team:eng",
            None,
            "无标题条目的正文超过三十个字符用于截断展示口径的断言——",
        );
        let files = build_tree(std::slice::from_ref(&no_title), &meta());
        let (_, idx) = files
            .iter()
            .find(|(p, _)| p == "team/eng/MEMORY.md")
            .unwrap();
        assert!(idx.starts_with("# team:eng（1 条）\n\n## semantic（1 条）\n\n"));
        // 期望值用字面量而非 display_title 自证：正文 28 字符，30 字截断
        // 窗口覆盖全文，字面量即前 30 字符
        assert!(idx.contains(
            "- [无标题条目的正文超过三十个字符用于截断展示口径的断言——](semantic/N1.md)\n"
        ));
    }

    #[test]
    fn root_index_sorted_with_counts_and_manifest() {
        let files = build_tree(
            &[
                dto("A", "semantic", "project:lingtai", None, "x"),
                dto("B", "semantic", "team:eng", None, "x"),
                dto("C", "semantic", "team:eng", None, "x"),
            ],
            &meta(),
        );
        let root = files
            .iter()
            .find(|(p, _)| p == "MEMORY.md")
            .unwrap()
            .1
            .clone();
        let pos_eng = root.find("team:eng（2 条）→ team/eng/MEMORY.md").unwrap();
        let pos_proj = root
            .find("project:lingtai（1 条）→ project/lingtai/MEMORY.md")
            .unwrap();
        assert!(pos_proj < pos_eng, "scope 字典序");
        assert!(root.contains("2026-11-24T12:00:00+08:00"), "快照时间行");
        let man = files
            .iter()
            .find(|(p, _)| p == "manifest.toml")
            .unwrap()
            .1
            .clone();
        assert!(man.starts_with("generated_at = \"2026-11-24T12:00:00+08:00\"\nserver_url = \"http://127.0.0.1:8420\"\nidentity = \"default\"\ntotal = 3\n\n[scopes]\n"));
        assert!(man.contains("\"team:eng\" = 2\n") && man.contains("\"project:lingtai\" = 1\n"));
    }

    fn tmp_root(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("lingtai-pull-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn tree(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files
            .iter()
            .map(|(p, c)| (p.to_string(), c.to_string()))
            .collect()
    }

    #[test]
    fn writes_files_and_creates_root() {
        let root = tmp_root("write");
        let files = tree(&[
            ("manifest.toml", "total = 1\n"),
            ("team/eng/semantic/A.md", "x"),
        ]);
        write_tree_atomic(&root, &files).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("team/eng/semantic/A.md")).unwrap(),
            "x"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rebuild_removes_stale_files() {
        let root = tmp_root("rebuild");
        write_tree_atomic(
            &root,
            &tree(&[("manifest.toml", "v1\n"), ("old/x.md", "1")]),
        )
        .unwrap();
        write_tree_atomic(
            &root,
            &tree(&[("manifest.toml", "v2\n"), ("new/y.md", "2")]),
        )
        .unwrap();
        assert!(!root.join("old/x.md").exists(), "视图重建：旧条目文件消失");
        assert!(root.join("new/y.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejects_nonempty_dir_without_manifest() {
        let root = tmp_root("reject");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("用户手放.txt"), "x").unwrap();
        let err = write_tree_atomic(&root, &tree(&[("manifest.toml", "m\n")])).unwrap_err();
        assert!(err.to_string().contains("manifest"), "拒绝文案指明换目录");
        assert!(root.join("用户手放.txt").exists(), "不动用户文件");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failure_leaves_no_partial_tree() {
        let root = tmp_root("atomic");
        // NUL 路径让写入失败（EINVAL），断言失败后 root 不存在、无 tmp 残留
        let files = tree(&[("manifest.toml", "m\n"), ("bad/\0x.md", "y")]);
        assert!(write_tree_atomic(&root, &files).is_err());
        assert!(!root.exists(), "不产生半棵树");
        let leftovers: Vec<_> = std::fs::read_dir(root.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| {
                n.starts_with(".lingtai-pull-tmp-lingtai-pull-test-atomic")
                    || n.starts_with(".lingtai-pull-old-lingtai-pull-test-atomic")
            })
            .collect();
        assert!(leftovers.is_empty(), "临时目录清理：{leftovers:?}");
    }

    #[test]
    fn rejects_rel_escaping_cache_root() {
        let root = tmp_root("escape");
        let parent = root.parent().unwrap().to_path_buf();
        let files = tree(&[("manifest.toml", "m\n"), ("../escape.md", "x")]);
        assert!(write_tree_atomic(&root, &files).is_err(), "越界 rel 拒绝");
        assert!(!parent.join("escape.md").exists(), "tmp 同级无 escape 文件");
        assert!(!root.join("escape.md").exists(), "root 内无 escape 文件");
        assert!(!root.exists(), "失败不落半棵树");
        let leftovers: Vec<_> = std::fs::read_dir(&parent)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| {
                n.starts_with(".lingtai-pull-tmp-lingtai-pull-test-escape")
                    || n.starts_with(".lingtai-pull-old-lingtai-pull-test-escape")
            })
            .collect();
        assert!(leftovers.is_empty(), "临时目录清理：{leftovers:?}");
    }

    /// T4 审查 Minor 收口：同 scope 两条 sources 含 `lt:profile:` 的 user
    /// 条目 → 后写胜只剩一个 profile.md，计数只计 1（此前逐条 +1 虚高
    /// total）。纯函数断言（refresh_shared_cache 的 n 即本树 .md 计数）。
    #[test]
    fn profile_scope_dedup_counts_once() {
        let mut a = dto("PA", "user", "team:eng", Some("画像甲"), "画像正文甲");
        a.sources = vec!["lt:profile:team:eng".into()];
        let mut b = dto("PB", "user", "team:eng", Some("画像乙"), "画像正文乙");
        b.sources = vec!["lt:profile:team:eng".into()];
        let files = build_tree(&[a, b], &meta());
        let man = files
            .iter()
            .find(|(p, _)| p == "manifest.toml")
            .unwrap()
            .1
            .clone();
        assert!(man.contains("total = 1\n"), "manifest total 只计 1：{man}");
        assert!(
            man.contains("\"team:eng\" = 1\n"),
            "scope 计数只计 1：{man}"
        );
        // refresh_shared_cache 的返回值口径：非 MEMORY.md 的 .md 条目数 = 1
        let n = files
            .iter()
            .filter(|(p, _)| p.ends_with(".md") && *p != "MEMORY.md" && !p.ends_with("/MEMORY.md"))
            .count();
        assert_eq!(n, 1);
        // 文件仍后写覆盖（排序后 id 大者 PB 胜）
        let (_, c) = files
            .iter()
            .find(|(p, _)| p == "team/eng/profile.md")
            .unwrap();
        assert!(c.contains("画像正文乙"), "文件仍后写覆盖：{c}");
    }

    // ---- 集成：refresh_shared_cache（真 serve，watch tests 同款基建）----

    async fn spawn_serve(lt: Arc<Lingtai>) -> reqwest::Url {
        use lingtai_mcp::{DirectBackend, MemServer};
        use lingtai_server::{AppState, build_router};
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

    async fn seed(lt: &Lingtai, type_: MemoryType, scope: &str, id_tag: &str) {
        // body ≥10 chars：lingtai-types 对 semantic 校验最小长度（brief 夹具
        // "b-{id_tag}" 仅 3 字符会被服务端拒收——断言不变，夹具补足）
        lt.add(NewMemory {
            type_,
            scope: scope.into(),
            title: Some(format!("t-{id_tag}")),
            body: format!("b-{id_tag}-shared"),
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
    }

    /// 播种并返回新条目 ULID（id 由服务端生成）。
    async fn seed_ret_id(lt: &Lingtai, type_: MemoryType, scope: &str, tag: &str) -> String {
        // body ≥10 chars：core 对 semantic/procedural 校验最小长度（brief 夹具
        // "b-{tag}" 会被服务端拒收——断言不动，夹具补足；沿 seed 同款后缀，
        // "new" 等短 tag 也保底 ≥10）
        lt.add(NewMemory {
            type_,
            scope: scope.into(),
            title: Some(format!("t-{tag}")),
            body: format!("b-{tag}-shared"),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap()
        .id
    }

    #[tokio::test]
    async fn refresh_pulls_shared_scopes_into_tree() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        seed(&lt, MemoryType::Semantic, "team:eng", "1").await;
        seed(&lt, MemoryType::Semantic, "project:lingtai", "2").await;
        seed(&lt, MemoryType::Episodic, "personal:hjx", "3").await; // 被过滤
        let root = tmp_root("refresh");
        let m = meta();
        let n = refresh_shared_cache(
            &lingtai_llm::http::lingtai_client().build().unwrap(),
            &base,
            &root,
            &m,
        )
        .await
        .unwrap();
        assert_eq!(n, 2, "personal 过滤后 2 条");
        assert!(root.join("team/eng/semantic").is_dir());
        assert!(root.join("project/lingtai/MEMORY.md").is_file());
        assert!(!root.join("personal").exists());
        assert!(root.join("manifest.toml").is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn refresh_failure_keeps_old_tree() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        seed(&lt, MemoryType::Semantic, "team:eng", "1").await;
        let base = spawn_serve(Arc::clone(&lt)).await;
        let root = tmp_root("fail");
        let m = meta();
        refresh_shared_cache(
            &lingtai_llm::http::lingtai_client().build().unwrap(),
            &base,
            &root,
            &m,
        )
        .await
        .unwrap();
        // 指向无人监听端口 → Err 且旧树原样
        let dead = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        assert!(
            refresh_shared_cache(
                &lingtai_llm::http::lingtai_client().build().unwrap(),
                &dead,
                &root,
                &m
            )
            .await
            .is_err()
        );
        assert!(root.join("team/eng/semantic").is_dir(), "旧树不变");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// spec F2 端到端：播种 → 拉取 → 断言 → 服务端不可达报错旧树不变 →
    /// 变更（追加 + 归档）→ 重拉 → 更新且归档条目消失。
    #[tokio::test]
    async fn e2e_pull_snapshot_lifecycle() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        let kept = seed_ret_id(&lt, MemoryType::Semantic, "team:eng", "keep").await;
        let gone = seed_ret_id(&lt, MemoryType::Semantic, "team:eng", "gone").await;
        let root = tmp_root("e2e");
        let m = meta();
        let client = lingtai_llm::http::lingtai_client().build().unwrap();

        let n = refresh_shared_cache(&client, &base, &root, &m)
            .await
            .unwrap();
        assert_eq!(n, 2);
        assert!(root.join(format!("team/eng/semantic/{gone}.md")).is_file());

        // 服务端不可达：Err 且旧树原样（spec B4）
        let dead = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        assert!(
            refresh_shared_cache(&client, &dead, &root, &m)
                .await
                .is_err()
        );
        assert!(
            root.join(format!("team/eng/semantic/{kept}.md")).is_file(),
            "死链后旧树不变"
        );

        // 变更：归档 gone + 追加 new → 重拉 → gone 文件消失、new 出现
        lt.set_status(&gone, MemoryStatus::Archived, "test", "e2e")
            .await
            .unwrap();
        let _new = seed_ret_id(&lt, MemoryType::Procedural, "team:eng", "new").await;
        let _ = kept; // kept 全程存活
        let n2 = refresh_shared_cache(&client, &base, &root, &m)
            .await
            .unwrap();
        assert_eq!(n2, 2, "归档 1 追加 1");
        assert!(
            !root.join(format!("team/eng/semantic/{gone}.md")).exists(),
            "视图重建：归档条目文件消失"
        );
        assert!(
            root.join(format!("team/eng/procedural/{_new}.md"))
                .is_file()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Task 5：watch 叠加周期刷共享缓存（shared_cache_dir 非空启用）——
    /// daemon 起真 serve，短 pull 周期，等两轮断言缓存树出现。
    #[tokio::test]
    async fn watch_daemon_refreshes_shared_cache_when_configured() {
        use crate::cli::commands::watch::{SharedCacheRefresher, run_daemon_with};
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let memdir = tempfile::tempdir().unwrap();
        seed(&lt, MemoryType::Semantic, "team:eng", "1").await;
        let base = spawn_serve(Arc::clone(&lt)).await;
        let root = tmp_root("watch");
        // tokio::spawn 要求 'static：dir/shared 先 owned 再 async move 进块
        // （watch.rs daemon 测试同款；断言与 brief 逐字一致）
        let dir_buf = memdir.path().to_path_buf();
        let shared = SharedCacheRefresher {
            root: root.clone(),
            meta: meta(),
        };
        let handle = tokio::spawn(async move {
            run_daemon_with(
                lingtai_llm::http::lingtai_client().build().unwrap(),
                base,
                &dir_buf,
                "personal:hjx",
                60_000, // push 防抖拉长：本测试只关心 pull 面
                1,      // 1s pull 周期 → 启动对齐即刷一轮
                Some(shared),
            )
            .await
        });
        // 启动对齐后即有第一轮；轮询最多 5s 等树出现（CI 慢机容忍）
        for _ in 0..50 {
            if root.join("team/eng/semantic").is_dir() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        handle.abort();
        assert!(
            root.join("team/eng/semantic").is_dir(),
            "watch 叠加刷出共享缓存树"
        );
        assert!(root.join("manifest.toml").is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
