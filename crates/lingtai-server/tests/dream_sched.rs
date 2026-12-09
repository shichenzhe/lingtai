//! dream 调度器与 `[dream]` 配置测试（M2-4）：schedule_secs=1 + 假 chat
//! → tick 后 dream_state 水位落库；无 llm.chat → 单次跳过、不写水位。

use std::sync::Arc;
use std::time::{Duration, Instant};

use lingtai_llm::ChatCfg;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::AppState;
use lingtai_server::ServeConfig;
use lingtai_server::dream_sched::spawn_dream_scheduler;
use lingtai_types::model::NewTranscript;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn test_state(dir: &std::path::Path) -> AppState {
    test_state_with_dims(dir, lingtai_store::sqlite::DEFAULT_DIMS)
}

/// dims 参数化（升级级用例挂 2 维向量，走余弦聚类路径，R-M3-6：vec0 表
/// 维度 open 时固定）。
fn test_state_with_dims(dir: &std::path::Path, dims: usize) -> AppState {
    let lt = Arc::new(Lingtai::open_with_dims(dir, dims).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

async fn upsert_transcript(lt: &Lingtai) -> String {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: "会话流水演示".into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record
        .id
}

#[test]
fn dream_config_defaults_and_parse() {
    // 无 [dream] 段 → 默认 3600 / "default" / 20 / 2000 / 1000 / 90 / 180
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert_eq!(cfg.dream.schedule_secs, 3600);
    assert_eq!(cfg.dream.default_user, "default");
    assert_eq!(cfg.dream.audit_sample, 20);
    assert_eq!(cfg.dream.upgrade_scan, 2000);
    assert_eq!(cfg.dream.merge_scan, 1000);
    assert_eq!(cfg.dream.decay_soft_days, 90);
    assert_eq!(cfg.dream.decay_hard_days, 180);
    assert!(cfg.dream.profile, "画像级缺省开（M12）");
    assert!(cfg.dream.redact);

    // 部分键：缺省项取默认
    let cfg: ServeConfig =
        toml::from_str("[dream]\nschedule_secs = 5\ndefault_user = \"hjx\"\n").unwrap();
    assert_eq!(cfg.dream.schedule_secs, 5);
    assert_eq!(cfg.dream.default_user, "hjx");
    assert_eq!(cfg.dream.audit_sample, 20);
    assert_eq!(cfg.dream.upgrade_scan, 2000);
    assert_eq!(cfg.dream.merge_scan, 1000);
    assert_eq!(cfg.dream.decay_soft_days, 90);
    assert_eq!(cfg.dream.decay_hard_days, 180);
    assert!(cfg.dream.profile);

    // 升级级键（M5-T2）
    let cfg: ServeConfig = toml::from_str("[dream]\nupgrade_scan = 100\n").unwrap();
    assert_eq!(cfg.dream.upgrade_scan, 100);

    // 归并级键（M5-T3）
    let cfg: ServeConfig = toml::from_str("[dream]\nmerge_scan = 7\n").unwrap();
    assert_eq!(cfg.dream.merge_scan, 7);

    // 衰减级键（M7）：单键 0 = 关该级；两参全 0 = 整级关闭
    let cfg: ServeConfig = toml::from_str("[dream]\ndecay_soft_days = 30\n").unwrap();
    assert_eq!(cfg.dream.decay_soft_days, 30);
    assert_eq!(cfg.dream.decay_hard_days, 180);
    let cfg: ServeConfig =
        toml::from_str("[dream]\ndecay_soft_days = 0\ndecay_hard_days = 0\n").unwrap();
    assert_eq!(
        (cfg.dream.decay_soft_days, cfg.dream.decay_hard_days),
        (0, 0)
    );

    // 画像级开关（M12-TB）：profile = false 关第六级
    let cfg: ServeConfig = toml::from_str("[dream]\nprofile = false\n").unwrap();
    assert!(!cfg.dream.profile);

    // 链接级参数（M21，第七位）：整段缺省 = 照跑缺省参数 8/0.35；
    // [dream.link] 两键可独立覆盖
    let cfg: ServeConfig = toml::from_str("[dream]\nprofile = false\n").unwrap();
    assert_eq!((cfg.dream.link.top_n, cfg.dream.link.sim_floor), (8, 0.35));
    let cfg: ServeConfig = toml::from_str("[dream.link]\ntop_n = 5\nsim_floor = 0.6\n").unwrap();
    assert_eq!((cfg.dream.link.top_n, cfg.dream.link.sim_floor), (5, 0.6));
    let cfg: ServeConfig = toml::from_str("[dream.link]\ntop_n = 0\n").unwrap();
    assert_eq!(
        cfg.dream.link.top_n, 0,
        "0 = 关闭链接级（缺省 sim_floor 不变）"
    );
    assert_eq!(cfg.dream.link.sim_floor, 0.35);

    // M35 终审 F-1：schedule_secs = 0 = 关闭调度——配置层原样解析
    //（不在此钳制，由调度器识别）
    let cfg: ServeConfig = toml::from_str("[dream]\nschedule_secs = 0\n").unwrap();
    assert_eq!(cfg.dream.schedule_secs, 0);

    // M91（R-M91-13 配套）：encode_prompt 覆盖——缺省 None（生产常量
    // 零漂移）；配置值原样解析（trim/空白回落是 encode_pass 选择点语义）
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert!(cfg.dream.encode_prompt.is_none(), "缺省 None 零漂移");
    let cfg: ServeConfig =
        toml::from_str("[dream]\nencode_prompt = \"你是个人事实提炼器。\"\n").unwrap();
    assert_eq!(
        cfg.dream.encode_prompt.as_deref(),
        Some("你是个人事实提炼器。")
    );
    // 部分键场景：配 encode_prompt 不影响其他缺省
    assert_eq!(cfg.dream.schedule_secs, 3600);
}

#[tokio::test]
async fn dream_scheduler_tick_writes_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let t_id = upsert_transcript(&state.lt).await;

    // 假 chat：LLM 说“没有值得记的” → 本轮 0 条记忆但水位应推进
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "[]"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if state
            .lt
            .store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_some()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "10s 内 dream_state 应被写入（tick=1s）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        state
            .lt
            .store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .as_deref(),
        Some(t_id.as_str()),
        "水位应推进到唯一 transcript 的 id"
    );
    task.abort();
}

#[tokio::test]
async fn dream_scheduler_without_chat_skips_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let _ = upsert_transcript(&state.lt).await; // 有待编码内容，但无 chat → 必须安静跳过

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1; // 无 chat：调度器单次 warn 后不再进入循环（不刷屏）
    let task = spawn_dream_scheduler(state.clone(), &cfg);

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        state
            .lt
            .store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_none(),
        "无 llm.chat 时不得写 dream_state"
    );
    task.abort();
}

#[tokio::test]
async fn dream_scheduler_runs_audit_after_encode_same_tick() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let t_id = upsert_transcript(&state.lt).await; // 编码级有活干（LLM 回 verdict JSON → parse_fail，不产新记忆）

    // 一条 active episodic，sources 指向该 transcript → 纠错级样本
    let m = state
        .lt
        .add(lingtai_types::model::NewMemory {
            type_: lingtai_types::model::MemoryType::Episodic,
            scope: "personal:default".into(),
            title: Some("选型".into()),
            body: "统一用 pnpm 管理依赖。".into(),
            confidence: 0.8,
            status: lingtai_types::model::MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac-1:2026-11-15:{t_id}")],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();

    // 同一 mock 服务：encode 收到 verdict JSON → parse_fail（水位照推）；
    // audit 收到 contradictory（无 correction）→ M30 三分支仲裁（spec §B2）
    // 分支②作废旧条（证明 encode 后同轮跑了 audit）——不产新条
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant",
                "content": "{\"verdict\":\"contradictory\",\"reason\":\"流水显示用 npm\"}"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    cfg.dream.audit_sample = 5;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = state
            .lt
            .store
            .get_memory(&m.id)
            .await
            .unwrap()
            .unwrap()
            .status;
        if status == lingtai_types::model::MemoryStatus::Archived {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "10s 内纠错级应作废矛盾记忆（M30 分支② archived，encode 后同轮执行 audit）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // M30 分支②：无 correction 不产新条——全库仍只此一条
    let all = state
        .lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(all.len(), 1, "无 correction 的仲裁不产新条");
    // dream.audit 事件随轮落库（状态翻转与事件落库之间有毫秒级间隙：轮询等待）
    let ev_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let landed = state
            .lt
            .store
            .list_recent_events(10)
            .await
            .unwrap()
            .iter()
            .any(|(_, kind, actor, _)| {
                kind == lingtai_dream::EVENT_DREAM_AUDIT && actor == "dream"
            });
        if landed {
            break;
        }
        assert!(
            Instant::now() < ev_deadline,
            "10s 内调度轮应落 dream.audit 事件"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    task.abort();
}

/// M5-T2（M30 修订）：调度器同轮跑升级级——audit 后 upgrade_scan 窗口
/// 聚类（2 维向量余弦路径），跨 session 相似簇 → LLM upgrade=true →
/// M30: 政策——upgrade 自动生效（spec §B1，推翻 M5「升级永不自动生效」）：
/// semantic 提议直接 active + 同轮对账归档簇原件，dream.upgrade 事件
/// 随轮落。
#[tokio::test]
async fn dream_scheduler_runs_upgrade_and_reconciles_after_audit() {
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    let dir = tempfile::tempdir().unwrap();
    let state = test_state_with_dims(dir.path(), 2);
    let lt = &state.lt;

    // 两个不同 session 的 transcript（upsert 按 (machine, session) 去重）
    let mut t_ids = Vec::new();
    for (session, content) in [("s-1", "会话一"), ("s-2", "会话二")] {
        t_ids.push(
            lt.store
                .upsert_transcript_tristate_timed(
                    &NewTranscript {
                        owner: "default".into(),
                        machine: "mac-1".into(),
                        project: "lingtai".into(),
                        session_id: session.into(),
                        agent: "claude-code".into(),
                        content: content.into(),
                        untrusted: false,
                    },
                    None,
                )
                .await
                .unwrap()
                .record
                .id,
        );
    }
    // 跨场景相似对（近向量）+ 无关第三条（远向量，独簇不升格）
    let mut mems = Vec::new();
    for (i, (ti, body)) in t_ids
        .iter()
        .zip([
            "数据库连接池耗尽用 pgbouncer 缓解的记录甲",
            "数据库连接耗尽部署 pgbouncer 缓解的记录乙",
        ])
        .enumerate()
    {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:default".into(),
                title: Some("连接池治理".into()),
                body: body.into(),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![format!("lt:t:mac-1:2026-11-16:{ti}")],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
            })
            .await
            .unwrap();
        let vec = if i == 0 { [0.99, 0.1] } else { [0.98, 0.12] };
        lt.store.upsert_vector(&m.id, 2, &vec).await.unwrap();
        mems.push(m);
    }
    let unrelated = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:default".into(),
            title: Some("前端构建".into()),
            body: "前端构建改用 vite 冷启动明显变快的单次记录。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac-1:2026-11-16:{}", t_ids[0])],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();
    lt.store
        .upsert_vector(&unrelated.id, 2, &[0.1, 0.99])
        .await
        .unwrap();

    // 假 chat：encode 消费 transcripts 会先撞上非数组回执（parse_fail、
    // 水位照推，无新记忆）；audit 关闭（sample=0）；upgrade 收到
    // upgrade=true → M30 自动批准提议（active）
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant",
                "content": "{\"upgrade\":true,\"title\":\"连接池规则\",\"body\":\"数据库连接耗尽时部署 pgbouncer 连接池中间件缓解。\",\"tags\":[\"运维\"]}"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    cfg.dream.audit_sample = 0;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let actives = lt
            .store
            .list_memories(
                Some(std::slice::from_ref(&MemoryType::Semantic)),
                Some(&MemoryStatus::Active),
                None,
                None,
                None,
                10,
                0,
            )
            .await
            .unwrap();
        if let Some(sem) = actives.first() {
            assert_eq!(sem.confidence, 0.6);
            let mut sources = sem.sources.clone();
            sources.sort();
            let mut expect = vec![
                format!("lt:e:{}", mems[0].id),
                format!("lt:e:{}", mems[1].id),
            ];
            expect.sort();
            assert_eq!(sources, expect, "提议 sources = 全部成员 lt:e: 指针");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "10s 内升级级应自动批准产出 active semantic 提议（M30）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // M30：同轮对账归档簇原件（提议 add 与归档间有毫秒级间隙：轮询等待）
    let arch_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut all_archived = true;
        for m in &mems {
            if lt.store.get_memory(&m.id).await.unwrap().unwrap().status != MemoryStatus::Archived {
                all_archived = false;
                break;
            }
        }
        if all_archived {
            break;
        }
        assert!(
            Instant::now() < arch_deadline,
            "10s 内同轮对账应归档两簇原件（M30）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // 无关第三条不在簇内，保持 active
    assert_eq!(
        lt.store
            .get_memory(&unrelated.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active
    );
    // dream.upgrade 事件随轮落库（提议与事件落库之间有毫秒级间隙：轮询等待）
    let ev_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let landed =
            lt.store
                .list_recent_events(10)
                .await
                .unwrap()
                .iter()
                .any(|(_, kind, actor, _)| {
                    kind == lingtai_dream::EVENT_DREAM_UPGRADE && actor == "dream"
                });
        if landed {
            break;
        }
        assert!(
            Instant::now() < ev_deadline,
            "10s 内调度轮应落 dream.upgrade 事件"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    task.abort();
}

/// M5-T3：调度器同轮跑归并级——upgrade 后 merge_scan 窗口取近邻对
/// （2 维向量 knn 路径），LLM equivalent=true → M30（spec §B1）等价即并
/// 自动执行：早入者归档（reason `merge: superseded by <晚者id>`），
/// 后入者保持 active，dream.merge 事件随轮落。记忆无 `lt:t:` 指针 →
/// 升级级视其不合格（不产提议），归并级不受影响。
#[tokio::test]
async fn dream_scheduler_runs_merge_after_upgrade() {
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    let dir = tempfile::tempdir().unwrap();
    let state = test_state_with_dims(dir.path(), 2);
    let lt = &state.lt;

    // 同 scope 同 type 的近向量相似对（无 lt:t: 指针：升级级不参与，
    // 归并级照常）；2ms 间隔保证 created_at/ULID 严格递增
    let mut mems = Vec::new();
    for (i, body) in [
        "数据库连接池耗尽用 pgbouncer 缓解的记录甲",
        "数据库连接耗尽部署 pgbouncer 缓解的记录乙",
    ]
    .iter()
    .enumerate()
    {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:default".into(),
                title: Some("连接池治理".into()),
                body: (*body).into(),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec!["lt:file:notes/x.md".into()],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
            })
            .await
            .unwrap();
        let vec = if i == 0 { [0.99, 0.1] } else { [0.98, 0.12] };
        lt.store.upsert_vector(&m.id, 2, &vec).await.unwrap();
        mems.push(m);
    }

    // 假 chat：无 transcripts（encode 空转）、audit 关闭（sample=0）、
    // upgrade 窗口内成员无 lt:t: 指针（不触 LLM）；merge 收到
    // equivalent=true → M30: 政策——merge 等价即并（spec §B1），早入者
    // 自动归档
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant",
                "content": "{\"equivalent\":true,\"reason\":\"两条陈述的是同一条经验\"}"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    cfg.dream.audit_sample = 0;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = lt
            .store
            .get_memory(&mems[0].id)
            .await
            .unwrap()
            .unwrap()
            .status;
        if status == MemoryStatus::Archived {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "10s 内归并级应把早入者自动归档（M30：upgrade 后同轮执行 merge，等价即并）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // 后入者保持 active（M30：等价对的保留侧不动）
    assert_eq!(
        lt.store
            .get_memory(&mems[1].id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active
    );
    // dream.merge 事件随轮落库（置位与事件落库之间有毫秒级间隙：轮询等待）
    let ev_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let landed =
            lt.store
                .list_recent_events(10)
                .await
                .unwrap()
                .iter()
                .any(|(_, kind, actor, _)| {
                    kind == lingtai_dream::EVENT_DREAM_MERGE && actor == "dream"
                });
        if landed {
            break;
        }
        assert!(
            Instant::now() < ev_deadline,
            "10s 内调度轮应落 dream.merge 事件"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    task.abort();
}

/// M7：衰减级无 LLM 依赖——未配置 llm.chat 时调度器不再整体退出，衰减级
/// 照常逐轮执行（软降 confidence），LLM 五级保持跳过（无水位写入）。
#[tokio::test]
async fn dream_scheduler_runs_decay_without_chat() {
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = &state.lt;

    // 一条超龄未访问的 active episodic（独立连接回拨 created_at 100 天前）
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:default".into(),
            title: Some("无 chat 衰减".into()),
            body: "未配置 llm.chat 也要衰减的正文。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();
    {
        let ts = (chrono::Utc::now() - chrono::TimeDelta::days(100))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        conn.execute(
            "UPDATE memories SET created_at = ?1, last_accessed_at = NULL WHERE id = ?2",
            rusqlite::params![ts, m.id],
        )
        .unwrap();
    }

    // 无 llm.chat + 缺省 decay（90/180）→ 衰减级照跑
    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    let task = spawn_dream_scheduler(state.clone(), &cfg);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let conf = lt
            .store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .into_iter()
            .find(|x| x.id == m.id)
            .unwrap()
            .confidence;
        if conf < 0.5 {
            break; // 0.5 → 0.45：衰减级已在本轮跑过
        }
        assert!(
            Instant::now() < deadline,
            "10s 内无 chat 配置下衰减级应软降 confidence（当前 {conf}）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // LLM 五级仍跳过：无水位写入（有 transcript 也不编码）
    let _ = upsert_transcript(lt).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        lt.store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_none(),
        "无 llm.chat 时 LLM 五级必须保持跳过"
    );
    task.abort();
}

/// M12-TB：调度器同轮跑画像级（第六级，merge 后）——聚合 personal:default
/// 的 user/feedback active 记忆 → LLM 归纳 → active user 型画像
/// （M30 自动批准；source=lt:profile:default）落库，dream.profile 事件
/// 随轮落。造数只有 user/feedback 各一条（不同 type 不同组）：encode 无
/// transcripts、audit 无 episodic 样本、upgrade 窗口无 episodic、merge
/// 组内单成员——唯一触 LLM 的就是画像级。
#[tokio::test]
async fn dream_scheduler_runs_profile_after_merge() {
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = &state.lt;
    for (t, body) in [
        (MemoryType::User, "用户偏好：回复一律用中文。"),
        (MemoryType::Feedback, "反馈：迁移步骤要给完整命令。"),
    ] {
        lt.add(NewMemory {
            type_: t,
            scope: "personal:default".into(),
            title: None,
            body: body.into(),
            confidence: 0.7,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant",
                "content": "{\"profile\":\"偏好中文回复与完整迁移步骤。\",\"tags\":[\"偏好\"]}"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rows = lt
            .store
            .list_memories(
                Some(std::slice::from_ref(&MemoryType::User)),
                // M30: 政策——profile 自动批准（spec §B1，推翻 R-M12-3）
                Some(&MemoryStatus::Active),
                None,
                None,
                None,
                10,
                0,
            )
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| s == "lt:profile:default"))
            .collect::<Vec<_>>();
        if let Some(p) = rows.first() {
            assert_eq!(p.scope, "personal:default");
            assert_eq!(p.body, "偏好中文回复与完整迁移步骤。");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "10s 内画像级应产出 active user 型画像（M30 自动批准）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // dream.profile 事件随轮落库（画像与事件落库之间有毫秒级间隙：轮询等待）
    let ev_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let landed =
            lt.store
                .list_recent_events(10)
                .await
                .unwrap()
                .iter()
                .any(|(_, kind, actor, _)| {
                    kind == lingtai_dream::EVENT_DREAM_PROFILE && actor == "dream"
                });
        if landed {
            break;
        }
        assert!(
            Instant::now() < ev_deadline,
            "10s 内调度轮应落 dream.profile 事件"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    task.abort();
}

/// M12-TB：[dream] profile = false 跳过画像级——有合格素材也不归纳、
/// 不触 LLM、不落 dream.profile 事件。
#[tokio::test]
async fn dream_scheduler_profile_off_skips() {
    use lingtai_types::model::{MemoryStatus, MemoryType};

    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = &state.lt;
    lt.add(lingtai_types::model::NewMemory {
        type_: MemoryType::User,
        scope: "personal:default".into(),
        title: None,
        body: "用户偏好：回复一律用中文。".into(),
        confidence: 0.7,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
    })
    .await
    .unwrap();

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "{}"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    cfg.dream.profile = false;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    tokio::time::sleep(Duration::from_millis(2500)).await; // ≥2 轮调度
    let profile_rows = lt
        .store
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::User)),
            None,
            None,
            None,
            None,
            100,
            0,
        )
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.sources.iter().any(|s| s.starts_with("lt:profile:")))
        .count();
    assert_eq!(profile_rows, 0, "profile=off 不得产出画像");
    let profile_events = lt
        .store
        .list_recent_events(50)
        .await
        .unwrap()
        .iter()
        .filter(|(_, kind, _, _)| kind == lingtai_dream::EVENT_DREAM_PROFILE)
        .count();
    assert_eq!(profile_events, 0, "profile=off 不得落 dream.profile 事件");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "profile=off 且其余五级无事可做：整轮零 LLM 调用"
    );
    task.abort();
}

/// M35 终审 F-1：`schedule_secs = 0` = 显式关闭调度——不得进入调度循环
/// （此前 `.max(1)` 把 0 钳成 1 秒一 tick，「关 dream」的控制意图静默
/// 失败，评测冻结库即踩此坑）。造齐全触发素材（待编码 transcript +
/// 合法 chat + 超龄记忆）：2.5s 观察窗（> 2 个旧钳制 tick）内零 LLM
/// 调用、零水位、零 dream 事件、confidence 不动。缺省/正数路径不回归由
/// 既有 tick 测试锁（`dream_scheduler_tick_writes_watermark` 等）。
#[tokio::test]
async fn dream_scheduler_zero_secs_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = &state.lt;
    let _ = upsert_transcript(lt).await; // 有待编码内容 + 合法 chat：旧行为必触 LLM

    // 一条超龄 active episodic（缺省 decay 90/180：衰减级若运行必软降）
    let m = lt
        .add(lingtai_types::model::NewMemory {
            type_: lingtai_types::model::MemoryType::Episodic,
            scope: "personal:default".into(),
            title: Some("关闭调度".into()),
            body: "调度关闭期间不得衰减的正文。".into(),
            confidence: 0.5,
            status: lingtai_types::model::MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();
    {
        let ts = (chrono::Utc::now() - chrono::TimeDelta::days(100))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        conn.execute(
            "UPDATE memories SET created_at = ?1, last_accessed_at = NULL WHERE id = ?2",
            rusqlite::params![ts, m.id],
        )
        .unwrap();
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "[]"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 0;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    tokio::time::sleep(Duration::from_millis(2500)).await;

    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "schedule_secs=0：零 LLM 调用（旧钳制行为 1s tick 必已触 encode）"
    );
    assert!(
        lt.store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_none(),
        "schedule_secs=0：不写编码水位"
    );
    assert_eq!(
        lt.store
            .get_memory(&m.id)
            .await
            .unwrap()
            .unwrap()
            .confidence,
        0.5,
        "schedule_secs=0：衰减级不得运行"
    );
    let dream_events = lt
        .store
        .list_recent_events(50)
        .await
        .unwrap()
        .iter()
        .filter(|(_, kind, _, _)| kind.starts_with("dream."))
        .count();
    assert_eq!(dream_events, 0, "schedule_secs=0：零 dream 事件");
    task.abort(); // 已完成的 trivial 任务：abort 是 no-op
}

// ---- M40：encode 轮 info 日志补 parse_retried（M38 T2 concern 收口） ----

/// 捕获 tracing 输出的共享缓冲（MakeWriter；tests/serve.rs 同款先例）。
#[derive(Clone)]
struct SharedBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for SharedBuf {
    type Writer = SharedBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

fn buf_string(buf: &SharedBuf) -> String {
    String::from_utf8(buf.0.lock().unwrap().clone()).unwrap()
}

/// M40 ④：encode 轮 info 日志行含 `parse_retried` 字段（M38 单次重试的
/// 调度层观测——dream.encode 事件 payload M38 已带，本测锁日志行）。
/// 捕获形态 = serve.rs `capture_llm_log` 先例（SharedBuf MakeWriter），
/// 但装成**进程级默认 subscriber**（`set_global_default`）：调度器经
/// `tokio::spawn` 跑在 runtime 任务里，线程局部 `with_default` 对
/// spawn 任务不可靠（全套件并行下实测丢行）；全局 dispatcher 与线程
/// 无关，spawn 任务的日志必经捕获面。本二进制内仅此测试装 subscriber，
/// 其余测试不断言日志、不受影响。场景：坏输出（`[`）→ 首次 parse 失败
/// 触发单次重试、重试仍坏 → parse_retried=1 + skipped_parse_fail=1、
/// 水位照推（transcripts_scanned=1 > 0 → info 行必出）。行级联合签名
/// （消息 + parse_retried=1 + scanned=1 + parse_fail=1）锚定本行；
/// 姊妹测试（verdict JSON 同走 parse-fail 重试路）若先落同签名行，
/// 断言仍验的是同一条生产日志行形状——本测自挂坏输出 mock 保证本行
/// 亦在场。
#[tokio::test]
async fn dream_scheduler_encode_log_carries_parse_retried() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let _ = upsert_transcript(&state.lt).await;

    // 恒坏输出（非数组）→ parse_retried=1（重试一次）、终局 parse_fail、
    // 水位推进——编码轮有事干（scanned=1 > 0 → info 出日志）
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "["}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    // 只开编码级（audit/upgrade/merge/decay/profile 全关——本测只锁
    // encode 日志行，其余级每 tick 的空扫描只添并行负载）
    cfg.dream.audit_sample = 0;
    cfg.dream.upgrade_scan = 0;
    cfg.dream.merge_scan = 0;
    cfg.dream.decay_soft_days = 0;
    cfg.dream.decay_hard_days = 0;
    cfg.dream.profile = false;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });

    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(sub).expect("本二进制仅此测试装全局 subscriber");

    let task = spawn_dream_scheduler(state.clone(), &cfg);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let line_found = buf_string(&buf).lines().any(|l| {
            l.contains("dream encode pass done")
                && l.contains("parse_retried=1")
                && l.contains("transcripts_scanned=1")
                && l.contains("skipped_parse_fail=1")
        });
        if line_found {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "30s 内编码轮 info 日志（含 parse_retried）应出现：{}",
            buf_string(&buf)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    task.abort();
}

/// A4（M86 T5）：scheduler 轮生命周期——轮首 set run 上下文（轮内事件
/// 自动带 run_id）、轮尾 clear（tick 间隙无 run 语义；CLI 直跑路径
/// 缺省 None 同口径）。
#[tokio::test]
async fn dream_scheduler_round_sets_and_clears_run_context() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let _ = upsert_transcript(&state.lt).await;

    // 假 chat：LLM 说“没有值得记的”→ 本轮 0 记忆但水位推进 + 落
    // dream.encode 事件（窗非空即落）
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "[]"}}]
        })))
        .mount(&server)
        .await;

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    cfg.llm.chat = Some(ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
    });
    let task = spawn_dream_scheduler(state.clone(), &cfg);

    // 轮内观察：dream.encode 事件带非空 run_id
    let deadline = Instant::now() + Duration::from_secs(10);
    let run_id = loop {
        let evs = state
            .lt
            .store
            .list_events_by_kind(lingtai_dream::EVENT_DREAM_ENCODE, 1)
            .await
            .unwrap();
        if let Some(e) = evs.first() {
            let rid = e.payload["run_id"].as_str().unwrap_or_default().to_string();
            assert!(!rid.is_empty(), "轮内事件必须带 run_id：{}", e.payload);
            break rid;
        }
        assert!(
            Instant::now() < deadline,
            "10s 内 dream.encode 事件应出现（tick=1s）"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(run_id.len(), 26, "run_id 为小写 ULID（26 字符）：{run_id}");

    // 轮尾观察：run 上下文被 clear（tick=1s，轮间隙远长于轮本体；
    // 采样命中间隙即证明 clear 生效）
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if state.lt.dream_run_context().is_none() {
            break;
        }
        assert!(Instant::now() < deadline, "10s 内 run 上下文应被轮尾 clear");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    task.abort();
}
