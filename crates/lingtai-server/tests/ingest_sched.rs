//! ingest 调度器测试（spec §7）：静默后采集入库 + 水位推进 + 事件落账；
//! 进行中（未静默）不采；agents 空 = 不 spawn。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::AppState;
use lingtai_server::IngestCfg;
use lingtai_server::ingest_sched::spawn_with_roots;

const MINI: &str = r#"{"type":"user","timestamp":"2026-11-15T02:10:05.100Z","message":{"role":"user","content":"调度器测试问题"}}
{"type":"assistant","timestamp":"2026-11-15T02:10:09.500Z","message":{"role":"assistant","content":[{"type":"text","text":"调度器测试回答。"}]}}
"#;

fn test_state(dir: &std::path::Path) -> AppState {
    let lt = Arc::new(Lingtai::open_with_dims(dir, 2).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    AppState {
        system_config: Default::default(),
        lt,
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

/// mtime 设到过去（touch -t；不引 filetime 依赖）。
fn age_file(path: &std::path::Path) {
    let _ = std::process::Command::new("touch")
        .arg("-t")
        .arg("202011231200")
        .arg(path)
        .status();
}

async fn ingest_events(lt: &Lingtai) -> i64 {
    // events 表近窗直查（判"新增"足够）
    lt.store
        .list_recent_events(30)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, kind, _, _)| kind == "ingest.scan")
        .count() as i64
}

#[tokio::test]
async fn quiet_file_imports_once_advances_watermark_then_silent() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("s1.jsonl"), MINI).unwrap();
    age_file(&root.path().join("s1.jsonl"));

    let mut roots = HashMap::new();
    roots.insert("claude-code".to_string(), vec![root.path().to_path_buf()]);
    let cfg = IngestCfg {
        agents: vec!["claude-code".into()],
        interval_secs: 1,
        quiet_secs: 0,
        roots: Default::default(),
    };
    let h = spawn_with_roots(st.clone(), &cfg, roots.clone(), None);

    // 两轮窗口（interval 1s + 首 tick 立即）
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    // 段已入库：transcripts 含 s1-w001（agent=claude-code，at 保真）
    let rows = st
        .lt
        .store
        .recent_session_transcripts("default", 10)
        .await
        .unwrap();
    let hit = rows.iter().find(|r| r.session_id == "s1-w001");
    let hit = hit.expect("段 s1-w001 应已入库");
    assert_eq!(hit.agent, "claude-code");
    assert!(
        hit.at.starts_with("2026-11-15T02:10:05"),
        "at 时间保真：{}",
        hit.at
    );
    // 水位已写
    let wm = st
        .lt
        .store
        .get_dream_state(&format!(
            "ingest:claude-code:{}",
            root.path().join("s1.jsonl").display()
        ))
        .await
        .unwrap();
    assert!(wm.is_some(), "水位键已写");

    // 第二轮全零（水位命中）→ 事件数不增：重新起 1 轮验证
    let before = ingest_events(&st.lt).await;
    let h2 = spawn_with_roots(st.clone(), &cfg, roots, None);
    tokio::time::sleep(Duration::from_millis(1300)).await;
    h2.abort();
    let after = ingest_events(&st.lt).await;
    assert_eq!(
        before, after,
        "稳态安静：水位命中的轮不新增事件（{before} -> {after}）"
    );
    assert!(before >= 1, "首轮动作轮有事件");
}

#[tokio::test]
async fn fresh_file_waits_for_quiet() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("s2.jsonl"), MINI).unwrap();
    // 不 age：mtime = 现在；quiet_secs=3600 → 恒判定"进行中"

    let mut roots = HashMap::new();
    roots.insert("claude-code".to_string(), vec![root.path().to_path_buf()]);
    let cfg = IngestCfg {
        agents: vec!["claude-code".into()],
        interval_secs: 1,
        quiet_secs: 3600,
        roots: Default::default(),
    };
    let h = spawn_with_roots(st.clone(), &cfg, roots, None);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    let rows = st
        .lt
        .store
        .recent_session_transcripts("default", 10)
        .await
        .unwrap();
    assert!(
        rows.iter().all(|r| r.session_id != "s2-w001"),
        "未静默文件不被采集：{:?}",
        rows.iter()
            .map(|r| r.session_id.clone())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn empty_agents_never_spawns() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let cfg = IngestCfg::default();
    let h = spawn_with_roots(st.clone(), &cfg, HashMap::new(), None);
    // trivial 任务立即完成（不进循环）
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.is_finished(), "agents 空 = 不进入循环");
    let rows = st
        .lt
        .store
        .recent_session_transcripts("default", 10)
        .await
        .unwrap();
    assert!(rows.is_empty());
}

#[test]
fn ingest_cfg_defaults_and_toml_parse() {
    let cfg: IngestCfg = toml::from_str("").unwrap();
    assert!(cfg.agents.is_empty());
    assert_eq!(cfg.interval_secs, 300);
    assert_eq!(cfg.quiet_secs, 120);
    let cfg: IngestCfg =
        toml::from_str("agents = [\"pi\", \"opencode\"]\ninterval_secs = 2\nquiet_secs = 0\n")
            .unwrap();
    assert_eq!(cfg.agents, vec!["pi", "opencode"]);
    assert_eq!(cfg.interval_secs, 2);
    assert_eq!(cfg.quiet_secs, 0);
    // 整段并入 ServeConfig：缺省可解析（旧配置零漂移）
    let sc: lingtai_server::ServeConfig =
        toml::from_str("[server]\nbind = \"0.0.0.0:8420\"\n").unwrap();
    assert!(sc.ingest.agents.is_empty());
}

/// M75 R-M75-1：`[ingest.roots]` 段解析 + 提取（缺键 = 默认根原行为，
/// 键存在 = 完全取代）。
#[test]
fn ingest_cfg_roots_parses_and_extracts() {
    let cfg: IngestCfg = toml::from_str(
        // 注：from_str::<IngestCfg> 的顶层视角（生产配置文件里嵌在
        // [ingest] 下时等价形态为 [ingest.roots]）
        r#"agents = ["docs"]
interval_secs = 30
[roots]
docs = ["/tmp/notes-one", "/tmp/notes-two"]
"#,
    )
    .unwrap();
    let m = lingtai_server::ingest_cfg_roots(&cfg);
    assert_eq!(
        m.get("docs"),
        Some(&vec![
            std::path::PathBuf::from("/tmp/notes-one"),
            std::path::PathBuf::from("/tmp/notes-two")
        ]),
        "roots 段键值数组完整提取（全路径等值）"
    );
}

/// M75 零漂移：不配 roots 段 → 空 map（挂点注入空 = default_roots 原行为）。
#[test]
fn ingest_cfg_without_roots_is_empty_map() {
    let cfg: IngestCfg = toml::from_str("agents = [\"claude-code\"]\n").unwrap();
    assert!(lingtai_server::ingest_cfg_roots(&cfg).is_empty());
}

/// M75 集成：docs agent 经 roots 注入被调度扫描（M74 CLI-only 转 serve
/// 增量形态首证）——mydocs/a.md → transcripts "mydocs/a-w001" + 水位键。
#[tokio::test]
async fn docs_agent_schedules_via_roots() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let outer = tempfile::tempdir().unwrap();
    let mydocs = outer.path().join("mydocs");
    std::fs::create_dir_all(&mydocs).unwrap();
    std::fs::write(mydocs.join("a.md"), "# 甲\n文档正文").unwrap();
    age_file(&mydocs.join("a.md"));

    let mut roots = HashMap::new();
    roots.insert("docs".to_string(), vec![mydocs.clone()]);
    let cfg = IngestCfg {
        agents: vec!["docs".into()],
        interval_secs: 1,
        quiet_secs: 0,
        roots: Default::default(),
    };
    let h = spawn_with_roots(st.clone(), &cfg, roots, None);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    let rows = st
        .lt
        .store
        .recent_session_transcripts("default", 10)
        .await
        .unwrap();
    let hit = rows
        .iter()
        .find(|r| r.session_id == "mydocs/a-w001")
        .expect("段 mydocs/a-w001 应已入库（root 前缀键）");
    assert_eq!(hit.agent, "docs");
    let wm = st
        .lt
        .store
        .get_dream_state(&format!("ingest:docs:{}", mydocs.join("a.md").display()))
        .await
        .unwrap();
    assert!(wm.is_some(), "docs 水位键已写");
}

/// M75 快审 Important-1 护栏：`spawn_ingest_scheduler → ingest_cfg_roots`
/// 注入线是 M74 Important-1 静默 no-op 的病灶——本用例经全量 `ServeConfig`
/// TOML（`[ingest]` + `[ingest.roots]` 文档形态）驱动生产挂点，挂点若回退
/// `HashMap::new()` 本测试即红（回退 = docs 静默 no-op 复发）。
#[tokio::test]
async fn production_hook_wires_ingest_roots_config() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let outer = tempfile::tempdir().unwrap();
    let mydocs = outer.path().join("mydocs");
    std::fs::create_dir_all(&mydocs).unwrap();
    std::fs::write(mydocs.join("b.md"), "# 乙\n护栏文档").unwrap();
    age_file(&mydocs.join("b.md"));

    let cfg: lingtai_server::ServeConfig = toml::from_str(&format!(
        r#"[server]
bind = "127.0.0.1:0"

[storage]

[ingest]
agents = ["docs"]
interval_secs = 1
quiet_secs = 0

[ingest.roots]
docs = ["{}"]
"#,
        mydocs.display().to_string().replace('\\', "/")
    ))
    .unwrap();
    let h = lingtai_server::ingest_sched::spawn_ingest_scheduler(st.clone(), &cfg);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    h.abort();

    let rows = st
        .lt
        .store
        .recent_session_transcripts("default", 10)
        .await
        .unwrap();
    assert!(
        rows.iter()
            .any(|r| r.session_id == "mydocs/b-w001" && r.agent == "docs"),
        "生产挂点透传 [ingest.roots]：docs 段应经 spawn_ingest_scheduler 入库（回退 HashMap::new() 即红）——实际 {:?}",
        rows.iter()
            .map(|r| r.session_id.clone())
            .collect::<Vec<_>>()
    );
}

// ---- M93 T10：docs 摄取孤儿清理（R-M93-5，M87-b 跟进）----

/// 行级取回助手：`list_transcripts(include_purged)` 定位（M83 R-M83-7
/// 治理面——tombstone 行默认缺席）+ `get_transcript` 下钻拿全文与
/// purged_at。
async fn transcript_row(st: &AppState, session_id: &str) -> lingtai_types::model::TranscriptRecord {
    use lingtai_store::backend::TranscriptFilter;
    let f = TranscriptFilter {
        session_id: Some(session_id.into()),
        include_purged: true,
        ..Default::default()
    };
    let listed = st.lt.store.list_transcripts(&f, 10, 0).await.unwrap();
    let id = listed
        .iter()
        .find(|t| t.session_id == session_id)
        .unwrap_or_else(|| panic!("段 {session_id} 的 transcripts 行应在场（include_purged）"))
        .id
        .clone();
    st.lt.store.get_transcript(&id).await.unwrap().unwrap()
}

/// 水位键助手：`ingest:docs:<abs>`。
fn docs_wm_key(p: &std::path::Path) -> String {
    format!("ingest:docs:{}", p.display())
}

/// （M93 T10，R-M93-5）docs 源文件孤儿清理全链：两文件摄取 → 删 a →
/// 轮 2 清理（a 行 tombstone 化〔content 清空、purged_at 落时刻、行与
/// id 留驻〕+ 水位键抹除；b 行与水位照常；派生记忆不动）→ 放回 a
/// （mtime 更新）→ 轮 3 重新摄取且 purged_at 清除（DELETE+INSERT 新行，
/// 双现场核 ②）。
#[tokio::test]
async fn ingest_sched_tombstones_removed_source_files() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let outer = tempfile::tempdir().unwrap();
    let mydocs = outer.path().join("mydocs");
    std::fs::create_dir_all(&mydocs).unwrap();
    let a = mydocs.join("a.md");
    let b = mydocs.join("b.md");
    std::fs::write(&a, "# 甲\n文档甲正文").unwrap();
    std::fs::write(&b, "# 乙\n文档乙正文").unwrap();
    age_file(&a);
    age_file(&b);

    let mut roots = HashMap::new();
    roots.insert("docs".to_string(), vec![mydocs.clone()]);
    let agents = vec!["docs".to_string()];
    let quiet = Duration::from_secs(0);

    // 轮 1：两文件摄取（水位值 v2 携会话清单）
    lingtai_server::ingest_sched::tick_once(&st, &agents, &roots, quiet)
        .await
        .unwrap();
    let ra = transcript_row(&st, "mydocs/a-w001").await;
    let rb = transcript_row(&st, "mydocs/b-w001").await;
    assert_eq!(ra.content, "[U] # 甲\n文档甲正文");
    assert_eq!(rb.content, "[U] # 乙\n文档乙正文");
    assert!(ra.purged_at.is_none() && rb.purged_at.is_none());
    assert!(
        st.lt
            .store
            .get_dream_state(&docs_wm_key(&a))
            .await
            .unwrap()
            .is_some()
            && st
                .lt
                .store
                .get_dream_state(&docs_wm_key(&b))
                .await
                .unwrap()
                .is_some(),
        "两文件水位键已写"
    );

    // 派生记忆宿主：active 记忆经 `lt:t:` 行 id 指针引用 a 行——R-M93-5
    //「派生记忆不动」的行为锚
    let mem_src = lingtai_types::model::NewMemory {
        title: Some("甲文档派生".into()),
        body: "从文档甲提炼的语义".into(),
        status: lingtai_types::model::MemoryStatus::Active,
        sources: vec![format!("lt:t:{}:{}:{}", ra.machine, "20261130", ra.id)],
        ..Default::default()
    };
    let mem = st.lt.store.add_memory(&mem_src).await.unwrap();
    assert_eq!(mem.status, lingtai_types::model::MemoryStatus::Active);

    // 删 a → 轮 2：孤儿清理
    std::fs::remove_file(&a).unwrap();
    lingtai_server::ingest_sched::tick_once(&st, &agents, &roots, quiet)
        .await
        .unwrap();
    let ra2 = transcript_row(&st, "mydocs/a-w001").await;
    assert_eq!(
        ra2.content, "",
        "a 源文件消失：content 清空（M83 tombstone 语义）"
    );
    assert!(ra2.purged_at.is_some(), "a 行 purged_at 落时刻");
    assert_eq!(ra2.id, ra.id, "行与 id 留驻（tombstone 非 DELETE）");
    assert_eq!(ra2.owner, "default", "元数据留驻（owner 口径同摄取）");
    assert!(
        st.lt
            .store
            .get_dream_state(&docs_wm_key(&a))
            .await
            .unwrap()
            .is_none(),
        "a 水位键已抹除"
    );
    // b 照常：行、水位都不动
    let rb2 = transcript_row(&st, "mydocs/b-w001").await;
    assert_eq!(rb2.content, "[U] # 乙\n文档乙正文", "b 原文保留");
    assert!(rb2.purged_at.is_none(), "b 不被清理");
    assert!(
        st.lt
            .store
            .get_dream_state(&docs_wm_key(&b))
            .await
            .unwrap()
            .is_some(),
        "b 水位不动"
    );
    // 派生记忆不动：仍 active、body 不变（R-M93-5）
    let m2 = st.lt.store.get_memory(&mem.id).await.unwrap().unwrap();
    assert_eq!(m2.status, lingtai_types::model::MemoryStatus::Active);
    assert_eq!(m2.body, "从文档甲提炼的语义");

    // 放回 a（mtime = 现在，较摄取时更新）→ 轮 3：重新摄取 + purged_at
    // 清除（双现场核 ②：DELETE+INSERT 新行恒 purged_at NULL）
    std::fs::write(&a, "# 甲\n文档甲正文").unwrap();
    lingtai_server::ingest_sched::tick_once(&st, &agents, &roots, quiet)
        .await
        .unwrap();
    let ra3 = transcript_row(&st, "mydocs/a-w001").await;
    assert!(ra3.purged_at.is_none(), "放回重摄取清 purged_at（恢复面）");
    assert_eq!(ra3.content, "[U] # 甲\n文档甲正文", "原文恢复");
    assert_ne!(ra3.id, ra.id, "重摄取 = 新行（每次新 ULID）");
    assert!(
        st.lt
            .store
            .get_dream_state(&docs_wm_key(&a))
            .await
            .unwrap()
            .is_some(),
        "水位键重建"
    );
    // 恢复不触发 Rewrite 软失效：classify("", content) = Growth（空串是
    // 任意串前缀）——invalidate_on_rewrite 缺省 true 下派生记忆仍 active
    let m3 = st.lt.store.get_memory(&mem.id).await.unwrap().unwrap();
    assert_eq!(
        m3.status,
        lingtai_types::model::MemoryStatus::Active,
        "恢复是 Growth 非 Rewrite：不软失效派生记忆"
    );
}

/// （快修 Important-1）root 本轮不可达（挂载抖动/网络盘/整删同形——
/// `!root.is_dir()`）→ 该域**不清理**：transcripts 不被 tombstone、行 id
/// 不翻新、水位保留（宁多留勿误清：walk 对缺失目录宽容返回 Ok(空)，
/// 若照常入域会被判全域消失，全部行 id 翻新致既存 `lt:t:` 指针集体
/// 悬空）。可达恢复后文件在场则照常稳态；root 在场而文件真删则清理
/// 照常发生（门只挡不可达，不挡真删）。
#[tokio::test]
async fn unreachable_root_skips_cleanup_for_that_domain() {
    let data = tempfile::tempdir().unwrap();
    let st = test_state(data.path());
    let outer = tempfile::tempdir().unwrap();
    let mydocs = outer.path().join("mydocs");
    std::fs::create_dir_all(&mydocs).unwrap();
    let a = mydocs.join("a.md");
    std::fs::write(&a, "# 甲\n文档甲正文").unwrap();
    age_file(&a);

    let mut roots = HashMap::new();
    roots.insert("docs".to_string(), vec![mydocs.clone()]);
    let agents = vec!["docs".to_string()];
    let quiet = Duration::from_secs(0);

    // 轮 1：摄取（水位 v2）
    lingtai_server::ingest_sched::tick_once(&st, &agents, &roots, quiet)
        .await
        .unwrap();
    let ra = transcript_row(&st, "mydocs/a-w001").await;
    assert!(ra.purged_at.is_none(), "前置：活行");

    // root 不可达（临时改名）→ 轮 2：该域跳过清理
    std::fs::rename(&mydocs, outer.path().join("mydocs-away")).unwrap();
    lingtai_server::ingest_sched::tick_once(&st, &agents, &roots, quiet)
        .await
        .unwrap();
    let ra2 = transcript_row(&st, "mydocs/a-w001").await;
    assert!(ra2.purged_at.is_none(), "root 不可达：行不被 tombstone");
    assert_eq!(ra2.content, "[U] # 甲\n文档甲正文", "原文保留");
    assert_eq!(ra2.id, ra.id, "行 id 不翻新（不重摄取不 tombstone）");
    assert!(
        st.lt
            .store
            .get_dream_state(&docs_wm_key(&a))
            .await
            .unwrap()
            .is_some(),
        "root 不可达：水位保留"
    );

    // 可达恢复（文件随目录回来）→ 轮 3：settled 稳态，行原样
    std::fs::rename(outer.path().join("mydocs-away"), &mydocs).unwrap();
    lingtai_server::ingest_sched::tick_once(&st, &agents, &roots, quiet)
        .await
        .unwrap();
    let ra3 = transcript_row(&st, "mydocs/a-w001").await;
    assert!(ra3.purged_at.is_none() && ra3.id == ra.id, "恢复后稳态原样");

    // root 在场而文件真删 → 轮 4：清理照常（门只挡不可达不挡真删）
    std::fs::remove_file(&a).unwrap();
    lingtai_server::ingest_sched::tick_once(&st, &agents, &roots, quiet)
        .await
        .unwrap();
    let ra4 = transcript_row(&st, "mydocs/a-w001").await;
    assert!(ra4.purged_at.is_some(), "root 在场文件真删：tombstone 照常");
    assert_eq!(ra4.content, "", "content 清空");
    assert!(
        st.lt
            .store
            .get_dream_state(&docs_wm_key(&a))
            .await
            .unwrap()
            .is_none(),
        "水位抹除照常"
    );
}
