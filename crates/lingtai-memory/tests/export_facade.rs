//! 导出面门面行为测试（P-2 整文件落 memory：6 件 SqliteStore 直构 +
//! 2 件经门面播种）。批 13b T5 自 core 时代 src/export.rs 平移，
//! 断言零改——`super::` shim glob 引用展开为 canonical 路径
//!（`super::tests::list_snapshot` 为本文件内夹具，去壳后直接可见）。

use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

/// export_transcripts 含 untrusted 行（全量导出语义——
/// 「隔离的是提炼不是删除」，导出逃生舱与 GDPR 面同口径；encode 门仍滤）。
#[tokio::test]
async fn export_transcripts_includes_untrusted_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
    for (sid, untrusted, content) in [
        ("s-trusted", false, "可信会话"),
        ("s-untrusted", true, "不可信会话"),
    ] {
        lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
            &store,
            &lingtai_types::model::NewTranscript {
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
    let n = lingtai_store::export::export_transcripts(&store, out.path(), 0)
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
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
    lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
        &store,
        &lingtai_types::model::NewTranscript {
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
    let root = lingtai_store::export::export_all(&store, out.path())
        .await
        .unwrap();
    assert!(root.join("INDEX.md").exists());
    assert!(
        !root.join("transcripts").exists(),
        "缺省导出不得出现 transcripts 目录"
    );
}

fn nt(owner: &str, session_id: &str, content: &str) -> lingtai_types::model::NewTranscript {
    lingtai_types::model::NewTranscript {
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
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
    let a = lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
        &store,
        &nt("alice", "s1", "alice 的会话原文"),
        None,
    )
    .await
    .unwrap()
    .record;
    let b = lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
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
    let before = list_snapshot(out.path());
    export_transcripts_at(&store, out.path(), 24_000).await;
    let after = list_snapshot(out.path());
    assert_eq!(before, after);
}

/// 截断：超长 content 按 max_chars 截断，frontmatter 标注 truncated 与 chars_total。
#[tokio::test]
async fn export_transcripts_truncates_with_annotation() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
    let long = "字".repeat(300);
    let a = lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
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
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
    let long = "x".repeat(30_000);
    let a = lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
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
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
    lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
        &store,
        &nt("a/b", "s1", "危险 owner"),
        None,
    )
    .await
    .unwrap();
    let ok = lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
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
    store: &dyn lingtai_store::backend::StoreBackend,
    out: &std::path::Path,
    max_chars: usize,
) -> u64 {
    lingtai_store::export::export_transcripts(store, out, max_chars)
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
        occurred_at: None,
        pinned: None,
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

/// prospective 两键进导出——挂账行含 trigger_at、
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
    // 写入面归一收口后落库串恒为 UTC Z 纳秒定长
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
    lingtai_store::backend::StoreBackend::fire_due_triggers(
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

/// 发生时间进导出：与创建时间不同才写 `occurred_at:` 键；缺省行（发生 =
/// 创建）不出键（既有导出形态零漂移）。
#[tokio::test]
async fn export_occurred_at_line_only_when_differs_from_created() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let mut dated = nm("去年三月上线了网关限流");
    dated.occurred_at = Some("2024-03-12T01:00:00Z".into());
    let dated = lt.add(dated).await.unwrap();
    let plain = lt.add(nm("普通记忆没有单独的发生时间")).await.unwrap();

    let out = tempfile::tempdir().unwrap();
    let root = lt.export_md(out.path()).await.unwrap();
    let path_of = |id: &str| root.join("personal/hjx/memories").join(format!("{id}.md"));
    let f = std::fs::read_to_string(path_of(&dated.id)).unwrap();
    assert!(
        f.contains("occurred_at: 2024-03-12T01:00:00.000000000Z"),
        "导出含发生时间键：\n{f}"
    );
    let pf = std::fs::read_to_string(path_of(&plain.id)).unwrap();
    assert!(!pf.contains("occurred_at"), "缺省行不出键：\n{pf}");
}

/// 置顶位进导出：置顶行写 `pinned: true`；未置顶行不出键（既有导出形态
/// 零漂移）。种子正文取够长度——`nm()` 建的是 semantic 行，门面要求正文
/// 至少 10 个字符。
#[tokio::test]
async fn export_pinned_line_only_when_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let mut pinned = nm("被置顶的常驻记忆，正文足够长");
    pinned.pinned = Some(true);
    let pinned = lt.add(pinned).await.unwrap();
    let plain = lt.add(nm("普通记忆不置顶，正文也足够长")).await.unwrap();

    let out = tempfile::tempdir().unwrap();
    let root = lt.export_md(out.path()).await.unwrap();
    let path_of = |id: &str| root.join("personal/hjx/memories").join(format!("{id}.md"));
    let f = std::fs::read_to_string(path_of(&pinned.id)).unwrap();
    assert!(f.contains("pinned: true\n"), "置顶行导出含置顶键：\n{f}");
    let pf = std::fs::read_to_string(path_of(&plain.id)).unwrap();
    assert!(!pf.contains("pinned:"), "未置顶行不出键：\n{pf}");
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

    // 导出全部状态：pending 也导出，frontmatter 带 status 供人辨别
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
