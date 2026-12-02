//! Markdown 导出（逃生舱）：把底账库导出为人可读、树稳定的 Markdown 文件集合。
//!
//! - scope → 目录：`personal:hjx` → `personal/hjx/memories/<id>.md`、
//!   `team:x` → `team/x/memories/<id>.md`；其他 scope 形态跳过并 warn。
//! - 文件 = YAML frontmatter（type/scope/confidence/status/tags/sources/created/modified，
//!   tags/sources 用 JSON 数组字符串形式）+ 空行 + body。
//! - 根目录写 INDEX.md：一行一条 `- <label> — <scope 路径>/memories/<id>.md`，
//!   按 list_memories 的 modified 降序。
//! - M1 导出全部状态（pending/conflict 由 frontmatter 的 status 标注，人可辨别）；
//!   transcripts 不导出（缺省不变——`export_transcripts` 是 opt-in 追加面）。
//! - 同库重复导出产生相同文件集合（覆盖写；不清理导出目录中的无关文件）。
//!
//! # transcripts opt-in 导出（Letta 式分组件）
//!
//! [`export_transcripts`] 把 T0 原文按 `transcripts/<owner>/<id>.md` 追加导出：
//! frontmatter（owner/machine/project/session_id/agent/at/truncated/chars_total）
//! + 原文（按 `max_chars` 截断，0 = 不限——缺省 [`DEFAULT_TRANSCRIPT_MAX_CHARS`]
//!   沿 dream 各 pass 的 24k chars 口径）。
//!
//! 本地直读逃生舱 = 文件系统权限即授权（能读 data-dir 的人本就能读
//! sqlite 原文），不引入新暴露面。
//!
//! # per-user 导出（M56）
//!
//! [`export_user`] 是 CLI `--owner <u>` 面：`export_user_data` 投影
//! （`personal:<u>` 全 status + `owner=u` transcripts——REST 导出端点同款
//! DAO）进上述同一目录树口径；树渲染单点 [`write_memory_tree`] 由
//! [`export_all`] 与 [`export_user`] 共用（全库/per-user 只是取数口径不同）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::backend::StoreBackend;
use crate::model::{Memory, TranscriptRecord};

/// transcripts 导出的缺省截断上限（chars）——沿 dream encode/audit/link/profile
/// 各 pass 的 24k 口径（spec §12.27 A4-1"截断策略沿 encode 的 24k 上限或参数化"）。
pub const DEFAULT_TRANSCRIPT_MAX_CHARS: usize = 24_000;

/// 导出全部记忆到 `out` 目录（不存在则创建），返回该根目录。
pub async fn export_all(store: &dyn StoreBackend, out: &Path) -> Result<PathBuf> {
    let mems = store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await?;
    write_memory_tree(&mems, out)?;
    Ok(out.to_path_buf())
}

/// 记忆行集 → 目录树（[`export_all`] 与 [`export_user`] 的共用渲染单点：
/// scope→目录映射、frontmatter 文件、INDEX.md；调用方负责行集的取数口径
/// ——全库或 per-user 过滤）。
fn write_memory_tree(mems: &[Memory], out: &Path) -> Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("create export dir {}", out.display()))?;

    let mut index_lines: Vec<String> = Vec::with_capacity(mems.len());
    for m in mems {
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
    Ok(())
}

/// （M56，Task 5）CLI `--owner <u>` 的直读导出面：复用 per-user 投影
/// （[`StoreBackend::export_user_data`]——`personal:<u>` 全 status 记忆 +
/// `owner = u` transcripts，REST 导出端点同款 DAO）进现有目录树口径
/// （[`write_memory_tree`] 同一渲染单点，他人/共享 scope 零混入）；
/// `with_transcripts` 时追加 `transcripts/<owner>/<id>.md`（bundle 内已按
/// owner 过滤，不扫全表；截断口径同 [`export_transcripts`]）。返回
/// （导出根目录, transcripts 实际写出行数）。
pub async fn export_user(
    store: &dyn StoreBackend,
    username: &str,
    out: &Path,
    with_transcripts: bool,
    transcript_max_chars: usize,
) -> Result<(PathBuf, u64)> {
    let bundle = store.export_user_data(username).await?;
    write_memory_tree(&bundle.memories, out)?;
    let mut written: u64 = 0;
    if with_transcripts {
        for t in &bundle.transcripts {
            let Some(owner_dir) = transcript_owner_dir(&t.owner) else {
                tracing::warn!(transcript_id = %t.id, owner = %t.owner, "skip export: unmappable owner");
                continue;
            };
            let dir = out.join("transcripts").join(&owner_dir);
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("create transcript dir {}", dir.display()))?;
            let path = dir.join(format!("{}.md", t.id));
            std::fs::write(&path, transcript_md(t, transcript_max_chars))
                .with_context(|| format!("write {}", path.display()))?;
            written += 1;
        }
    }
    Ok((out.to_path_buf(), written))
}

/// opt-in 导出全部 transcripts（T0 原文）到 `out/transcripts/<owner>/<id>.md`，
/// 返回实际写出的行数（被 owner 路径防御跳过的行不计）。
///
/// - 全量扫表（`unprocessed_transcripts(None, u32::MAX, true)`——该口无
///   状态过滤〔含 untrusted 行，M86 Minor-1 清偿：隔离的是提炼不是删除，
///   与 GDPR 导出面同口径〕，`after_id = None` 即全表按 id/ULID 时间序；
///   导出与 dream 水位无关）。
/// - owner 防御同 [`scope_dir`] 口径：空、含 `/` 或 `\` → 跳过并 warn
///   （防越出导出根；transcripts 行的 owner 来自捕获侧 token 解析，正常
///   形态是身份字符串）。
/// - `max_chars = 0` 表示不截断；截断行 frontmatter 标 `truncated: true` 与
///   `chars_total`（原始长度），不静默截。
/// - 与记忆导出同款幂等口径：覆盖写、不清理导出目录中的无关文件（upsert
///   换新 ULID 后旧行文件会残留，与记忆导出行为一致，人可辨别）。
pub async fn export_transcripts(
    store: &dyn StoreBackend,
    out: &Path,
    max_chars: usize,
) -> Result<u64> {
    let rows = store.unprocessed_transcripts(None, u32::MAX, true).await?;
    let mut written: u64 = 0;
    for t in &rows {
        let Some(owner_dir) = transcript_owner_dir(&t.owner) else {
            tracing::warn!(transcript_id = %t.id, owner = %t.owner, "skip export: unmappable owner");
            continue;
        };
        let dir = out.join("transcripts").join(&owner_dir);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create transcript dir {}", dir.display()))?;
        let path = dir.join(format!("{}.md", t.id));
        std::fs::write(&path, transcript_md(t, max_chars))
            .with_context(|| format!("write {}", path.display()))?;
        written += 1;
    }
    Ok(written)
}

/// transcripts 行的 owner → 目录段；路径防御（非空、无分隔符）。
fn transcript_owner_dir(owner: &str) -> Option<String> {
    if owner.is_empty() || owner.contains(['/', '\\']) {
        return None;
    }
    Some(owner.to_string())
}

/// 单条 transcript 的 Markdown：frontmatter + 原文（截断可选）。
/// （pub 供 serve UI 导出复用——单文件流式下载逐条嵌同款口径。）
pub fn transcript_md(t: &TranscriptRecord, max_chars: usize) -> String {
    let total = t.content.chars().count();
    let truncated = max_chars > 0 && total > max_chars;
    let body: String = if truncated {
        t.content.chars().take(max_chars).collect()
    } else {
        t.content.clone()
    };
    format!(
        "---\n\
         id: {}\n\
         owner: {}\n\
         machine: {}\n\
         project: {}\n\
         session_id: {}\n\
         agent: {}\n\
         at: {}\n\
         truncated: {}\n\
         chars_total: {}\n\
         ---\n\n{}\n",
        t.id, t.owner, t.machine, t.project, t.session_id, t.agent, t.at, truncated, total, body
    )
}

/// 展示标签：非空 title 优先，否则 body 前 20 字（按字符截断）。
/// （pub 供 serve UI 导出复用。）
pub fn label(m: &Memory) -> String {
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
/// （pub 供 serve UI 导出复用——单文件流式下载逐条嵌同款口径。）
/// M85（快审 F3，R-M85-8 逃生舱语义闭环）：带 TTL 的行附 `expires`
/// 键（无 TTL 不出键——既有导出形态零漂移）；`lingtai import` 的
/// 本家 mirror 格式读回该键还原 TTL（他牌格式无此键恒永续）。
/// M96（T2，spec §三）：prospective 两键同族追加——`trigger_at`/
/// `fired_at`（无 trigger 不出键——零漂移）；fired 状态一并导出，
/// 导入还原后不重复触发（逃生舱闭环语义）。
pub fn memory_md(m: &Memory) -> String {
    let tags = serde_json::to_string(&m.tags).unwrap_or_else(|_| "[]".to_string());
    let sources = serde_json::to_string(&m.sources).unwrap_or_else(|_| "[]".to_string());
    // TTL 行内插（frontmatter 序在 modified 后）
    let expires_line = m
        .expires_at
        .as_deref()
        .map(|e| format!("expires: {e}\n"))
        .unwrap_or_default();
    // M96：trigger 生命周期两键续在 expires 后（同生命周期键族）
    let trigger_line = m
        .trigger_at
        .as_deref()
        .map(|t| format!("trigger_at: {t}\n"))
        .unwrap_or_default();
    let fired_line = m
        .fired_at
        .as_deref()
        .map(|f| format!("fired_at: {f}\n"))
        .unwrap_or_default();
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
         {}{}{}\
         ---\n\n{}\n",
        m.type_.as_str(),
        m.scope,
        m.confidence,
        m.status.as_str(),
        tags,
        sources,
        m.created_at,
        m.modified_at,
        expires_line,
        trigger_line,
        fired_line,
        m.body
    )
}

#[cfg(test)]
mod tests {
    use crate::Lingtai;
    use crate::model::{MemoryStatus, MemoryType, NewMemory};

    /// M86 Minor-1 清偿：export_transcripts 含 untrusted 行（全量导出语义——
    /// 「隔离的是提炼不是删除」，导出逃生舱与 GDPR 面同口径；encode 门仍滤）。
    #[tokio::test]
    async fn export_transcripts_includes_untrusted_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        for (sid, untrusted, content) in [
            ("s-trusted", false, "可信会话"),
            ("s-untrusted", true, "不可信会话"),
        ] {
            crate::backend::StoreBackend::upsert_transcript_tristate_timed(
                &store,
                &crate::model::NewTranscript {
                    owner: "default".into(),
                    machine: "m1".into(),
                    project: "p1".into(),
                    session_id: sid.into(),
                    agent: "claude".into(),
                    content: content.into(),
                    untrusted,
                },
                None,
            )
            .await
            .unwrap();
        }
        let out = tempfile::tempdir().unwrap();
        let n = super::export_transcripts(&store, out.path(), 0)
            .await
            .unwrap();
        assert_eq!(n, 2, "导出须含 untrusted 行（全量扫表语义）");
        let bodies: Vec<String> = std::fs::read_dir(out.path().join("transcripts/default"))
            .unwrap()
            .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap_or_default())
            .collect();
        assert!(
            bodies.iter().any(|b| b.contains("不可信会话")),
            "untrusted 行内容须落导出（按 id 命名的文件群）"
        );
    }

    /// transcripts 导出缺省不进 export_all：现有树无 transcripts 目录（零漂移锁定）。
    #[tokio::test]
    async fn export_all_never_writes_transcripts_dir() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &crate::model::NewTranscript {
                owner: "default".into(),
                machine: "m1".into(),
                project: "p1".into(),
                session_id: "s1".into(),
                agent: "claude".into(),
                content: "原始对话".into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap();

        let out = tempfile::tempdir().unwrap();
        let root = super::export_all(&store, out.path()).await.unwrap();
        assert!(root.join("INDEX.md").exists());
        assert!(
            !root.join("transcripts").exists(),
            "缺省导出不得出现 transcripts 目录"
        );
    }

    fn nt(owner: &str, session_id: &str, content: &str) -> crate::model::NewTranscript {
        crate::model::NewTranscript {
            owner: owner.into(),
            machine: "m1".into(),
            project: "demo".into(),
            session_id: session_id.into(),
            agent: "claude".into(),
            content: content.into(),
            untrusted: false,
        }
    }

    /// opt-in 导出：transcripts/<owner>/<id>.md 树 + frontmatter 元信息 + 正文原文。
    #[tokio::test]
    async fn export_transcripts_produces_owner_tree() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        let a = crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &nt("alice", "s1", "alice 的会话原文"),
            None,
        )
        .await
        .unwrap()
        .record;
        let b = crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &nt("bob", "s2", "bob 的会话原文"),
            None,
        )
        .await
        .unwrap()
        .record;

        let out = tempfile::tempdir().unwrap();
        let n = export_transcripts_at(&store, out.path(), 24_000).await;
        assert_eq!(n, 2);

        let fa = std::fs::read_to_string(
            out.path()
                .join("transcripts/alice")
                .join(format!("{}.md", a.id)),
        )
        .unwrap();
        assert!(fa.contains("owner: alice"));
        assert!(fa.contains("session_id: s1"));
        assert!(fa.contains("agent: claude"));
        assert!(fa.contains("machine: m1"));
        assert!(fa.contains("at: "));
        assert!(fa.contains("alice 的会话原文"));
        assert!(
            std::fs::read_to_string(
                out.path()
                    .join("transcripts/bob")
                    .join(format!("{}.md", b.id))
            )
            .unwrap()
            .contains("bob 的会话原文")
        );

        // 树稳定：重复导出文件集合不变
        let before = super::tests::list_snapshot(out.path());
        export_transcripts_at(&store, out.path(), 24_000).await;
        let after = super::tests::list_snapshot(out.path());
        assert_eq!(before, after);
    }

    /// 截断：超长 content 按 max_chars 截断，frontmatter 标注 truncated 与 chars_total。
    #[tokio::test]
    async fn export_transcripts_truncates_with_annotation() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        let long = "字".repeat(300);
        let a = crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &nt("alice", "s1", &long),
            None,
        )
        .await
        .unwrap()
        .record;

        let out = tempfile::tempdir().unwrap();
        export_transcripts_at(&store, out.path(), 100).await;

        let f = std::fs::read_to_string(
            out.path()
                .join("transcripts/alice")
                .join(format!("{}.md", a.id)),
        )
        .unwrap();
        assert!(f.contains("truncated: true"));
        assert!(f.contains("chars_total: 300"));
        // 正文恰 100 字（frontmatter 之后的内容段）
        let body = f.split("\n---\n\n").nth(1).unwrap().trim_end();
        assert_eq!(body.chars().count(), 100);
    }

    /// max_chars = 0 → 不截断（完整导出），truncated: false。
    #[tokio::test]
    async fn export_transcripts_zero_means_unlimited() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        let long = "x".repeat(30_000);
        let a = crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &nt("alice", "s1", &long),
            None,
        )
        .await
        .unwrap()
        .record;

        let out = tempfile::tempdir().unwrap();
        export_transcripts_at(&store, out.path(), 0).await;

        let f = std::fs::read_to_string(
            out.path()
                .join("transcripts/alice")
                .join(format!("{}.md", a.id)),
        )
        .unwrap();
        assert!(f.contains("truncated: false"));
        assert!(f.contains("chars_total: 30000"));
        let body = f.split("\n---\n\n").nth(1).unwrap().trim_end();
        assert_eq!(body.chars().count(), 30_000);
    }

    /// owner 含路径分隔符 → 跳过并继续（防越出导出根；返回计数不含被跳过行）。
    #[tokio::test]
    async fn export_transcripts_owner_path_guard() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &nt("a/b", "s1", "危险 owner"),
            None,
        )
        .await
        .unwrap();
        let ok = crate::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &nt("alice", "s2", "正常 owner"),
            None,
        )
        .await
        .unwrap()
        .record;

        let out = tempfile::tempdir().unwrap();
        let n = export_transcripts_at(&store, out.path(), 24_000).await;
        assert_eq!(n, 1);
        assert!(
            out.path()
                .join("transcripts/alice")
                .join(format!("{}.md", ok.id))
                .exists()
        );
        assert!(!out.path().join("transcripts/a").exists());
    }

    /// 测试助手：跑 export_transcripts（async 上下文直调）。
    async fn export_transcripts_at(
        store: &dyn crate::backend::StoreBackend,
        out: &std::path::Path,
        max_chars: usize,
    ) -> u64 {
        super::export_transcripts(store, out, max_chars)
            .await
            .unwrap()
    }

    /// 测试助手：目录快照（相对路径排序），复用 walk 逻辑。
    fn list_snapshot(root: &std::path::Path) -> Vec<String> {
        let mut v = Vec::new();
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
        walk(root, root, &mut v);
        v.sort();
        v
    }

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
            expires_at: None,
            trigger_at: None,
            fired_at: None,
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

    /// M96（T2，spec §三）：prospective 两键进导出——挂账行含 trigger_at、
    /// fire 后含 fired_at、普通行两键俱缺（零漂移）。fired_at 状态一并
    /// 导出（导入还原后不重复触发——逃生舱闭环语义）。
    #[tokio::test]
    async fn export_includes_prospective_fields() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let mut due = nm("到期提醒：周五和小王复盘");
        due.trigger_at = Some("2026-12-05T00:00:00Z".into());
        let m = lt.add(due).await.unwrap();
        let plain = lt
            .add(nm("普通记忆无触发面的正文样例足够长"))
            .await
            .unwrap();

        let out = tempfile::tempdir().unwrap();
        let root = lt.export_md(out.path()).await.unwrap();
        let path_of = |id: &str| root.join("personal/hjx/memories").join(format!("{id}.md"));
        let f = std::fs::read_to_string(path_of(&m.id)).unwrap();
        // R-M96-T1a（T4）：写入面归一收口后落库串恒为 UTC Z 纳秒定长
        // 形态（Lingtai::add 单点）——导出面读回归一串（T2 时的裸入参
        // 形态断言随归一落地滚动）
        assert!(
            f.contains("trigger_at: 2026-12-05T00:00:00.000000000Z"),
            "挂账行导出含 trigger_at（归一形态）：\n{f}"
        );
        assert!(!f.contains("fired_at"), "未触发无 fired_at 键");
        // 普通行零漂移：两键俱缺（既有导出形态不变）
        let pf = std::fs::read_to_string(path_of(&plain.id)).unwrap();
        assert!(
            !pf.contains("trigger_at") && !pf.contains("fired_at"),
            "普通记忆两键俱缺：\n{pf}"
        );

        // fire 后重导：fired_at 键在场、trigger_at 保留（未 ack）
        crate::backend::StoreBackend::fire_due_triggers(
            &*lt.store,
            std::slice::from_ref(&m.id),
            "2026-12-05T00:01:00Z",
        )
        .await
        .unwrap();
        lt.export_md(out.path()).await.unwrap();
        let f2 = std::fs::read_to_string(path_of(&m.id)).unwrap();
        assert!(
            f2.contains("fired_at: 2026-12-05T00:01:00.000000000Z"),
            "fire 后导出含 fired_at（归一形态）：\n{f2}"
        );
        assert!(
            f2.contains("trigger_at: 2026-12-05T00:00:00.000000000Z"),
            "fire 后 trigger_at 保留（未 ack；归一形态）"
        );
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
