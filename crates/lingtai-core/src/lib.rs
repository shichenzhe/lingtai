//! lingtai-core 门面：组合底账存储（store）与全文索引（index），
//! 提供 Markdown 导出、库快照与 scope 索引视图；llm 是 OpenAI 兼容
//! chat/embedding 客户端（M2 起供提炼与向量召回使用）。
//!
//! 事实源是 `<data_dir>/lingtai.db`；`<data_dir>/index/` 只是可整建的缓存，
//! 每次启动都以库为准全量重建；索引目录损坏时清缓存重试，仍失败则降级为
//! 内存空索引（检索降级，底账与导出逃生舱不受影响）。
//! 索引锁被另一进程持有（`TantivyError::LockFailure`）不算损坏：那是同一
//! data-dir 上已有实例在运行，open 直接报错，绝不触碰目录（也不降级，否则
//! 会绕过文件锁造成双写）。

pub mod export;
pub mod index;
pub mod llm;
pub mod model;
pub mod store;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use crate::index::{Indexer, MemFilter, SearchHit};
use crate::model::{Memory, MemoryStatus, NewMemory};
use crate::store::Store;

/// 核心门面。
pub struct Lingtai {
    pub store: Store,
    pub index: Indexer,
    data_dir: PathBuf,
}

impl Lingtai {
    /// 打开（或创建）实例：建数据目录 → 开底账 → 开索引并以库为准重建。
    /// 索引目录只是缓存：打开失败时告警、清空重试一次；仍失败则降级为内存空索引
    /// （检索无命中但不报错），底账与逃生舱（get/export_md/snapshot）不受影响。
    /// 例外：索引锁被占（另一实例在跑）是运行冲突而非损坏，直接报错且不动目录。
    pub fn open(data_dir: &Path) -> Result<Lingtai> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create data dir {}", data_dir.display()))?;
        let store = Store::open(&data_dir.join("lingtai.db"))?;
        let mems = store.list_memories(None, None, None, u32::MAX)?;
        let index_dir = data_dir.join("index");

        let index = match Self::open_index_dir(&index_dir, &mems) {
            Ok(index) => index,
            Err(first) => {
                if is_index_lock_held(&first) {
                    return Err(anyhow!(
                        "another lingtai instance appears to be running on data dir {} \
                         (tantivy index lock at {} is held); stop it before opening \
                         this data dir again",
                        data_dir.display(),
                        index_dir.display(),
                    ));
                }
                tracing::warn!(error = %first, index_dir = %index_dir.display(),
                    "index open/rebuild failed; index dir is only a cache — wiping it and retrying once");
                let _ = std::fs::remove_dir_all(&index_dir);
                match Self::open_index_dir(&index_dir, &mems) {
                    Ok(index) => index,
                    Err(second) => {
                        if is_index_lock_held(&second) {
                            return Err(anyhow!(
                                "another lingtai instance appears to be running on data dir {} \
                                 (tantivy index lock at {} is held); stop it before opening \
                                 this data dir again",
                                data_dir.display(),
                                index_dir.display(),
                            ));
                        }
                        tracing::warn!(error = %second, index_dir = %index_dir.display(),
                            "index still unusable after retry; continuing with in-RAM empty index                              (search returns no hits; get/export/snapshot unaffected)");
                        Indexer::create_in_ram()?
                    }
                }
            }
        };
        Ok(Lingtai {
            store,
            index,
            data_dir: data_dir.to_path_buf(),
        })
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

    /// 编辑记忆：store 整体更新（旧行快照入版本链）成功后同步索引。
    /// 索引失败仅记 warn 不回滚（R-M2-4：索引是可重建缓存，下次 open 全量重建）。
    pub fn update(&self, id: &str, m: &NewMemory, actor: &str, reason: &str) -> Result<Memory> {
        let mem = self.store.update_memory(id, m, actor, reason)?;
        self.sync_index(&mem);
        Ok(mem)
    }

    /// 翻转状态（错误记忆永不删除，只翻转）：store 落定后同步索引，
    /// conflict/archived 即时对检索不可见（R-M2-4）。
    pub fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        let mem = self.store.set_status(id, status, actor, reason)?;
        self.sync_index(&mem);
        Ok(mem)
    }

    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1）
    /// 成功后同步索引，检索命中即时还原为快照内容。
    pub fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        let mem = self.store.rollback_memory(id, version_no, actor)?;
        self.sync_index(&mem);
        Ok(mem)
    }

    /// 版本链（version_no, actor, reason, at），按 version_no 升序。
    pub fn versions_of(&self, id: &str) -> Result<Vec<(i64, String, Option<String>, String)>> {
        self.store.list_versions(id)
    }

    /// 索引单条同步：replace 失败仅告警（缓存可重建），不影响底账事实。
    fn sync_index(&self, mem: &Memory) {
        if let Err(e) = self.index.replace(mem) {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "index replace failed; index dir is a cache and will be rebuilt on next open");
        }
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

    /// 建目录索引并按底账全量重建；供 `open` 的两次尝试复用。
    fn open_index_dir(dir: &Path, mems: &[Memory]) -> Result<Indexer> {
        let index = Indexer::create(dir)?;
        index.rebuild(mems)?;
        Ok(index)
    }
}

/// 错误链中是否为 tantivy 索引锁被占（`TantivyError::LockFailure`，
/// 0.24 的 writer 以 fs4 文件锁实现，锁忙时即此变体）。
/// 该错误意味着另一进程正持有本 data-dir 的索引，不是缓存损坏。
fn is_index_lock_held(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<tantivy::TantivyError>(),
            Some(tantivy::TantivyError::LockFailure(..))
        )
    })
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

    #[test]
    fn open_errs_without_wiping_when_index_lock_held() {
        let dir = tempfile::tempdir().unwrap();
        let m = {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("锁被其他实例持有时 open 必须报错且不得清索引")).unwrap()
        };
        // 持住 tantivy writer 锁，模拟另一实例（如 serve）正运行于同一 data-dir
        let holder = crate::index::Indexer::create(&dir.path().join("index")).unwrap();
        let meta_before = std::fs::read(dir.path().join("index/meta.json")).unwrap();

        let err = match Lingtai::open(dir.path()) {
            Ok(_) => panic!("索引锁被占时应报错，而不是清缓存重试后静默成功"),
            Err(e) => e,
        };
        assert!(
            err.to_string().to_lowercase().contains("another"),
            "错误应说明另一实例占用数据目录: {err:#}"
        );

        // 未发生清缓存：index 目录与 meta.json 原样保留（不得拆运行中实例的索引）
        let meta_after = std::fs::read(dir.path().join("index/meta.json"))
            .expect("failed open 不得删除 index 目录");
        assert_eq!(meta_before, meta_after);

        // 锁释放后可正常打开，既有数据完好
        drop(holder);
        let lt = Lingtai::open(dir.path()).unwrap();
        assert!(lt.get(&m.id).unwrap().is_some());
    }

    #[test]
    fn open_recovers_after_wiping_broken_index() {
        let dir = tempfile::tempdir().unwrap();
        let m = {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("坏索引时导出逃生舱必须仍然可用")).unwrap()
        };
        // 往 index/ 写垃圾：lingtai.db 完好，open 应清缓存重试恢复而非硬失败
        let index_dir = dir.path().join("index");
        std::fs::write(index_dir.join("meta.json"), b"{ broken json").unwrap();
        std::fs::write(index_dir.join("junk.bin"), b"\x00\x01garbage").unwrap();

        let lt = Lingtai::open(dir.path()).unwrap();
        assert!(lt.get(&m.id).unwrap().is_some());
        let out = tempfile::tempdir().unwrap();
        let root = lt.export_md(out.path()).unwrap(); // 逃生舱不受影响
        assert!(root.join("INDEX.md").exists());
        let hits = lt.search("逃生舱", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1); // 清空重建后检索恢复
    }

    #[test]
    fn open_degrades_to_in_ram_index_when_unrecoverable() {
        let dir = tempfile::tempdir().unwrap();
        let m = {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("索引不可恢复时也要能导出这条记忆")).unwrap()
        };
        // 把 index 路径做成普通文件：清空重试也无法建目录 → 降级为内存空索引
        let index_dir = dir.path().join("index");
        std::fs::remove_dir_all(&index_dir).unwrap();
        std::fs::write(&index_dir, b"not a directory").unwrap();

        let lt = Lingtai::open(dir.path()).unwrap(); // 库完好时不硬失败
        assert!(lt.get(&m.id).unwrap().is_some());
        let out = tempfile::tempdir().unwrap();
        let root = lt.export_md(out.path()).unwrap(); // 逃生舱不受影响
        assert!(root.join("INDEX.md").exists());
        // 检索降级：Ok 且空结果（不 panic、不 Err）
        let hits = lt.search("导出", &MemFilter::default(), 10).unwrap();
        assert!(hits.is_empty());
    }

    // ---- M2-6：门面状态变更同步索引（Ruling R-M2-4）+ 版本链 ----

    #[test]
    fn set_status_updates_search_immediately() {
        // R-M2-4 必须测试：add → set_status(Conflict) → 不重启直接 search →
        // 0 命中（旧语义下陈旧索引文档会继续命中）；再翻回 Active → 命中恢复。
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("统一使用 pnpm 安装依赖")).unwrap();

        let hits = |lt: &Lingtai| lt.search("pnpm", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits(&lt).len(), 1);

        lt.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 测试矛盾")
            .unwrap();
        assert!(
            hits(&lt).is_empty(),
            "置 conflict 后不重启，旧索引文档不得继续命中（R-M2-4）"
        );

        let back = lt
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复核恢复")
            .unwrap();
        assert_eq!(back.status, MemoryStatus::Active);
        assert_eq!(hits(&lt).len(), 1, "翻回 active 后命中恢复");
    }

    #[test]
    fn update_replaces_index_doc_without_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("旧关键词 pnpm 的正文内容")).unwrap();

        let mut next = nm("新关键词 bun 的正文内容");
        next.tags = vec!["fe".into(), "pkg".into()];
        lt.update(&m.id, &next, "human:hjx", "改写措辞").unwrap();

        assert!(
            lt.search("pnpm", &MemFilter::default(), 10).unwrap().is_empty(),
            "update 后旧文档应被 replace 删除"
        );
        let hits = lt.search("bun", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1, "新文档恰好一条（不得重复）");
        assert_eq!(hits[0].id, m.id);

        // 底账侧同样落定
        let got = lt.get(&m.id).unwrap().unwrap();
        assert_eq!(got.body, "新关键词 bun 的正文内容");
        assert_eq!(got.tags, vec!["fe".to_string(), "pkg".to_string()]);
    }

    #[test]
    fn versions_of_ascending_and_rollback_restores() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("第一版正文：使用 pnpm")).unwrap();

        let v2 = nm("第二版正文：改用 bun");
        lt.update(&m.id, &v2, "human:hjx", "改写").unwrap();
        lt.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
            .unwrap();

        // versions_of：version_no 升序，actor/reason 原样；未知 id → 空
        let vs = lt.versions_of(&m.id).unwrap();
        let nos: Vec<i64> = vs.iter().map(|(n, ..)| *n).collect();
        assert_eq!(nos, vec![1, 2]);
        assert_eq!(vs[0].1, "human:hjx");
        assert_eq!(vs[0].2.as_deref(), Some("改写"));
        assert_eq!(vs[1].1, "dream");
        assert!(vs.iter().all(|(_, _, _, at)| !at.is_empty()));
        assert!(lt.versions_of("nope").unwrap().is_empty());

        // rollback 到 v1：内容与状态整体还原（active）、版本链 +1、搜索命中还原内容
        let restored = lt.rollback(&m.id, 1, "human:hjx").unwrap();
        assert_eq!(restored.body, "第一版正文：使用 pnpm");
        assert_eq!(restored.status, MemoryStatus::Active);
        assert_eq!(
            lt.versions_of(&m.id).unwrap().len(),
            3,
            "rollback 前的当前行再快照一条（版本链 +1）"
        );

        assert!(lt.search("bun", &MemFilter::default(), 10).unwrap().is_empty());
        assert_eq!(lt.search("pnpm", &MemFilter::default(), 10).unwrap().len(), 1);

        // 回滚到不存在的版本 → NotFound
        let err = lt.rollback(&m.id, 99, "human:hjx").unwrap_err();
        assert!(err.to_string().contains("99"), "{err:#}");
    }
}

