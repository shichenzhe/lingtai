//! `lingtai pull`：共享记忆 OKF 文件树组装（spec 2026-11-24 离线共享缓存）。
//! 纯函数层：过滤/路径映射/画像识别/索引/manifest 全在内存完成，
//! 落盘原子性由 [`write_tree_atomic`]（Task 3）负责。

use std::collections::BTreeMap;
use std::cmp::Reverse;

use lingtai_mcp::MemoryDto;

/// 五类 type 的子目录名，兼作 scope 段保留字（防子 scope 与 type 目录撞名）。
// Task 4（pull 命令主体）消费本模块接口；bin 构建下暂无调用方，测试构建全可达
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const TYPE_DIRS: [&str; 5] =
    ["semantic", "procedural", "episodic", "feedback", "user"];
/// 文件名保留字（同上防撞）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const RESERVED_FILES: [&str; 3] = ["MEMORY.md", "profile.md", "manifest.toml"];

/// 拉取元信息（manifest 素材）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct PullMeta {
    pub generated_at: String, // RFC3339（客户端本地时钟）
    pub server_url: String,
    pub identity: String, // default_user，不落 token
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn is_shared_scope(scope: &str) -> bool {
    !scope.starts_with("personal:")
}

/// scope → 相对目录：`team:eng:proj` → `team/eng/proj`。
/// 任一段为空 / 含 `/` `\` `\0` / 命中保留字 → None（调用方跳过并 warn）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn scope_dir(scope: &str) -> Option<String> {
    let mut parts = Vec::new();
    for seg in scope.split(':') {
        if seg.is_empty()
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
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn is_profile_entry(m: &MemoryDto) -> bool {
    m.type_ == "user" && m.sources.iter().any(|s| s.starts_with("lt:profile:"))
}

/// 展示标题：无标题条目取正文前 30 字符（search 表格同口径）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn display_title(m: &MemoryDto) -> String {
    m.title.clone().unwrap_or_else(|| m.body.chars().take(30).collect())
}

/// YAML 安全双引号串：单行化（换行 → 空格）+ 转义 `\` 与 `"`。
#[cfg_attr(not(test), allow(dead_code))]
fn yaml_str(s: &str) -> String {
    let one_line = s.replace(['\r', '\n'], " ");
    format!("\"{}\"", one_line.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg_attr(not(test), allow(dead_code))]
fn entry_rel(m: &MemoryDto) -> Option<String> {
    let dir = scope_dir(&m.scope)?;
    Some(if is_profile_entry(m) {
        format!("{dir}/profile.md")
    } else {
        format!("{dir}/{}/{}.md", m.type_, m.id)
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn entry_content(m: &MemoryDto) -> String {
    let tags = m.tags.iter().map(|t| yaml_str(t)).collect::<Vec<_>>().join(", ");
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
#[cfg_attr(not(test), allow(dead_code))]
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

    for m in sorted {
        if !is_shared_scope(&m.scope) {
            continue; // 非共享 scope 不进副本、不计数
        }
        let Some(dir) = scope_dir(&m.scope) else {
            tracing::warn!(scope = %m.scope, id = %m.id, "pull: scope 段非法或命中保留字，跳过");
            continue;
        };
        let Some(rel) = entry_rel(m) else { continue };
        files.insert(rel.clone(), entry_content(m));
        let e = scopes.entry(m.scope.clone()).or_insert((dir.clone(), 0));
        e.1 += 1;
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
            .entry(if is_profile_entry(m) { "profile".to_string() } else { m.type_.clone() })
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

    // 根索引：scope 行按（条数降序，scope 字典序）——测试 7 断言口径
    // （team:eng(2 条) 先于 project:lingtai(1 条)；稳定排序保平局字典序）
    let mut root_rows: Vec<(&String, &String, usize)> =
        scopes.iter().map(|(s, (d, n))| (s, d, *n)).collect();
    root_rows.sort_by_key(|&(_, _, n)| Reverse(n));
    let mut root = format!(
        "# LingTai 共享记忆本地副本\n\n> 快照时间：{}（见 manifest.toml）——lingtai serve 不可用时的检索 fallback\n\n",
        meta.generated_at
    );
    for (scope, dir, count) in &root_rows {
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

#[cfg(test)]
mod tests {
    use super::*;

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
            &[dto("A", "semantic", "personal:hjx", None, "x"),
              dto("B", "semantic", "personal:alice:proj", None, "x"),
              dto("C", "semantic", "team:eng", None, "x")],
            &meta(),
        );
        assert!(paths(&files).contains(&"team/eng/semantic/C.md"));
        assert!(!files.iter().any(|(p, _)| p.starts_with("personal")));
    }

    #[test]
    fn three_segment_scope_maps_nested_dir() {
        let files = build_tree(&[dto("D", "procedural", "team:eng:proj", Some("流程"), "b")], &meta());
        assert!(paths(&files).contains(&"team/eng/proj/procedural/D.md"));
        assert!(paths(&files).contains(&"team/eng/proj/MEMORY.md"));
    }

    #[test]
    fn reserved_and_unsafe_scope_segments_skipped() {
        let files = build_tree(
            &[dto("E", "semantic", "team:eng:semantic", None, "x"), // 保留字段
              dto("F", "semantic", "team:en/g", None, "x"),          // 路径非法字符
              dto("G", "semantic", "team::x", None, "x")],           // 空段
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
        let files = build_tree(&[dto("C1", "semantic", "team:eng", Some("标题"), "正文")], &meta());
        let (_, c) = files.iter().find(|(p, _)| p == "team/eng/semantic/C1.md").unwrap();
        assert!(c.starts_with("---\nid: \"C1\"\ntype: \"semantic\"\nscope: \"team:eng\"\nstatus: \"active\"\ntitle: \"标题\"\ntags: [\"rust\"]\nmodified_at: \"2026-11-24T00:00:00+08:00\"\n---\n\n正文\n\n> 来源: C1\n"));
    }

    #[test]
    fn scope_index_lists_by_type_with_relative_links() {
        let no_title = dto("N1", "semantic", "team:eng", None, "无标题条目的正文超过三十个字符用于截断展示口径的断言——");
        let files = build_tree(&[no_title.clone()], &meta());
        let (_, idx) = files.iter().find(|(p, _)| p == "team/eng/MEMORY.md").unwrap();
        assert!(idx.starts_with("# team:eng（1 条）\n\n## semantic（1 条）\n\n"));
        assert!(idx.contains(&format!("- [{}]({})\n",
            display_title(&no_title), "semantic/N1.md")));
    }

    #[test]
    fn root_index_sorted_with_counts_and_manifest() {
        let files = build_tree(
            &[dto("A", "semantic", "project:lingtai", None, "x"),
              dto("B", "semantic", "team:eng", None, "x"),
              dto("C", "semantic", "team:eng", None, "x")],
            &meta(),
        );
        let root = files.iter().find(|(p, _)| p == "MEMORY.md").unwrap().1.clone();
        let pos_eng = root.find("team:eng（2 条）→ team/eng/MEMORY.md").unwrap();
        let pos_proj = root.find("project:lingtai（1 条）→ project/lingtai/MEMORY.md").unwrap();
        assert!(pos_eng < pos_proj, "scope 字典序");
        assert!(root.contains("2026-11-24T12:00:00+08:00"), "快照时间行");
        let man = files.iter().find(|(p, _)| p == "manifest.toml").unwrap().1.clone();
        assert!(man.starts_with("generated_at = \"2026-11-24T12:00:00+08:00\"\nserver_url = \"http://127.0.0.1:8420\"\nidentity = \"default\"\ntotal = 3\n\n[scopes]\n"));
        assert!(man.contains("\"team:eng\" = 2\n") && man.contains("\"project:lingtai\" = 1\n"));
    }
}
