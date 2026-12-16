//! 交接单三件工具（handoff_list / handoff_get / handoff_accept）的双形态行为：
//! direct = 真实 Lingtai 门面往返；rest = wiremock 中继。direct 侧锁权限
//! 矩阵与幂等面（工具层有身份映射的单测在 src/handoffs.rs——此处 wire
//! 面与 backend 直调面均无身份注入点）；rest 侧锁三端点中继的 happy
//! path、accept 的幂等面（409 回查详情判别）与错误面（404/403/非 2xx/
//! 坏 JSON）；对真 serve 的往返在 lingtai-cli 的 cli_e2e（lingtai-mcp
//! 不依赖 lingtai-server）。池单（to_user 缺、to_team 定）的 gate 矩阵
//! 与认领幂等在两形态各有一例（spec §3.3/§3.5）。

use std::sync::Arc;

use lingtai_mcp::{DirectBackend, HandoffBrief, MemServer, MemoryBackend, RestBackend};
use lingtai_memory::Lingtai;
use lingtai_store::backend::Role;
use lingtai_types::model::{HandoffRecord, HandoffStatus, NewHandoff};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

type Client = rmcp::service::RunningService<rmcp::service::RoleClient, ()>;

/// 建一张 alice → to_user 的活跃单（同工作位校验：from/to 同人时 machine 须换新）。
async fn seed_note(lt: &Lingtai, to_user: &str) -> HandoffRecord {
    lt.store
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: Some("mac-a".into()),
            from_agent: Some("claude-code".into()),
            to_user: Some(to_user.into()),
            to_team: None,
            to_machine: Some("mac-b".into()),
            to_agent: None,
            note: serde_json::json!({
                "state": ["现状一。", "现状二。"], "decisions": "决策。",
                "next_steps": "下一步。", "pitfalls": "坑。"
            }),
            docs: serde_json::json!([{ "name": "runbook.md", "content": "正文。" }]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([{ "machine": "mac-a", "session_id": "s-1" }]),
            parent_handoff_id: None,
        })
        .await
        .unwrap()
}

/// 建一张 alice → 团队池的活跃单（to_user 缺、to_team 定——spec §3.1 池单形态）。
async fn seed_pool_note(lt: &Lingtai, team: &str) -> HandoffRecord {
    lt.store
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: Some("mac-a".into()),
            from_agent: None,
            to_user: None,
            to_team: Some(team.into()),
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({
                "state": "池单现状。", "decisions": "决策。",
                "next_steps": "下一步。", "pitfalls": "坑。"
            }),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .await
        .unwrap()
}

/// in-process 客户端 + 服务端（duplex 字节流与 stdio 同构）。
async fn start(lt: Arc<Lingtai>) -> Client {
    let ms = MemServer::new(
        Arc::new(DirectBackend::with_defaults(Arc::clone(&lt))),
        "personal:default",
    );
    let (srv_tx, cli_tx) = tokio::io::duplex(8192);
    tokio::spawn(async move {
        ms.serve(srv_tx).await?.waiting().await?;
        anyhow::Ok(())
    });
    ().serve(cli_tx).await.unwrap()
}

/// 调工具取首段文本（协议 Err → Err）。
async fn call(client: &Client, name: &str, args: serde_json::Value) -> anyhow::Result<String> {
    let got = client
        .call_tool(
            CallToolRequestParams::new(name.to_string())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    Ok(got
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default())
}

fn ids(briefs: &[HandoffBrief]) -> Vec<&str> {
    briefs.iter().map(|b| b.base.id.as_str()).collect()
}

/// direct 形态全链路：缺省收件箱列活跃单（瘦身条目）→ get 读全文 → accept
/// 落 accepted + `handoff.accepted` 事件 → 重复 accept 幂等且不再落事件 →
/// 他人收件单 accept 拒 → 未知 id get 为 null → 非法 direction 在工具层拦。
#[tokio::test]
async fn direct_handoff_list_get_accept_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 信任态身份恒 DEFAULT_OWNER（"default"，与配置 owner 无关）：收件人写 default
    let mine = seed_note(&lt, "default").await;
    let other = seed_note(&lt, "bob").await;
    let client = start(Arc::clone(&lt)).await;

    // 注册面与注解：三件在列；list/get 只读，accept 非只读、destructive（改写既有单据状态且 Agent 面无反向转移）、幂等
    let tools = client.list_tools(Default::default()).await.unwrap();
    let tool = |n: &str| tools.tools.iter().find(|t| t.name == n).unwrap().clone();
    let mut handoff_tools: Vec<String> = tools
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .filter(|n| n.starts_with("handoff_"))
        .collect();
    handoff_tools.sort();
    assert_eq!(
        handoff_tools,
        ["handoff_accept", "handoff_get", "handoff_list"]
    );
    let ann = |n: &str| tool(n).annotations.clone().expect("annotations 在场");
    assert_eq!(ann("handoff_list").read_only_hint, Some(true));
    assert_eq!(ann("handoff_get").read_only_hint, Some(true));
    assert_eq!(ann("handoff_accept").read_only_hint, Some(false));
    assert_eq!(ann("handoff_accept").destructive_hint, Some(true));
    assert_eq!(ann("handoff_accept").idempotent_hint, Some(true));
    for n in ["handoff_list", "handoff_get", "handoff_accept"] {
        assert_eq!(ann(n).open_world_hint, Some(false), "{n} 封闭世界");
    }

    let listed = call(&client, "handoff_list", serde_json::json!({}))
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let mut got_ids: Vec<&str> = v["handoffs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    got_ids.sort();
    let mut want = vec![mine.id.as_str(), other.id.as_str()];
    want.sort();
    assert_eq!(got_ids, want, "信任态 = 同超管全量（两单都在）");
    assert_eq!(v["handoffs"][0]["status"], "pending");
    assert_eq!(v["handoffs"][0]["docs_count"], 1);
    assert!(
        v["handoffs"][0].get("docs").is_none(),
        "瘦身条目不带 docs 全文"
    );

    let got = call(&client, "handoff_get", serde_json::json!({"id": mine.id}))
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&got).unwrap();
    assert_eq!(v["docs"][0]["content"], "正文。");
    assert_eq!(
        v["note"]["state"],
        serde_json::json!(["现状一。", "现状二。"]),
        "note 原样搬运（数组形态不改写）"
    );
    assert!(
        v.get("declined").is_none(),
        "declined 是 REST 回查键，不进 MCP 面"
    );

    let accepted = call(
        &client,
        "handoff_accept",
        serde_json::json!({"id": mine.id}),
    )
    .await
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&accepted).unwrap();
    assert_eq!(
        (v["status"].as_str(), v["already"].as_bool()),
        (Some("accepted"), Some(false))
    );
    assert_eq!(
        lt.store
            .get_handoff(&mine.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        HandoffStatus::Accepted
    );
    let events = lt
        .store
        .list_events_by_kind("handoff.accepted", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].actor, "human:anonymous",
        "信任态审计 actor 同 REST"
    );

    let again = call(
        &client,
        "handoff_accept",
        serde_json::json!({"id": mine.id}),
    )
    .await
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&again).unwrap();
    assert_eq!(v["already"], true, "重复 accept 幂等成功");
    assert_eq!(
        lt.store
            .list_events_by_kind("handoff.accepted", 10)
            .await
            .unwrap()
            .len(),
        1,
        "幂等重放不再落事件"
    );

    let err = call(
        &client,
        "handoff_accept",
        serde_json::json!({"id": other.id}),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("recipient-only"), "{err}");

    assert_eq!(
        call(&client, "handoff_get", serde_json::json!({"id": "01NOPE"}))
            .await
            .unwrap(),
        "null"
    );

    let err = call(
        &client,
        "handoff_list",
        serde_json::json!({"direction": "sideways"}),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("in | out | all"),
        "非法 direction 工具层拦：{err}"
    );

    client.cancel().await.unwrap();
}

/// direct 形态权限矩阵（backend 直调——wire 面无身份注入点）：可见性门
/// （from / to / 超管）+ 接手仅受赠人（超管也不例外）+ 列表按身份收窄 +
/// 终态不可接。
#[tokio::test]
async fn direct_handoff_permission_matrix() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let to_bob = seed_note(&lt, "bob").await;
    let to_default = seed_note(&lt, "default").await;
    let b = DirectBackend::with_defaults(Arc::clone(&lt));

    // bob（非超管）：收件箱只见自己的单，发件箱为空（单都是 alice 发的）
    assert_eq!(
        ids(&b.handoff_list("in", Some("bob"), false).await.unwrap()),
        vec![to_bob.id.as_str()]
    );
    assert!(
        b.handoff_list("out", Some("bob"), false)
            .await
            .unwrap()
            .is_empty()
    );

    // carol（非超管，单与她无关）：不可见——not found 语义，不泄漏在场性
    assert!(
        b.handoff_get(&to_bob.id, Some("carol"), false)
            .await
            .unwrap()
            .is_none()
    );
    let e = b
        .handoff_accept(&to_bob.id, Some("carol"), false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("not found"), "{e}");

    // alice（发起人，非超管）：可读不可接
    assert!(
        b.handoff_get(&to_bob.id, Some("alice"), false)
            .await
            .unwrap()
            .is_some()
    );
    let e = b
        .handoff_accept(&to_bob.id, Some("alice"), false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("recipient-only"), "{e}");

    // 超管：全量可见、全量列表，但接手仍仅受赠人
    assert!(
        b.handoff_get(&to_bob.id, Some("root"), true)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        b.handoff_list("in", Some("root"), true)
            .await
            .unwrap()
            .len(),
        2
    );
    let e = b
        .handoff_accept(&to_bob.id, Some("root"), true)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("recipient-only"), "{e}");

    // bob 接手：事件 actor 记会话身份（REST `human:<user>` 同规则）
    let out = b
        .handoff_accept(&to_bob.id, Some("bob"), false)
        .await
        .unwrap();
    assert_eq!((out.status.as_str(), out.already), ("accepted", false));
    let events = lt
        .store
        .list_events_by_kind("handoff.accepted", 10)
        .await
        .unwrap();
    assert_eq!(events[0].actor, "human:bob");

    // 终态不可接：把 default 的单走到 done，再 accept → 认领 CAS 拒（仅
    // pending 可认领——set_handoff_status 状态机文案随 claim_handoff 换文）
    lt.store
        .set_handoff_status(&to_default.id, HandoffStatus::Accepted, "t")
        .await
        .unwrap();
    lt.store
        .set_handoff_status(&to_default.id, HandoffStatus::Done, "t")
        .await
        .unwrap();
    let e = b
        .handoff_accept(&to_default.id, Some("default"), false)
        .await
        .unwrap_err();
    let msg = format!("{e:#}");
    assert!(
        msg.contains("非 pending") && msg.contains("认领被拒"),
        "终态不可接须是认领 CAS 拒：{msg}"
    );
}

/// 信任态「我」与 REST 无鉴权分支同值：无身份经 direct 面恒取 `DEFAULT_OWNER`，
/// **与配置 owner 无关**——配置 owner = alice 时发给 default 的单可接、发给
/// alice 的单不被信任态会话冒接；列表仍是同超管全量。
#[tokio::test]
async fn direct_trust_mode_identity_matches_rest_not_config_owner() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let to_default = seed_note(&lt, "default").await;
    let to_alice = seed_note(&lt, "alice").await;
    // 配置 owner = alice（`[dream] default_user` 非 "default" 且未开鉴权的部署）
    let b = DirectBackend::new(Arc::clone(&lt), "personal:alice", "alice", None);

    let out = b.handoff_accept(&to_default.id, None, true).await.unwrap();
    assert_eq!((out.status.as_str(), out.already), ("accepted", false));
    let e = b
        .handoff_accept(&to_alice.id, None, true)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("recipient-only"), "{e}");

    let listed = b.handoff_list("in", None, true).await.unwrap();
    let mut got = ids(&listed);
    got.sort();
    let mut want = vec![to_default.id.as_str(), to_alice.id.as_str()];
    want.sort();
    assert_eq!(got, want, "信任态列表同超管全量（不随配置 owner 收窄）");
}

/// direct 形态池单 gate 矩阵（spec §3.3）：团队成员 in 可见池单（out 不含）
/// / get 可见且 wire 带 `to_user=null`+`to_team`；零团队用户不可见（not
/// found 语义）；超管可见但接手不豁免；成员认领 to_user 物化 + to_team
/// 保留 + 事件 actor 记会话身份；认领后幂等重放、同队他人不可再接、团队
/// 仍可见（认领不收窄）；done 后收窄回 from/to/超管。
#[tokio::test]
async fn direct_handoff_team_pool_gates() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.store
        .upsert_team_member("team:eng", "bob", Role::Writer)
        .await
        .unwrap();
    let pool = seed_pool_note(&lt, "team:eng").await;
    let b = DirectBackend::with_defaults(Arc::clone(&lt));

    // 团队成员 bob：in 含池单（混排），out 不含（单是 alice 发的）
    assert_eq!(
        ids(&b.handoff_list("in", Some("bob"), false).await.unwrap()),
        vec![pool.id.as_str()]
    );
    assert!(
        b.handoff_list("out", Some("bob"), false)
            .await
            .unwrap()
            .is_empty()
    );

    // bob get：可见且瘦身/详情 wire 均带 to_user=null + to_team
    let got = b
        .handoff_get(&pool.id, Some("bob"), false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.base.to_user.as_deref(), got.base.to_team.as_deref()),
        (None, Some("team:eng"))
    );

    // 零团队用户 carol：不见池单（in 空 / get None / accept not found 同义）
    assert!(
        b.handoff_list("in", Some("carol"), false)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        b.handoff_get(&pool.id, Some("carol"), false)
            .await
            .unwrap()
            .is_none()
    );
    let e = b
        .handoff_accept(&pool.id, Some("carol"), false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("not found"), "{e}");

    // 超管非成员：可见性门恒真可读，但接手角色门不豁免也不剥夺
    assert!(
        b.handoff_get(&pool.id, Some("root"), true)
            .await
            .unwrap()
            .is_some()
    );
    let e = b
        .handoff_accept(&pool.id, Some("root"), true)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("recipient-only"), "{e}");

    // bob 认领：accepted + already=false；底账 to_user 物化、to_team 保留、封时间
    let out = b
        .handoff_accept(&pool.id, Some("bob"), false)
        .await
        .unwrap();
    assert_eq!((out.status.as_str(), out.already), ("accepted", false));
    let rec = lt.store.get_handoff(&pool.id).await.unwrap().unwrap();
    assert_eq!(rec.to_user.as_deref(), Some("bob"), "认领物化 to_user");
    assert_eq!(rec.to_team.as_deref(), Some("team:eng"), "to_team 保留");
    assert_eq!(rec.status, HandoffStatus::Accepted);
    assert!(rec.accepted_at.is_some(), "认领封 accepted_at");
    let events = lt
        .store
        .list_events_by_kind("handoff.accepted", 10)
        .await
        .unwrap();
    assert_eq!(events[0].actor, "human:bob");

    // 认领后 bob 幂等重放 already=true 且不再落事件
    let again = b
        .handoff_accept(&pool.id, Some("bob"), false)
        .await
        .unwrap();
    assert_eq!((again.status.as_str(), again.already), ("accepted", true));
    assert_eq!(
        lt.store
            .list_events_by_kind("handoff.accepted", 10)
            .await
            .unwrap()
            .len(),
        1,
        "幂等重放不再落事件"
    );

    // 认领后同队其他成员：团队仍可见（认领不收窄）但不可再接（to_user
    // 已物化，池单支不再命中——403 面而非幂等面）
    lt.store
        .upsert_team_member("team:eng", "dave", Role::Writer)
        .await
        .unwrap();
    let e = b
        .handoff_accept(&pool.id, Some("dave"), false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("recipient-only"), "{e}");
    assert!(
        b.handoff_get(&pool.id, Some("dave"), false)
            .await
            .unwrap()
            .is_some(),
        "认领后团队仍可见"
    );

    // done 后收窄：非认领成员（dave）get → None、列表不再含；认领人
    // （bob，to_user 已物化）仍以受赠人身份可见（收窄回 from/to/超管）
    lt.store
        .set_handoff_status(&pool.id, HandoffStatus::Done, "t")
        .await
        .unwrap();
    assert!(
        b.handoff_get(&pool.id, Some("dave"), false)
            .await
            .unwrap()
            .is_none(),
        "done 后非认领成员不可见（池单支收窄）"
    );
    assert!(
        b.handoff_list("in", Some("dave"), false)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        b.handoff_get(&pool.id, Some("bob"), false)
            .await
            .unwrap()
            .is_some(),
        "done 后认领人（受赠人）仍可见"
    );
}

/// rest 形态中继：list → GET /api/handoffs?direction=in&status=pending,accepted
/// （瘦身 DTO 原样解回）；get → GET /api/handoffs/{id}（additive 的 declined
/// 键容忍）；accept → POST /api/handoffs/{id}/accept（200 体取 status）。
#[tokio::test]
async fn rest_handoff_relays_three_endpoints() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs"))
        .and(query_param("direction", "in"))
        .and(query_param("status", "pending,accepted"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([brief_json("01HXA", "pending")])),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01HXA"))
        .respond_with(ResponseTemplate::new(200).set_body_json(detail_json("01HXA", "pending")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01HXA/accept"))
        .respond_with(ResponseTemplate::new(200).set_body_json(detail_json("01HXA", "accepted")))
        .expect(1)
        .mount(&server)
        .await;
    let b = rest(&server);

    let inbox = b.handoff_list("in", None, false).await.unwrap();
    assert_eq!((ids(&inbox), inbox[0].docs_count), (vec!["01HXA"], 1));
    let got = b.handoff_get("01HXA", None, false).await.unwrap().unwrap();
    assert_eq!(got.docs[0]["name"], "runbook.md");
    let out = b.handoff_accept("01HXA", None, false).await.unwrap();
    assert_eq!((out.status.as_str(), out.already), ("accepted", false));
    server.verify().await;
}

/// rest 形态池单 roundtrip（rest.rs 中继零改动的兼容验证）：list 瘦身 DTO
/// 带 `to_user=null`+`to_team` 可解回；accept 的 409 回查幂等面对池单同
/// 形——回查详情已是 accepted（to_user 已物化）折 `already=true`。
#[tokio::test]
async fn rest_handoff_pool_note_roundtrip() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs"))
        .and(query_param("direction", "in"))
        .and(query_param("status", "pending,accepted"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([pool_brief_json("01POOL", "pending")])),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01POOL/accept"))
        .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
            "error": "handoff 01POOL 状态已并发变化，认领未生效"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01POOL"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(pool_detail_json("01POOL", "accepted")),
        )
        .expect(1)
        .mount(&server)
        .await;
    let b = rest(&server);

    let inbox = b.handoff_list("in", Some("bob"), false).await.unwrap();
    assert_eq!(ids(&inbox), vec!["01POOL"]);
    assert_eq!(
        (
            inbox[0].base.to_user.as_deref(),
            inbox[0].base.to_team.as_deref()
        ),
        (None, Some("team:eng")),
        "池单瘦身条目带 to_user=null + to_team"
    );

    let out = b
        .handoff_accept("01POOL", Some("bob"), false)
        .await
        .unwrap();
    assert_eq!(
        (out.status.as_str(), out.already),
        ("accepted", true),
        "409 回查已认领详情折幂等成功（与定向单同中继形态）"
    );
    server.verify().await;
}

/// rest 形态幂等面：REST 对重复 accept 回 409——中继层回查详情判别。已是
/// accepted → already=true 成功；done / cancelled → 透传上游冲突。
#[tokio::test]
async fn rest_handoff_accept_is_idempotent_via_conflict_probe() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01HXA/accept"))
        .respond_with(
            ResponseTemplate::new(409)
                .set_body_json(serde_json::json!({"error": "handoff 01HXA: already accepted"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01HXA"))
        .respond_with(ResponseTemplate::new(200).set_body_json(detail_json("01HXA", "accepted")))
        .expect(1)
        .mount(&server)
        .await;
    let out = rest(&server)
        .handoff_accept("01HXA", None, false)
        .await
        .unwrap();
    assert_eq!((out.status.as_str(), out.already), ("accepted", true));
    server.verify().await;

    // 终态：409 + 详情 done → 透传上游冲突（不折成成功）
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01HXA/accept"))
        .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
            "error": "handoff 01HXA 状态机拒绝：done → accepted 非法转移"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01HXA"))
        .respond_with(ResponseTemplate::new(200).set_body_json(detail_json("01HXA", "done")))
        .expect(1)
        .mount(&server)
        .await;
    let e = rest(&server)
        .handoff_accept("01HXA", None, false)
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("409") && e.to_string().contains("非法转移"),
        "{e}"
    );
    server.verify().await;
}

/// rest 形态 409 回查：回查详情不在场（404 → None）不得折成成功——上游
/// 冲突的状态与响应体照常透传；回查本身报错时上游冲突与回查错误一并
/// 上抛（回查错不得吞掉冲突）。
#[tokio::test]
async fn rest_handoff_accept_conflict_probe_404_relays_upstream_conflict() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01HXA/accept"))
        .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
            "error": "handoff 01HXA 状态机拒绝：done → accepted 非法转移"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01HXA"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"error": "handoff 01HXA not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let e = rest(&server)
        .handoff_accept("01HXA", None, false)
        .await
        .unwrap_err();
    let msg = format!("{e:#}");
    assert!(
        msg.contains("409") && msg.contains("非法转移"),
        "回查不在场须透传上游冲突：{msg}"
    );
    assert!(
        !msg.contains("conflict probe failed"),
        "回查未报错不得谎报回查失败：{msg}"
    );
    server.verify().await;

    // 回查本身报错（上游 5xx）：上游冲突与回查错误一并上抛
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01HXA/accept"))
        .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
            "error": "handoff 01HXA: already accepted"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01HXA"))
        .respond_with(
            ResponseTemplate::new(500).set_body_json(serde_json::json!({"error": "probe boom"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let e = rest(&server)
        .handoff_accept("01HXA", None, false)
        .await
        .unwrap_err();
    let msg = format!("{e:#}");
    assert!(
        msg.contains("409")
            && msg.contains("already accepted")
            && msg.contains("conflict probe failed")
            && msg.contains("probe boom"),
        "回查报错须保住上游冲突：{msg}"
    );
    server.verify().await;
}

/// rest 形态错误面：get 的 404 → None；越权（403，可见但非受赠人）与上游
/// 拒绝 → Err 透传上游状态码。
#[tokio::test]
async fn rest_handoff_error_faces() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01HXA"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"error": "handoff 01HXA not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01HXA/accept"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": "handoff 01HXA: accept 仅受赠人（to_user）可操作"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let b = rest(&server);
    assert!(b.handoff_get("01HXA", None, false).await.unwrap().is_none());
    let e = b.handoff_accept("01HXA", None, false).await.unwrap_err();
    assert!(
        e.to_string().contains("403") && e.to_string().contains("accept 仅受赠人"),
        "{e}"
    );
    server.verify().await;
}

/// rest 形态错误面（上游失败透传）：accept 上游 404 → Err 带状态码；
/// list 上游 5xx → Err 带状态码；get 上游 200 但 body 非 JSON → Err。
#[tokio::test]
async fn rest_handoff_error_faces_upstream_failures() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01HXA/accept"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"error": "handoff 01HXA not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs"))
        .respond_with(
            ResponseTemplate::new(500).set_body_json(serde_json::json!({"error": "boom"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01HXA"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .expect(1)
        .mount(&server)
        .await;
    let b = rest(&server);
    let e = b.handoff_accept("01HXA", None, false).await.unwrap_err();
    assert!(e.to_string().contains("404"), "{e}");
    let e = b.handoff_list("in", None, false).await.unwrap_err();
    assert!(e.to_string().contains("500"), "{e}");
    let e = b.handoff_get("01HXA", None, false).await.unwrap_err();
    assert!(
        e.to_string().contains("decode"),
        "坏 JSON 须报 decode 而非静默：{e}"
    );
    server.verify().await;
}

fn rest(server: &MockServer) -> RestBackend {
    RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    }
}

/// `GET /api/handoffs` 列表瘦身 DTO（serve `HandoffDto::of_record_list` 同形）。
fn brief_json(id: &str, status: &str) -> serde_json::Value {
    let mut v = detail_json(id, status);
    v.as_object_mut().unwrap().remove("docs");
    v.as_object_mut().unwrap().remove("memory_snapshots");
    v.as_object_mut().unwrap().remove("declined");
    v["docs_count"] = serde_json::json!(1);
    v["memory_count"] = serde_json::json!(0);
    v
}

/// `GET /api/handoffs/{id}` 详情全量 DTO（含 additive 的 declined 键）。
fn detail_json(id: &str, status: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "from_user": "alice", "from_machine": "mac-a", "from_agent": "claude-code",
        "to_user": "default", "to_machine": "mac-b", "to_agent": null,
        "note": {"state": ["现状一。"], "decisions": "决策。", "next_steps": "下一步。", "pitfalls": "坑。"},
        "session_refs": [], "parent_handoff_id": null, "status": status,
        "created_at": "2026-12-12T00:00:00Z", "accepted_at": null, "closed_at": null,
        "docs": [{"name": "runbook.md", "content": "正文。"}], "memory_snapshots": [],
        "declined": null,
    })
}

/// 池单详情全量 DTO（serve `HandoffDto` 池单形态——to_user=null + to_team；
/// 认领后 to_user 已物化为接手人）。
fn pool_detail_json(id: &str, status: &str) -> serde_json::Value {
    let mut v = detail_json(id, status);
    let o = v.as_object_mut().unwrap();
    o.insert("to_user".into(), serde_json::json!("bob"));
    o.insert("to_team".into(), serde_json::json!("team:eng"));
    v
}

/// 池单列表瘦身 DTO（`pool_detail_json` 同瘦身规则）。
fn pool_brief_json(id: &str, status: &str) -> serde_json::Value {
    let mut v = pool_detail_json(id, status);
    let o = v.as_object_mut().unwrap();
    o.insert("to_user".into(), serde_json::Value::Null);
    o.remove("docs");
    o.remove("memory_snapshots");
    o.remove("declined");
    v["docs_count"] = serde_json::json!(0);
    v["memory_count"] = serde_json::json!(0);
    v
}
