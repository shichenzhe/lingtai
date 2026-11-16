//! Markdown 导出（逃生舱）：把底账库导出为人可读、树稳定的 Markdown 文件集合。
//!
//! - scope → 目录：`personal:hjx` → `personal/hjx/memories/<id>.md`、
//!   `team:x` → `team/x/memories/<id>.md`；其他 scope 形态跳过并 warn。
//! - 文件 = YAML frontmatter（type/scope/confidence/status/tags/sources/created/modified，
//!   tags/sources 用 JSON 数组字符串形式）+ 空行 + body。
//! - 根目录写 INDEX.md：一行一条 `- <label> — <scope 路径>/memories/<id>.md`，
//!   按 list_memories 的 modified 降序。
//! - M1 导出全部状态（pending/conflict 由 frontmatter 的 status 标注，人可辨别）；
//!   transcripts 不导出。
//! - 同库重复导出产生相同文件集合（覆盖写；不清理导出目录中的无关文件）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::backend::StoreBackend;
use crate::model::Memory;

/// 导出全部记忆到 `out` 目录（不存在则创建），返回该根目录。
pub async fn export_all(store: &dyn StoreBackend, out: &Path) -> Result<PathBuf> {
    let mems = store.list_memories(None, None, None, u32::MAX, 0).await?;
    std::fs::create_dir_all(out).with_context(|| format!("create export dir {}", out.display()))?;

    let mut index_lines: Vec<String> = Vec::with_capacity(mems.len());
    for m in &mems {
        let Some(rel) = scope_dir(&m.scope) else {
            tracing::warn!(memory_id = %m.id, scope = %m.scope, "skip export: unmappable scope");
            continue;
        };
        let path = out.join(&rel).join("memories").join(format!("{}.md", m.id));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create memory dir {}", parent.display()))?;
        }
        std::fs::write(&path, memory_md(m)).with_context(|| format!("write {}", path.display()))?;
        index_lines.push(format!("- {} — {rel}/memories/{}.md", label(m), m.id));
    }

    let index_path = out.join("INDEX.md");
    let body = if index_lines.is_empty() {
        String::new()
    } else {
        index_lines.join("\n") + "\n"
    };
    std::fs::write(&index_path, body).with_context(|| format!("write {}", index_path.display()))?;
    Ok(out.to_path_buf())
}

/// 展示标签：非空 title 优先，否则 body 前 20 字（按字符截断）。
pub(crate) fn label(m: &Memory) -> String {
    m.title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| m.body.chars().take(20).collect())
}

/// scope → 相对目录（`personal:hjx` → `personal/hjx`）；无法映射返回 None。
/// 无法映射 = 前缀不是 personal/team、单元为空、或含路径分隔符（防越出导出根）。
fn scope_dir(scope: &str) -> Option<String> {
    let (kind, unit) = scope.split_once(':')?;
    if !matches!(kind, "personal" | "team") || unit.is_empty() || unit.contains(['/', '\\']) {
        return None;
    }
    Some(format!("{kind}/{unit}"))
}

/// 单条记忆的 Markdown 文件内容：frontmatter + 空行 + body。
fn memory_md(m: &Memory) -> String {
    let tags = serde_json::to_string(&m.tags).unwrap_or_else(|_| "[]".to_string());
    let sources = serde_json::to_string(&m.sources).unwrap_or_else(|_| "[]".to_string());
    format!(
        "---\n\
         type: {}\n\
         scope: {}\n\
         confidence: {:?}\n\
         status: {}\n\
         tags: {}\n\
         sources: {}\n\
         created: {}\n\
         modified: {}\n\
         ---\n\n{}\n",
        m.type_.as_str(),
        m.scope,
        m.confidence,
        m.status.as_str(),
        tags,
        sources,
        m.created_at,
        m.modified_at,
        m.body
    )
}

#[cfg(test)]
mod tests {
    use crate::Lingtai;
    use crate::model::{MemoryStatus, MemoryType, NewMemory};

    fn nm(body: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("构建约定".into()),
            body: body.into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec!["fe".into()],
            sources: vec![],
        }
    }

    /// 收集 root 下全部文件的相对路径（排序后），用于验证导出树稳定。
    fn list_rel_files(root: &std::path::Path) -> Vec<String> {
        fn walk(base: &std::path::Path, p: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(p).unwrap() {
                let e = e.unwrap();
                if e.path().is_dir() {
                    walk(base, &e.path(), out);
                } else {
                    out.push(
                        e.path()
                            .strip_prefix(base)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        let mut v = Vec::new();
        walk(root, root, &mut v);
        v.sort();
        v
    }

    #[tokio::test]
    async fn export_produces_tree() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();

        let mut team = nm("团队约定走 trunk-based 的开发流程");
        team.scope = "team:eng".into();
        let t = lt.add(team).await.unwrap();

        let mut pending = nm("待人工确认的冲突记忆，内容样例足够长");
        pending.status = MemoryStatus::Pending;
        let p = lt.add(pending).await.unwrap();

        let out = tempfile::tempdir().unwrap();
        let root = lt.export_md(out.path()).await.unwrap();
        assert_eq!(root, out.path());

        let f = root
            .join("personal/hjx/memories")
            .join(format!("{}.md", m.id));
        assert!(f.exists());
        let s = std::fs::read_to_string(&f).unwrap();
        assert!(s.contains("type: semantic"));
        assert!(s.contains("pnpm"));
        assert!(s.contains("status: active"));
        assert!(s.contains("scope: personal:hjx"));

        assert!(
            root.join("team/eng/memories")
                .join(format!("{}.md", t.id))
                .exists()
        );

        // M1 导出全部状态：pending 也导出，frontmatter 带 status 供人辨别
        let ps = std::fs::read_to_string(
            root.join("personal/hjx/memories")
                .join(format!("{}.md", p.id)),
        )
        .unwrap();
        assert!(ps.contains("status: pending"));

        let idx = std::fs::read_to_string(root.join("INDEX.md")).unwrap();
        assert_eq!(idx.lines().count(), 3);
        assert!(idx.contains(&format!("personal/hjx/memories/{}.md", m.id)));

        // 树稳定：同库重复导出 → 相同文件集合
        let before = list_rel_files(&root);
        lt.export_md(&root).await.unwrap();
        let after = list_rel_files(&root);
        assert_eq!(before, after);
        assert!(before.len() >= 4); // 3 条记忆 + INDEX.md
    }
}
