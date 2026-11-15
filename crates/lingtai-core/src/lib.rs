//! lingtai-core 门面：组合底账存储（store）与全文索引（index），
//! 提供 Markdown 导出、库快照与 scope 索引视图。
//!
//! 事实源是 `<data_dir>/lingtai.db`；`<data_dir>/index/` 只是可整建的缓存，
//! 每次启动都以库为准全量重建。

pub mod export;
pub mod index;
pub mod model;
pub mod store;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::index::{Indexer, MemFilter, SearchHit};
use crate::model::{Memory, NewMemory};
use crate::store::Store;

/// 核心门面。
pub struct Lingtai {
    pub store: Store,
    pub index: Indexer,
    data_dir: PathBuf,
}

impl Lingtai {
    /// 打开（或创建）实例：建数据目录 → 开底账 → 开索引 → 以库为准重建索引。
    pub fn open(data_dir: &Path) -> Result<Lingtai> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create data dir {}", data_dir.display()))?;
        let lt = Lingtai {
            store: Store::open(&data_dir.join("lingtai.db"))?,
            index: Indexer::create(&data_dir.join("index"))?,
            data_dir: data_dir.to_path_buf(),
        };
        lt.rebuild_index()?;
        Ok(lt)
    }

    /// 新增记忆：先落底账（事实源），再进索引；索引失败仅记 warn，不阻断写入。
    pub fn add(&self, m: NewMemory) -> Result<Memory> {
        let mem = self.store.add_memory(&m)?;
        if let Err(e) = self.index.add(&mem) {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "index add failed; index dir is a cache and will be rebuilt on next open");
        }
        Ok(mem)
    }

    /// 按 id 读取记忆（命中时顺带刷新 last_accessed_at）。
    pub fn get(&self, id: &str) -> Result<Option<Memory>> {
        self.store.get_memory(id)
    }

    /// BM25 检索。入口把 limit 钳制为 ≥1（Indexer::search 在 limit=0 时会 panic）。
    pub fn search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
        self.index.search(q, f, limit.max(1))
    }

    /// 导出 Markdown 文件树（逃生舱），返回导出根目录。
    pub fn export_md(&self, out: &Path) -> Result<PathBuf> {
        export::export_all(&self.store, out)
    }

    /// 库快照：`<data_dir>/backups/lingtai-<yyyyMMddTHHmmss>.db`。
    pub fn snapshot(&self) -> Result<PathBuf> {
        let dir = self.data_dir.join("backups");
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create backups dir {}", dir.display()))?;
        let name = format!("lingtai-{}.db", chrono::Utc::now().format("%Y%m%dT%H%M%S"));
        let dst = dir.join(name);
        self.store.snapshot_to(&dst)?;
        Ok(dst)
    }

    /// scope 内记忆的 MEMORY.md 视图：按 modified 降序，至多 `max_lines` 行。
    pub fn index_view(&self, scope: &str, max_lines: usize) -> Result<String> {
        let limit = u32::try_from(max_lines).unwrap_or(u32::MAX);
        let mems = self.store.list_memories(None, None, Some(scope), limit)?;
        let mut out = String::new();
        for m in &mems {
            let date = m.modified_at.split('T').next().unwrap_or("");
            out.push_str(&format!(
                "- [{}] memories/{} · {} · {}\n",
                export::label(m),
                m.id,
                m.type_.as_str(),
                date
            ));
        }
        Ok(out)
    }

    /// 以底账库为准全量重建索引（open 时调用，保证索引与库一致）。
    fn rebuild_index(&self) -> Result<()> {
        let mems = self.store.list_memories(None, None, None, u32::MAX)?;
        self.index.rebuild(&mems)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::index::MemFilter;
    use crate::model::{MemoryStatus, MemoryType, NewMemory};

    use super::Lingtai;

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

    #[test]
    fn facade_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("统一使用 pnpm 安装依赖")).unwrap();
        assert_eq!(lt.get(&m.id).unwrap().map(|g| g.id), Some(m.id.clone()));

        let hits = lt.search("pnpm 依赖", &MemFilter::default(), 10).unwrap();
        assert!(hits.iter().any(|h| h.id == m.id));

        // 无空格中文多词查询（jieba 切出多个 token → 短语查询，依赖位置索引）
        let phrase = lt.search("安装依赖", &MemFilter::default(), 10).unwrap();
        assert!(phrase.iter().any(|h| h.id == m.id));

        // limit=0 在入口被钳为 1：断言不 panic（命中 0 或 1 均可）
        let clamped = lt.search("pnpm", &MemFilter::default(), 0).unwrap();
        assert!(clamped.len() <= 1);
    }

    #[test]
    fn reopen_rebuilds_index_from_store() {
        let dir = tempfile::tempdir().unwrap();
        {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("重建索引后仍能检索到这条记忆")).unwrap();
        }
        // 索引目录只是缓存：清空后重开，启动时以库为准重建
        std::fs::remove_dir_all(dir.path().join("index")).unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let hits = lt.search("重建索引", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn index_view_capped() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for i in 0..250 {
            lt.add(nm(&format!("索引视图压测条目 {:04}：内容各异", i)))
                .unwrap();
        }
        let v = lt.index_view("personal:hjx", 200).unwrap();
        let lines: Vec<&str> = v.lines().collect();
        assert!(!lines.is_empty());
        assert_eq!(lines.len(), 200); // 截断至 max_lines
        assert!(lines
            .iter()
            .all(|l| l.starts_with("- [") && l.contains("memories/")));
        assert!(lines[0].contains("· semantic ·"));

        // 不低于条目数时不截断
        assert_eq!(lt.index_view("personal:hjx", 1000).unwrap().lines().count(), 250);
        // 无命中 scope → 空视图
        assert!(lt.index_view("team:none", 10).unwrap().is_empty());
    }

    #[test]
    fn snapshot_file_created() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("快照文件应包含这条记忆")).unwrap();
        let p = lt.snapshot().unwrap();
        assert!(p.starts_with(dir.path().join("backups")));
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("lingtai-") && name.ends_with(".db"));
        let meta = std::fs::metadata(&p).unwrap();
        assert!(meta.is_file() && meta.len() > 0);
        // 快照自包含：可直接作为新库打开并读出记忆
        let s2 = crate::store::Store::open(&p).unwrap();
        assert_eq!(s2.list_memories(None, None, None, 10).unwrap().len(), 1);
    }
}
