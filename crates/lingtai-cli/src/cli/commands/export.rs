//! export 子命令（服务端侧；M3 起与 serve 分家——serve 管进程，export 管直读）。
//!
//! sqlite 专属（R-M3-10）：`--data-dir` 语义绑定文件库，数据目录必须已有
//! `lingtai.db`——缺失（PG 后端的 data_dir、或任意未初始化目录）时**报错退出**，
//! 不静默新建空库导出空树（T4-M1）；PG 后端的逃生舱 = pg_dump 快照（R-M3-5）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// export 子命令：直连 `data_dir` 只开底账库（`SqliteStore` 装箱为
/// `Arc<dyn StoreBackend>`）后 `export_all(out)`，返回导出根目录。导出只需要
/// 底账——绝不开 `Lingtai` 门面：门面会开 tantivy 索引，与运行中的 serve 抢
/// writer 锁（此前还会触发误清索引，见 F1）。M3-1 起 store 数据面经 async
/// trait（阻塞池在实现内部），本命令自建 Runtime（main 是同步的，与
/// serve_cmd 同款）。
pub fn export_cmd(
    out: Option<&Path>,
    data_dir: Option<&Path>,
    with_transcripts: bool,
    transcript_max_chars: usize,
) -> Result<PathBuf> {
    let data_dir = data_dir.unwrap_or_else(|| Path::new("./data"));
    let out = out.unwrap_or_else(|| Path::new("./export"));
    let db = data_dir.join("lingtai.db");
    // T4-M1：先验库再开——SqliteStore::open 会建库，不检查就把空目录静默
    // 变成空库导出空树（PG 后端的 data_dir 正是这种目录形态）。
    if !db.exists() {
        anyhow::bail!(
            "数据目录不是 sqlite 后端库或未初始化：{}（缺 lingtai.db；\
             PG 后端的逃生舱是 pg_dump 快照，R-M3-10）",
            data_dir.display()
        );
    }
    let store: std::sync::Arc<dyn lingtai_core::backend::StoreBackend> = std::sync::Arc::new(
        lingtai_core::sqlite::SqliteStore::open(&db)
            .with_context(|| format!("open lingtai data dir {}", data_dir.display()))?,
    );
    let rt = tokio::runtime::Runtime::new()?;
    let root = rt.block_on(lingtai_core::export::export_all(store.as_ref(), out))?;
    if with_transcripts {
        let n = rt.block_on(lingtai_core::export::export_transcripts(
            store.as_ref(),
            out,
            transcript_max_chars,
        ))?;
        eprintln!(
            "transcripts: {n} rows exported under {}",
            out.join("transcripts").display()
        );
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T4-M1：缺 lingtai.db 的数据目录（PG 后端 data_dir / 未初始化目录形态）
    /// → 报错文案指向目录形态与 pg_dump 逃生舱，且零残留（不建库、不建导出目录）。
    #[test]
    fn export_errors_on_missing_sqlite_db_without_side_effects() {
        let dir = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let err = export_cmd(
            Some(&out.path().join("export")),
            Some(dir.path()),
            false,
            lingtai_core::export::DEFAULT_TRANSCRIPT_MAX_CHARS,
        )
        .expect_err("缺 lingtai.db 必须报错");
        let msg = format!("{err:#}");
        assert!(msg.contains("不是 sqlite 后端库或未初始化"), "{msg}");
        assert!(
            msg.contains(dir.path().display().to_string().as_str()),
            "{msg}"
        );
        assert!(msg.contains("pg_dump"), "应指引 PG 逃生舱：{msg}");
        assert!(
            !dir.path().join("lingtai.db").exists(),
            "不得静默新建空 lingtai.db"
        );
        assert!(
            !out.path().join("export").exists(),
            "报错退出不得创建导出目录"
        );
    }

    /// 正路：既有 sqlite 数据目录照常导出（sqlite 专属契约不动，accept-m1 第 4 段）。
    /// 注意非 async 测试：`export_cmd` 自建 Runtime，不得在 tokio 测试内嵌套调用。
    #[test]
    fn export_existing_sqlite_dir_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let seed = tokio::runtime::Runtime::new().unwrap();
        seed.block_on(async {
            let lt = lingtai_core::Lingtai::open(dir.path()).unwrap();
            lt.add(lingtai_core::model::NewMemory {
                type_: lingtai_core::model::MemoryType::Semantic,
                scope: "personal:hjx".into(),
                title: Some("导出正路".into()),
                body: "sqlite 数据目录必须照常导出".into(),
                confidence: 0.9,
                status: lingtai_core::model::MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
            })
            .await
            .unwrap();
        });
        // seed Runtime drop 后 index writer 锁释放，export 只读底账（F1a 口径）

        // 库里种一条 transcript（SqliteStore 直写，门面无必要）
        {
            let store =
                lingtai_core::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(lingtai_core::backend::StoreBackend::upsert_transcript(
                &store,
                &lingtai_core::model::NewTranscript {
                    owner: "default".into(),
                    machine: "m1".into(),
                    project: "demo".into(),
                    session_id: "s1".into(),
                    agent: "claude".into(),
                    content: "CLI 集成路径的原文".into(),
                },
            ))
            .unwrap();
        }

        let out = tempfile::tempdir().unwrap();
        let root = export_cmd(
            Some(out.path()),
            Some(dir.path()),
            false,
            lingtai_core::export::DEFAULT_TRANSCRIPT_MAX_CHARS,
        )
        .unwrap();
        assert!(root.join("INDEX.md").exists());
        assert!(
            std::fs::read_to_string(root.join("INDEX.md"))
                .unwrap()
                .contains("导出正路")
        );
        // 缺省零漂移：不开 flag 不导 transcripts
        assert!(!root.join("transcripts").exists());
    }

    /// --with-transcripts：记忆树 + transcripts/<owner>/<id>.md 同根并存。
    #[test]
    fn export_cmd_with_transcripts_flag() {
        let dir = tempfile::tempdir().unwrap();
        let seed = tokio::runtime::Runtime::new().unwrap();
        seed.block_on(async {
            let lt = lingtai_core::Lingtai::open(dir.path()).unwrap();
            lt.add(lingtai_core::model::NewMemory {
                type_: lingtai_core::model::MemoryType::Semantic,
                scope: "personal:hjx".into(),
                title: Some("双导出".into()),
                body: "记忆层与原文层同根并存的导出验证".into(),
                confidence: 0.9,
                status: lingtai_core::model::MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
            })
            .await
            .unwrap();
        });
        let tid = {
            let store =
                lingtai_core::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(lingtai_core::backend::StoreBackend::upsert_transcript(
                &store,
                &lingtai_core::model::NewTranscript {
                    owner: "default".into(),
                    machine: "m1".into(),
                    project: "demo".into(),
                    session_id: "s1".into(),
                    agent: "claude".into(),
                    content: "CLI 集成路径的原文".into(),
                },
            ))
            .unwrap()
            .id
        };

        let out = tempfile::tempdir().unwrap();
        let root = export_cmd(Some(out.path()), Some(dir.path()), true, 24_000).unwrap();
        assert!(root.join("INDEX.md").exists());
        assert!(root.join("personal/hjx/memories").exists());
        let tf = root.join("transcripts/default").join(format!("{tid}.md"));
        let s = std::fs::read_to_string(&tf).unwrap();
        assert!(s.contains("owner: default"));
        assert!(s.contains("CLI 集成路径的原文"));
    }
}
