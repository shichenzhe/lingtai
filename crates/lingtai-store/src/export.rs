//! Markdown 导出（逃生舱）：把底账库导出为人可读、树稳定的 Markdown 文件集合。
//!
//! - scope → 目录：`personal:hjx` → `personal/hjx/memories/<id>.md`、
//!   `team:x` → `team/x/memories/<id>.md`；其他 scope 形态跳过并 warn。
//! - 文件 = YAML frontmatter（type/scope/confidence/status/tags/sources/created/modified，
//!   tags/sources 用 JSON 数组字符串形式）+ 空行 + body。
//! - 根目录写 INDEX.md：一行一条 `- <label> — <scope 路径>/memories/<id>.md`，
//!   按 list_memories 的 modified 降序。
//! - 导出全部状态（pending/conflict 由 frontmatter 的 status 标注，人可辨别）；
//!   transcripts 不导出（缺省不变——`export_transcripts` 是 opt-in 追加面）。
//! - 同库重复导出产生相同文件集合（覆盖写；不清理导出目录中的无关文件）。
//! - zip 下载面与磁盘面共用同一树渲染单点（[`memory_tree_entries`]）。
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
//! # per-user 导出
//!
//! [`export_user`] 是 CLI `--owner <u>` 面：`export_user_data` 投影
//! （`personal:<u>` 全 status + `owner=u` transcripts——REST 导出端点同款
//! DAO）进上述同一目录树口径；树渲染单点 [`write_memory_tree`] 由
//! [`export_all`] 与 [`export_user`] 共用（全库/per-user 只是取数口径不同）。

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::backend::StoreBackend;
use lingtai_types::model::{Memory, TranscriptRecord};

/// transcripts 导出的缺省截断上限（chars）——沿 dream encode/link/profile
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
    for (rel, content) in memory_tree_entries(mems) {
        let path = out.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create memory dir {}", parent.display()))?;
        }
        std::fs::write(&path, content).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}

/// 相对根的树条目：路径（`/` 分隔）+ 文件全文。目录树写盘与 zip 装配共用。
pub type TreeEntry = (String, String);

/// 记忆行集 → 树条目（[`write_memory_tree`] 与 REST zip 面共用的渲染单点）：
/// scope→目录映射、每行一个 `<rel>/memories/<id>.md`，末尾追加根
/// `INDEX.md`（一行一条 `- <label> — <rel>/memories/<id>.md`，行序 =
/// 入参行序——list 面的 modified 降序；空集 = 空文件）。不可映射 scope
/// 跳过并 warn（与磁盘面同口径同文案）。
pub fn memory_tree_entries(mems: &[Memory]) -> Vec<TreeEntry> {
    let mut entries: Vec<TreeEntry> = Vec::with_capacity(mems.len() + 1);
    let mut index_lines: Vec<String> = Vec::with_capacity(mems.len());
    for m in mems {
        let Some(rel) = scope_dir(&m.scope) else {
            tracing::warn!(memory_id = %m.id, scope = %m.scope, "skip export: unmappable scope");
            continue;
        };
        entries.push((format!("{rel}/memories/{}.md", m.id), memory_md(m)));
        index_lines.push(format!("- {} — {rel}/memories/{}.md", label(m), m.id));
    }
    let body = if index_lines.is_empty() {
        String::new()
    } else {
        index_lines.join("\n") + "\n"
    };
    entries.push(("INDEX.md".to_string(), body));
    entries
}

/// transcripts 行集 → 树条目（`transcripts/<owner>/<id>.md`）；owner 防御
/// 与磁盘面同口径（空、含分隔符 → 跳过并 warn）。
pub fn transcript_entries(rows: &[TranscriptRecord], max_chars: usize) -> Vec<TreeEntry> {
    let mut entries: Vec<TreeEntry> = Vec::with_capacity(rows.len());
    for t in rows {
        let Some(owner_dir) = transcript_owner_dir(&t.owner) else {
            tracing::warn!(transcript_id = %t.id, owner = %t.owner, "skip export: unmappable owner");
            continue;
        };
        entries.push((
            format!("transcripts/{owner_dir}/{}.md", t.id),
            transcript_md(t, max_chars),
        ));
    }
    entries
}

/// 条目集 → ZIP 字节：顶层目录 `root/` 单层包裹（解包不成一片散文件），
/// 目录条目显式建（解包器友好）。`root` 须为单个普通路径段（非空、
/// 不含分隔符、不 `.` 开头）——调用方固定形态，这里是防御。
pub fn zip_tree(entries: &[TreeEntry], root: &str) -> Result<Vec<u8>> {
    if root.is_empty() || root.starts_with('.') || root.contains(['/', '\\']) {
        anyhow::bail!("zip root must be a single plain path segment, got {root:?}");
    }
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut dirs: Vec<String> = Vec::new();
    for (rel, _) in entries {
        let mut dir = format!("{root}/{rel}");
        while let Some(i) = dir.rfind('/') {
            dir.truncate(i);
            if !dirs.contains(&dir) {
                dirs.push(dir.clone());
            }
        }
    }
    dirs.sort();
    for d in &dirs {
        zip.add_directory(d.as_str(), opts)
            .with_context(|| format!("zip add dir {d}"))?;
    }
    for (rel, content) in entries {
        let full = format!("{root}/{rel}");
        zip.start_file(full.as_str(), opts)
            .with_context(|| format!("zip start file {full}"))?;
        zip.write_all(content.as_bytes())
            .with_context(|| format!("zip write {full}"))?;
    }
    let w = zip.finish().context("zip finish")?;
    Ok(w.into_inner())
}

/// CLI `--owner <u>` 的直读导出面：复用 per-user 投影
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
///   状态过滤〔含 untrusted 行——隔离的是提炼不是删除，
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
/// 带 TTL 的行附 `expires`
/// 键（无 TTL 不出键——既有导出形态零漂移）；`lingtai memory import` 的
/// 本家 mirror 格式读回该键还原 TTL（他牌格式无此键恒永续）。
/// prospective 两键同族追加——`trigger_at`/
/// `fired_at`（无 trigger 不出键——零漂移）；fired 状态一并导出，
/// 导入还原后不重复触发（逃生舱闭环语义）。
/// `occurred_at` 仅在发生时间 ≠ 创建时间时出键（mirror 读回透传）。
/// `pinned` 仅在置顶时出键（mirror 读回透传）。
pub fn memory_md(m: &Memory) -> String {
    let tags = serde_json::to_string(&m.tags).unwrap_or_else(|_| "[]".to_string());
    let sources = serde_json::to_string(&m.sources).unwrap_or_else(|_| "[]".to_string());
    // TTL 行内插（frontmatter 序在 modified 后）
    let expires_line = m
        .expires_at
        .as_deref()
        .map(|e| format!("expires: {e}\n"))
        .unwrap_or_default();
    // trigger 生命周期两键续在 expires 后（同生命周期键族）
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
    // 发生时间仅在 ≠ 创建时间时写键（相等 = 缺省语义，写键徒增噪声；
    // 读回经 upsert 透传，往返保形）
    let occurred_line = if m.occurred_at != m.created_at {
        format!("occurred_at: {}\n", m.occurred_at)
    } else {
        String::new()
    };
    // 置顶位仅在置顶时写键（未置顶 = 缺省语义，写键徒增噪声；读回经
    // upsert 透传）
    let pinned_line = if m.pinned { "pinned: true\n" } else { "" };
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
         {}{}{}{}{}\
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
        occurred_line,
        pinned_line,
        m.body
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_types::model::{Memory, MemoryStatus, MemoryType, TranscriptRecord};

    /// frontmatter 键序显式断言（批 J 评审小项）：全键形态下键序
    /// type→scope→confidence→status→tags→sources→created→modified→
    /// expires→trigger_at→fired_at→occurred_at——mirror 往返与人的
    /// 对照都依赖稳定序，序变即破形。
    #[test]
    fn memory_md_frontmatter_key_order_stable() {
        let m = Memory {
            id: "x".into(),
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: None,
            body: "正文".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: "2026-01-01T00:00:00.000000000Z".into(),
            modified_at: "2026-01-02T00:00:00.000000000Z".into(),
            last_accessed_at: None,
            expires_at: Some("2027-01-01T00:00:00.000000000Z".into()),
            trigger_at: Some("2026-06-01T00:00:00.000000000Z".into()),
            fired_at: Some("2026-06-01T00:00:01.000000000Z".into()),
            occurred_at: "2025-12-31T00:00:00.000000000Z".into(),
            pinned: false,
        };
        let md = memory_md(&m);
        let keys: Vec<&str> = md
            .lines()
            .skip(1) // 开界 ---
            .take_while(|l| *l != "---") // 止于闭界
            .map(|l| l.split(':').next().unwrap_or(""))
            .collect();
        assert_eq!(
            keys,
            vec![
                "type",
                "scope",
                "confidence",
                "status",
                "tags",
                "sources",
                "created",
                "modified",
                "expires",
                "trigger_at",
                "fired_at",
                "occurred_at",
            ],
            "frontmatter 键序稳定（mirror 往返依赖）"
        );
        assert!(md.contains("occurred_at: 2025-12-31"), "≠创建时间时出键");
    }

    fn mem(id: &str, scope: &str, body: &str) -> Memory {
        Memory {
            id: id.into(),
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: None,
            body: body.into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: "2026-01-01T00:00:00.000000000Z".into(),
            modified_at: "2026-01-02T00:00:00.000000000Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: "2026-01-01T00:00:00.000000000Z".into(),
            pinned: false,
        }
    }

    #[test]
    fn memory_tree_entries_layout_index_and_skip() {
        let mems = vec![
            mem("01a", "personal:hjx", "甲"),
            mem("01b", "team:x", "乙"),
            mem("01c", "weird:scope", "丙"),
        ];
        let es = memory_tree_entries(&mems);
        let paths: Vec<&str> = es.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "personal/hjx/memories/01a.md",
                "team/x/memories/01b.md",
                "INDEX.md"
            ],
            "布局：scope→目录 + 末尾 INDEX.md；不可映射 scope 跳过"
        );
        let index = &es.last().unwrap().1;
        assert_eq!(
            index.lines().count(),
            2,
            "INDEX 行序 = 入参行序，跳过行不进 INDEX"
        );
        assert!(index.contains("- 甲 — personal/hjx/memories/01a.md"));
        assert!(index.contains("team/x/memories/01b.md"));
        assert!(!index.contains("01c"));
        assert_eq!(es[0].1, memory_md(&mems[0]), "文件全文 = memory_md 逐字节");
    }

    #[test]
    fn memory_tree_entries_empty_only_index() {
        let es = memory_tree_entries(&[]);
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].0, "INDEX.md");
        assert_eq!(es[0].1, "", "空集 = 空 INDEX（与磁盘面一致）");
    }

    #[test]
    fn transcript_entries_paths_and_owner_skip() {
        let mk = |id: &str, owner: &str| TranscriptRecord {
            id: id.into(),
            at: "2026-01-01T00:00:00.000000000Z".into(),
            owner: owner.into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: "s-1".into(),
            agent: "claude-code".into(),
            content: "会话原文".into(),
            purged_at: None,
            untrusted: false,
        };
        let rows = vec![mk("t1", "hjx"), mk("t2", ""), mk("t3", "bad/owner")];
        let es = transcript_entries(&rows, 0);
        let paths: Vec<&str> = es.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            vec!["transcripts/hjx/t1.md"],
            "空 owner 与含分隔符的跳过"
        );
        assert_eq!(
            es[0].1,
            transcript_md(&rows[0], 0),
            "全文 = transcript_md 逐字节"
        );
    }

    #[test]
    fn zip_tree_round_trip_and_root_guard() {
        let entries = vec![
            ("personal/hjx/memories/01a.md".to_string(), "甲".to_string()),
            (
                "INDEX.md".to_string(),
                "- 甲 — personal/hjx/memories/01a.md\n".to_string(),
            ),
        ];
        let bytes = zip_tree(&entries, "lingtai-export-x").unwrap();
        assert_eq!(&bytes[..4], b"PK\x03\x04", "zip 魔数");
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| z.by_index_raw(i).unwrap().name().unwrap().to_string())
            .collect();
        assert!(names.iter().any(|n| n == "lingtai-export-x/INDEX.md"));
        assert!(
            names
                .iter()
                .any(|n| n == "lingtai-export-x/personal/hjx/memories/01a.md")
        );
        assert!(
            names
                .iter()
                .any(|n| n == "lingtai-export-x/personal/hjx/memories/"),
            "目录条目显式在场"
        );
        let mut s = String::new();
        std::io::Read::read_to_string(
            &mut z
                .by_name("lingtai-export-x/personal/hjx/memories/01a.md")
                .unwrap(),
            &mut s,
        )
        .unwrap();
        assert_eq!(s, "甲");
        assert!(zip_tree(&entries, "").is_err(), "root 防御：空");
        assert!(zip_tree(&entries, "a/b").is_err(), "root 防御：分隔符");
        assert!(
            zip_tree(&entries, "../x").is_err(),
            "root 防御：. 开头（含越出意图）"
        );
    }
}
