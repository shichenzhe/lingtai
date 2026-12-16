//! memory export 子命令（服务端侧；与 serve 分家——serve 管进程，export 管直读）。
//!
//! sqlite 专属：`--data-dir` 语义绑定文件库，数据目录必须已有
//! `lingtai.db`——缺失（PG 后端的 data_dir、或任意未初始化目录）时**报错退出**，
//! 不静默新建空库导出空树；PG 后端的逃生舱 = pg_dump 快照。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::cli::args::ExportArgs;

/// memory export：直连 `data_dir` 只开底账库（`SqliteStore` 装箱为
/// `Arc<dyn StoreBackend>`）后导出，返回导出根目录。导出只需要底账——
/// 绝不开 `Lingtai` 门面：门面会开 tantivy 索引，与运行中的 serve 抢
/// writer 锁（此前还会触发误清索引，见 F1）。store 数据面经 async
/// trait（阻塞池在实现内部），本命令自建 Runtime（main 是同步的，与
/// serve_cmd 同款）。
///
/// `--owner <u>`：走 per-user 投影（core `export_user_data` ——
/// REST 导出端点同款 DAO）进同一目录树渲染口径，他人/共享 scope 与他人
/// transcripts 零混入；缺省 `None` = 既有全库导出路径逐字节不变。
pub fn export_cmd(args: ExportArgs) -> Result<PathBuf> {
    let ExportArgs {
        out,
        data_dir,
        with_transcripts,
        transcript_max_chars,
        owner,
    } = args;
    let data_dir = data_dir.as_deref().unwrap_or_else(|| Path::new("./data"));
    let out = out.as_deref().unwrap_or_else(|| Path::new("./export"));
    let db = data_dir.join("lingtai.db");
    // 先验库再开——SqliteStore::open 会建库，不检查就把空目录静默
    // 变成空库导出空树（PG 后端的 data_dir 正是这种目录形态）。
    if !db.exists() {
        anyhow::bail!(
            "数据目录不是 sqlite 后端库或未初始化：{}（缺 lingtai.db；\
             PG 后端的逃生舱是 pg_dump 快照，R-M3-10）",
            data_dir.display()
        );
    }
    let store: std::sync::Arc<dyn lingtai_store::backend::StoreBackend> = std::sync::Arc::new(
        lingtai_store::sqlite::SqliteStore::open(&db)
            .with_context(|| format!("open lingtai data dir {}", data_dir.display()))?,
    );
    let rt = tokio::runtime::Runtime::new()?;
    let root = match owner.as_deref() {
        Some(u) => {
            let (root, n) = rt.block_on(lingtai_store::export::export_user(
                store.as_ref(),
                u,
                out,
                with_transcripts,
                transcript_max_chars,
            ))?;
            if with_transcripts {
                eprintln!(
                    "transcripts: {n} rows exported under {}",
                    out.join("transcripts").display()
                );
            }
            root
        }
        None => {
            let root = rt.block_on(lingtai_store::export::export_all(store.as_ref(), out))?;
            if with_transcripts {
                let n = rt.block_on(lingtai_store::export::export_transcripts(
                    store.as_ref(),
                    out,
                    transcript_max_chars,
                ))?;
                eprintln!(
                    "transcripts: {n} rows exported under {}",
                    out.join("transcripts").display()
                );
            }
            root
        }
    };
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
        let err = export_cmd(ExportArgs {
            out: Some(out.path().join("export")),
            data_dir: Some(dir.path().to_path_buf()),
            with_transcripts: false,
            transcript_max_chars: lingtai_store::export::DEFAULT_TRANSCRIPT_MAX_CHARS,
            owner: None,
        })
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
            let lt = lingtai_memory::Lingtai::open(dir.path()).unwrap();
            lt.add(lingtai_types::model::NewMemory {
                type_: lingtai_types::model::MemoryType::Semantic,
                scope: "personal:hjx".into(),
                title: Some("导出正路".into()),
                body: "sqlite 数据目录必须照常导出".into(),
                confidence: 0.9,
                status: lingtai_types::model::MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        });
        // seed Runtime drop 后 index writer 锁释放，export 只读底账（F1a 口径）

        // 库里种一条 transcript（SqliteStore 直写，门面无必要）
        {
            let store =
                lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(
                lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
                    &store,
                    &lingtai_types::model::NewTranscript {
                        owner: "default".into(),
                        machine: "m1".into(),
                        project: "demo".into(),
                        session_id: "s1".into(),
                        agent: "claude".into(),
                        content: "CLI 集成路径的原文".into(),
                        untrusted: false,
                    },
                    None,
                ),
            )
            .unwrap();
        }

        let out = tempfile::tempdir().unwrap();
        let root = export_cmd(ExportArgs {
            out: Some(out.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            with_transcripts: false,
            transcript_max_chars: lingtai_store::export::DEFAULT_TRANSCRIPT_MAX_CHARS,
            owner: None,
        })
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
            let lt = lingtai_memory::Lingtai::open(dir.path()).unwrap();
            lt.add(lingtai_types::model::NewMemory {
                type_: lingtai_types::model::MemoryType::Semantic,
                scope: "personal:hjx".into(),
                title: Some("双导出".into()),
                body: "记忆层与原文层同根并存的导出验证".into(),
                confidence: 0.9,
                status: lingtai_types::model::MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        });
        let tid = {
            let store =
                lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(
                lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
                    &store,
                    &lingtai_types::model::NewTranscript {
                        owner: "default".into(),
                        machine: "m1".into(),
                        project: "demo".into(),
                        session_id: "s1".into(),
                        agent: "claude".into(),
                        content: "CLI 集成路径的原文".into(),
                        untrusted: false,
                    },
                    None,
                ),
            )
            .unwrap()
            .record
            .id
        };

        let out = tempfile::tempdir().unwrap();
        let root = export_cmd(ExportArgs {
            out: Some(out.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            with_transcripts: true,
            transcript_max_chars: 24_000,
            owner: None,
        })
        .unwrap();
        assert!(root.join("INDEX.md").exists());
        assert!(root.join("personal/hjx/memories").exists());
        let tf = root.join("transcripts/default").join(format!("{tid}.md"));
        let s = std::fs::read_to_string(&tf).unwrap();
        assert!(s.contains("owner: default"));
        assert!(s.contains("CLI 集成路径的原文"));
    }

    /// M56 `--owner <u>`：per-user 投影过滤——u1 的 `personal:<u1>` 记忆树
    /// 独占（他人 personal / 共享 team 零混入），INDEX 行数对齐 bundle；
    /// `--with-transcripts` 同过滤（仅 owner=u1 的 transcripts/<u1>/）。
    /// REST `GET /api/users/{u}/export` 同款投影 DAO（export_user_data），
    /// CLI 是 sqlite 直读形态的本地对齐面。注意非 async 测试（同上惯例）。
    #[test]
    fn export_cmd_owner_filters_to_personal_scope() {
        let dir = tempfile::tempdir().unwrap();
        let seed = tokio::runtime::Runtime::new().unwrap();
        let u1_id = seed.block_on(async {
            let lt = lingtai_memory::Lingtai::open(dir.path()).unwrap();
            let nm = |scope: &str, body: &str| lingtai_types::model::NewMemory {
                type_: lingtai_types::model::MemoryType::Semantic,
                scope: scope.into(),
                title: None,
                body: body.into(),
                confidence: 0.9,
                status: lingtai_types::model::MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            };
            let u1 = lt
                .add(nm("personal:u1", "u1 的个人记忆正文内容"))
                .await
                .unwrap();
            let _u2 = lt
                .add(nm("personal:u2", "u2 的个人记忆正文内容"))
                .await
                .unwrap();
            let _team = lt
                .add(nm("team:eng", "团队共享记忆的正文内容"))
                .await
                .unwrap();
            u1.id
        });
        // transcripts：u1/u2 各一（SqliteStore 直写，门面无必要）
        {
            let store =
                lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                for (owner, session) in [("u1", "s1"), ("u2", "s2")] {
                    lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
                        &store,
                        &lingtai_types::model::NewTranscript {
                            owner: owner.into(),
                            machine: "m1".into(),
                            project: "demo".into(),
                            session_id: session.into(),
                            agent: "claude".into(),
                            content: format!("{owner} 的会话原文"),
                            untrusted: false,
                        },
                        None,
                    )
                    .await
                    .unwrap();
                }
            });
        }

        let out = tempfile::tempdir().unwrap();
        let root = export_cmd(ExportArgs {
            out: Some(out.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            with_transcripts: true,
            transcript_max_chars: 24_000,
            owner: Some("u1".into()),
        })
        .unwrap();
        // 记忆树：恰 u1 一行（他人/共享零混入）
        assert!(
            root.join("personal/u1/memories")
                .join(format!("{u1_id}.md"))
                .exists()
        );
        assert!(!root.join("personal/u2").exists(), "他人 personal 不得混入");
        assert!(!root.join("team").exists(), "共享 scope 不得混入");
        let idx = std::fs::read_to_string(root.join("INDEX.md")).unwrap();
        assert_eq!(idx.lines().count(), 1, "INDEX 恰一行：{idx}");
        assert!(idx.contains(&u1_id));
        // transcripts 同过滤：仅 transcripts/u1/
        assert!(root.join("transcripts/u1").exists());
        assert!(
            !root.join("transcripts/u2").exists(),
            "他人 transcripts 不得混入"
        );
        let owners: Vec<_> = std::fs::read_dir(root.join("transcripts"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            owners,
            vec!["u1".to_string()],
            "transcripts 目录恰 u1：{owners:?}"
        );

        // ghost 用户：谓词空集是合法形态——空 INDEX 不报错（与全库导出的
        // 空库形态同款：INDEX.md 空文件、无记忆目录）
        let out2 = tempfile::tempdir().unwrap();
        let root2 = export_cmd(ExportArgs {
            out: Some(out2.path().to_path_buf()),
            data_dir: Some(dir.path().to_path_buf()),
            with_transcripts: false,
            transcript_max_chars: 24_000,
            owner: Some("ghost".into()),
        })
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(root2.join("INDEX.md"))
                .unwrap()
                .lines()
                .count(),
            0
        );
        assert!(!root2.join("personal").exists());
    }
}
