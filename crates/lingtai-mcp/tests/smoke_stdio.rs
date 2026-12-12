//! rmcp 协议层冒烟（in-process，duplex 字节流与 stdio 同构）：
//! list_tools 14 个固定工具名 + memory_add → memory_search 往返 + 错误路径不 panic。交接单三件在列。
//! M31 起：memory_get 附 sources_readable 键（§A4-3）+ source_view 五件套在列（§A4-2）。
//! M51 起：memory_edit / memory_deprecate 提案两件在列。
//! M52 起：memory_feedback 检索反馈信号在列；M92 起：skill_list/skill_read
//! 在列；M96 起：reminder_ack 到期提醒消费确认在列（十一件套）。M95 起：
//! skills 供给面 stdio 网关往返（RestBackend 中继
//! 既有 /api/memories——`lingtai local` 形态）。

use std::sync::Arc;

use lingtai_mcp::{DirectBackend, MemServer, MemoryDto, RestBackend, render_skill_md};
use lingtai_memory::Lingtai;
use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, ReadResourceRequestParams, ResourceContents, SkillResources,
};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

// M94-T1：rmcp 3.12 CallToolRequestParams #[non_exhaustive] → 构造器
// new().with_arguments()，args 助手随之去 Option 壳（断言零改动）
fn args(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    v.as_object().unwrap().clone()
}

#[tokio::test]
async fn tools_list_and_roundtrip_over_duplex() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    // 对齐 run() 无鉴权装配（R-B15-2：缺省 auto-approve——add 即 active
    // 可检索，测试往返语义与生产 local 网关一致）
    let backend = Arc::new(DirectBackend::new(
        lt,
        "personal:hjx",
        "default",
        Some(lingtai_memory::AutoReviewPolicy {
            min_confidence: 0.5,
            conflict_floor: None,
        }),
    ));
    let server = MemServer::new(backend, "personal:hjx");

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        server.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // 工具名固定（跨任务契约；M31 第五件 source_view——spec §A4-2；
    // M51 第六/七件 memory_edit/memory_deprecate 提案面；M52 第八件 memory_feedback
    // 检索反馈信号；M92 第九/十件 skill_list/skill_read 库内直读 skill
    // 投影面——R-M92-2 授权扩展面记档 frozen-contracts 第 3 条；M96
    // 第十一件 reminder_ack 到期提醒消费确认）
    let tools = client.list_tools(Default::default()).await?;
    let mut names: Vec<String> = tools.tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(tools.tools.len(), 14, "十四件套总数锁死：{names:?}");
    assert_eq!(
        names,
        vec![
            "handoff_accept",
            "handoff_get",
            "handoff_list",
            "memory_add",
            "memory_deprecate",
            "memory_edit",
            "memory_feedback",
            "memory_get",
            "memory_search",
            "reminder_ack",
            "session_capture",
            "skill_list",
            "skill_read",
            "source_view"
        ]
    );

    // 参数名契约：类型参数的 wire 名一律 `type`（memory_add 与 memory_search 一致，无 `type_`）
    let schema_of = |n: &str| {
        let t = tools.tools.iter().find(|t| t.name == n).unwrap();
        serde_json::to_value(t.input_schema.as_ref()).unwrap()
    };
    let add_s = schema_of("memory_add");
    assert!(
        add_s["properties"].get("type").is_some(),
        "memory_add 参数名必须含 type: {add_s}"
    );
    assert!(add_s["properties"].get("body").is_some());
    assert!(add_s["properties"].get("tags").is_some());
    let search_s = schema_of("memory_search");
    assert!(search_s["properties"].get("query").is_some());
    assert!(
        search_s["properties"].get("type").is_some(),
        "memory_search 参数名必须含 type: {search_s}"
    );
    assert!(
        search_s["properties"].get("type_").is_none(),
        "memory_search 不得残留 type_ 参数: {search_s}"
    );
    assert!(search_s["properties"].get("scope").is_some());
    // M47 T3 review Med：memory_search 的 outputSchema requiredness——
    // rmcp 从返回类型自动生成（schemars），graph_hits 须为**非 required**
    // 的 Option 形态（disabled/无匹配/无锚态实例键缺席不违自家 schema，
    // 严格 structuredContent 校验的 MCP 客户端不判违例）；hits 恒 required。
    let search_tool = tools
        .tools
        .iter()
        .find(|t| t.name == "memory_search")
        .unwrap();
    let out_schema = serde_json::to_value(
        search_tool
            .output_schema
            .as_ref()
            .expect("memory_search outputSchema 在场（rmcp 返回类型生成）"),
    )
    .unwrap();
    let required = out_schema["required"].as_array().expect("required 数组");
    assert!(
        required.iter().any(|r| r == "hits"),
        "hits 恒 required: {out_schema}"
    );
    assert!(
        !required.iter().any(|r| r == "graph_hits"),
        "graph_hits 非 required（缺省态键缺席不违例）: {out_schema}"
    );
    assert!(
        out_schema["properties"]["graph_hits"].is_object(),
        "graph_hits 属性在场（可选键）: {out_schema}"
    );
    // source_view 入参契约：{id: string}（记忆 id）
    let source_s = schema_of("source_view");
    assert!(
        source_s["properties"].get("id").is_some(),
        "source_view 参数名必须含 id: {source_s}"
    );
    assert_eq!(
        source_s["properties"].as_object().unwrap().len(),
        1,
        "source_view 只有 id 一个参数: {source_s}"
    );
    // M96：reminder_ack 入参契约 {id} + memory_add 的 trigger_at additive 键
    let ack_s = schema_of("reminder_ack");
    assert!(
        ack_s["properties"].get("id").is_some(),
        "reminder_ack 参数名必须含 id: {ack_s}"
    );
    assert_eq!(
        ack_s["properties"].as_object().unwrap().len(),
        1,
        "reminder_ack 只有 id 一个参数: {ack_s}"
    );
    assert!(
        add_s["properties"].get("trigger_at").is_some(),
        "memory_add 参数须含 trigger_at（additive 键）: {add_s}"
    );

    // memory_add → memory_get → memory_search 往返
    let added = client
        .call_tool(
            CallToolRequestParams::new("memory_add").with_arguments(args(serde_json::json!({
                "type": "procedural",
                "body": "发布前跑 lingtai memory export 校验",
                "title": "发布检查单",
                "tags": ["release"],
            }))),
        )
        .await?;
    assert_ne!(added.is_error, Some(true));
    let added_v = added.structured_content.expect("memory_add 结构化输出");
    assert_eq!(added_v["status"], "pending");
    // 输出 wire 键同样统一为 type（无 type_）
    assert_eq!(added_v["type"], "procedural");
    assert!(added_v.get("type_").is_none());
    let id = added_v["id"].as_str().expect("id").to_string();

    let got = client
        .call_tool(
            CallToolRequestParams::new("memory_get")
                .with_arguments(args(serde_json::json!({"id": id}))),
        )
        .await?;
    let got_v = got.structured_content.expect("memory_get 结构化输出");
    assert_eq!(got_v["body"], "发布前跑 lingtai memory export 校验");
    // sources_readable 三态之 false：该记忆无 lt:t:/lt:e: 指针（spec §A4-3
    // additive 键；R-M34-5 起两类指针任一在场才 true）
    assert_eq!(got_v["sources_readable"], false, "{got_v}");

    // 带 lt:t: 指针的记忆：memory_get → sources_readable=true + source_view 回溯
    // （direct 面：scope personal:hjx 反解 owner=hjx，会话无行 → missing+note）
    let traced = client
        .call_tool(
            CallToolRequestParams::new("memory_add").with_arguments(args(serde_json::json!({
                "type": "episodic",
                "body": "带指针的记忆正文",
                "sources": ["lt:t:mac-smoke:s-1:0123456789abcdef"],
            }))),
        )
        .await?;
    assert_ne!(traced.is_error, Some(true));
    let traced_v = traced.structured_content.expect("memory_add 结构化输出");
    let traced_id = traced_v["id"].as_str().expect("id").to_string();

    let got = client
        .call_tool(
            CallToolRequestParams::new("memory_get")
                .with_arguments(args(serde_json::json!({"id": traced_id}))),
        )
        .await?;
    let got_v = got.structured_content.expect("memory_get 结构化输出");
    assert_eq!(got_v["sources_readable"], true, "{got_v}");

    let src = client
        .call_tool(
            CallToolRequestParams::new("source_view")
                .with_arguments(args(serde_json::json!({"id": traced_id}))),
        )
        .await?;
    assert_ne!(src.is_error, Some(true));
    let src_v = src.structured_content.expect("source_view 结构化输出");
    assert_eq!(src_v["memory"]["id"], serde_json::json!(traced_id));
    assert_eq!(src_v["memory"]["type"], "episodic");
    let entries = src_v["sources"].as_array().expect("sources 数组");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["status"], "missing");
    assert!(entries[0].get("content").is_none());
    assert!(entries[0]["note"].as_str().unwrap().contains("missing"));

    // source_view 未命中记忆 → null（与 memory_get 同契约）
    let src_miss = client
        .call_tool(
            CallToolRequestParams::new("source_view")
                .with_arguments(args(serde_json::json!({"id": "no-such-id"}))),
        )
        .await?;
    assert_ne!(src_miss.is_error, Some(true));
    assert!(
        src_miss.structured_content.is_none()
            || src_miss.structured_content == Some(serde_json::Value::Null)
    );

    // memory_get 未命中 → null（值为 null，经 JSON-RPC 往返后 structuredContent 缺席、正文为 "null"）
    let miss = client
        .call_tool(
            CallToolRequestParams::new("memory_get")
                .with_arguments(args(serde_json::json!({"id": "no-such-id"}))),
        )
        .await?;
    assert_ne!(miss.is_error, Some(true));
    assert!(
        miss.structured_content.is_none()
            || miss.structured_content == Some(serde_json::Value::Null)
    );
    let miss_text = miss
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.as_str());
    assert_eq!(miss_text, Some("null"));

    let found = client
        .call_tool(
            CallToolRequestParams::new("memory_search")
                .with_arguments(args(serde_json::json!({"query": "export 校验"}))),
        )
        .await?;
    let found_v = found.structured_content.expect("memory_search 结构化输出");
    // M47 T3 起 memory_search 包络 {hits, graph_hits?}（hits 条目形状不变）
    // R-B15-1/2：procedural 恒豁免自动批（skill 供给面谨慎语义）→
    // pending 默认不可见；行在场已由上方 memory_get 往返锚定
    assert!(
        found_v["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["id"] != serde_json::json!(id)),
        "procedural 豁免自动批：pending 不入默认检索面: {found_v}"
    );
    assert!(
        found_v.get("graph_hits").is_none(),
        "disabled（缺省）graph_hits 键缺席: {found_v}"
    );

    // session_capture：kind=hook → "ok"；缺字段 transcript → Err 而非 panic；未知工具 → Err
    let cap = client
        .call_tool(
            CallToolRequestParams::new("session_capture").with_arguments(args(
                serde_json::json!({"kind": "hook", "payload": {"tool": "memory_add"}}),
            )),
        )
        .await?;
    assert!(!cap.is_error.unwrap_or(false));
    assert_eq!(
        cap.content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.as_str()),
        Some("ok")
    );

    let bad_transcript = client
        .call_tool(
            CallToolRequestParams::new("session_capture").with_arguments(args(
                serde_json::json!({"kind": "transcript", "payload": {"machine": "m"}}),
            )),
        )
        .await;
    assert!(
        bad_transcript.is_err(),
        "缺字段 transcript 必须返回错误: {bad_transcript:?}"
    );

    let bad_type = client
        .call_tool(
            CallToolRequestParams::new("memory_add").with_arguments(args(
                serde_json::json!({"type": "bogus", "body": "类型错误的记忆内容"}),
            )),
        )
        .await;
    assert!(
        bad_type.is_err(),
        "未知记忆类型必须返回错误而非 panic: {bad_type:?}"
    );

    let unknown = client
        .call_tool(
            CallToolRequestParams::new("mem_nothing").with_arguments(args(serde_json::json!({}))),
        )
        .await;
    assert!(unknown.is_err(), "未知工具必须返回错误: {unknown:?}");

    client.cancel().await?;
    server_handle.await??;
    Ok(())
}

// ---- M11（R-M11-2）：memory_search scope 尾星前缀——MCP wire 端到端 ----

/// B 批⑤：memory_search 的 `scope` 参数原样透传（工具层不剥星）——
/// `team:eng*` 经 DirectBackend → hybrid → BM25/knn 三面前缀语义只回
/// team:eng 子树（兄弟/他人 scope 不含）；纯星 `*` → 工具错误
/// （CoreError::Invalid → JSON-RPC invalid_params，不允许 panic）。
#[tokio::test]
async fn memory_search_scope_prefix_passthrough_over_wire() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    // 对齐 run() 无鉴权装配（R-B15-2：缺省 auto-approve——add 即 active
    // 可检索，测试往返语义与生产 local 网关一致）
    let backend = Arc::new(DirectBackend::new(
        lt,
        "personal:hjx",
        "default",
        Some(lingtai_memory::AutoReviewPolicy {
            min_confidence: 0.5,
            conflict_floor: None,
        }),
    ));
    let server = MemServer::new(backend, "personal:hjx");

    // 跨 scope 语料（共享锚点「级联」；经 memory_add 的请求形状直落）
    let mut scopes_by_id = Vec::new();
    for (i, scope) in ["team:eng", "team:eng:be", "team:ops", "personal:hjx"]
        .into_iter()
        .enumerate()
    {
        let req: lingtai_mcp::MemoryAddRequest = serde_json::from_value(serde_json::json!({
            "type": "semantic",
            "title": format!("级联前缀条目{i}"),
            "body": format!("级联前缀正文编号{i}，内容互异"),
            "scope": scope,
        }))?;
        let dto = server.backend.add(req).await?;
        scopes_by_id.push((dto.id, scope.to_string()));
    }

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        server.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // scope="team:eng*"：只回 team:eng 子树（2 条）
    let found = client
        .call_tool(
            CallToolRequestParams::new("memory_search").with_arguments(args(serde_json::json!({
                "query": "级联",
                "scope": "team:eng*"
            }))),
        )
        .await?;
    assert!(!found.is_error.unwrap_or(false));
    let v = found.structured_content.expect("memory_search 结构化输出");
    let hits = v["hits"].as_array().expect("hits 数组");
    assert_eq!(hits.len(), 2, "前缀只收口子树：{hits:?}");
    for h in hits {
        let scope = h["scope"].as_str().unwrap();
        assert!(scope.starts_with("team:eng"), "子树外命中：{scope}");
    }
    let hit_ids: Vec<&str> = hits.iter().map(|h| h["id"].as_str().unwrap()).collect();
    for (id, scope) in &scopes_by_id {
        assert_eq!(
            hit_ids.contains(&id.as_str()),
            scope.starts_with("team:eng"),
            "{scope} 前缀语义"
        );
    }

    // 无 scope 对照：全部 4 条（透传不吞参数）
    let found = client
        .call_tool(
            CallToolRequestParams::new("memory_search")
                .with_arguments(args(serde_json::json!({"query": "级联"}))),
        )
        .await?;
    let v = found.structured_content.expect("memory_search 结构化输出");
    assert_eq!(v["hits"].as_array().unwrap().len(), 4);

    // 纯星 `*` → 工具错误（invalid_params，不是 panic / 空结果）
    let bad = client
        .call_tool(
            CallToolRequestParams::new("memory_search")
                .with_arguments(args(serde_json::json!({"query": "级联", "scope": "*"}))),
        )
        .await;
    assert!(bad.is_err(), "纯星应回工具错误：{bad:?}");

    client.cancel().await?;
    server_handle.await??;
    Ok(())
}

// ---- M47 T3（spec 2026-11-24 实体图谱）：memory_search graph_hits wire 三态 ----

/// MCP 结构化输出端到端：响应包络 `{hits, graph_hits?}`——disabled 键
/// 缺席 / enabled 无匹配缺席 / enabled 有匹配在场且五字段形态对。
/// （包络自 M47 前的裸数组演进：hits 条目形状不变、工具/参数名不动
/// ——M11 冻结面；graph_hits 为 additive 键。）
#[tokio::test]
async fn memory_search_graph_hits_wire_three_states() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
        "personal:hjx",
        "default",
        None,
    ));
    let server = MemServer::new(backend, "personal:hjx");

    // 实体图语料：lingtai →依赖→ postgresql（溯源 = 该记忆）
    let m = server
        .backend
        .add(serde_json::from_value(serde_json::json!({
            "type": "semantic",
            "body": "lingtai 的存储依赖 postgresql。",
            "scope": "personal:hjx",
        }))?)
        .await?;
    let a = lt
        .store
        .upsert_entity("lingtai", "personal:hjx", None)
        .await?;
    let p = lt
        .store
        .upsert_entity("postgresql", "personal:hjx", None)
        .await?;
    lt.store
        .insert_relation(&a, &p, "依赖", &m.id, "personal:hjx")
        .await?;

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        server.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    let call = |q: &str, scope: Option<&str>| {
        let mut a = serde_json::json!({ "query": q });
        if let Some(s) = scope {
            a["scope"] = serde_json::json!(s);
        }
        client.call_tool(CallToolRequestParams::new("memory_search").with_arguments(args(a)))
    };

    // 态一：disabled（缺省）——{hits} 两键包络、graph_hits 缺席
    let found = call("postgresql", Some("personal:hjx")).await?;
    assert!(!found.is_error.unwrap_or(false));
    let v = found.structured_content.expect("memory_search 结构化输出");
    assert!(v["hits"].is_array(), "包络 hits 数组：{v}");
    assert!(v.get("graph_hits").is_none(), "disabled 键缺席：{v}");

    // 态二：enabled 无匹配——仍缺席
    lt.set_entity_graph_query(true, 1);
    let found = call("zzz不匹配", Some("personal:hjx")).await?;
    let v = found.structured_content.expect("memory_search 结构化输出");
    assert!(v.get("graph_hits").is_none(), "无匹配键缺席：{v}");

    // 态三：enabled 有匹配——在场且五字段形态对
    let found = call("PostgreSQL", Some("personal:hjx")).await?;
    let v = found.structured_content.expect("memory_search 结构化输出");
    let gh = v["graph_hits"].as_array().expect("有匹配键在场");
    assert_eq!(gh.len(), 1, "{v}");
    assert_eq!(gh[0]["src_name"], "lingtai");
    assert_eq!(gh[0]["predicate"], "依赖");
    assert_eq!(gh[0]["dst_name"], "postgresql");
    assert_eq!(gh[0]["source_memory_id"], m.id);
    assert_eq!(
        gh[0]["src_status"], "pending",
        "memory_add 恒 pending，如实标注"
    );

    // 无 scope（跨库无锚）→ 键缺席
    let found = call("postgresql", None).await?;
    let v = found.structured_content.expect("memory_search 结构化输出");
    assert!(v.get("graph_hits").is_none(), "无锚键缺席：{v}");

    client.cancel().await?;
    server_handle.await??;
    Ok(())
}

// ---- M51：memory_edit / memory_deprecate 提案两工具 wire 往返（七件套） ----

/// MCP wire 端到端（M51）：memory_add（恒 pending）→ 经 `lt` 底层
/// `set_status` 置 active（smoke 面无 set_status 工具通道，照 M47 语料
/// 形态走门面）→ memory_edit / memory_deprecate 各自独立目标往返（提案单开
/// 互斥——同目标 edit 与 deprecate 同锁，store 层校验链）+ 两错误路径
/// （memory_edit 全空 patch 工具层 invalid_params / memory_deprecate 缺 reason
/// rmcp 反序列化 invalid_params——沿文件既有 `is_err()` 断言形态）。
/// 目标选 episodic：提案行继承目标类型，9 字符 patch body 不触
/// semantic/procedural ≥10 校验。
#[tokio::test]
async fn memory_edit_memory_deprecate_wire_roundtrip() -> anyhow::Result<()> {
    use lingtai_types::model::MemoryStatus;

    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
        "personal:hjx",
        "default",
        None,
    ));
    let server = MemServer::new(backend, "personal:hjx");

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        server.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // 目标一（edit 用）：memory_add wire 形态（沿既有测试）→ pending → 置 active。
    // scope 显式 personal:default——与 DirectBackend 构造 owner 段对齐
    // （R-M51-7 owner 自查门：personal:* 目标 owner 段须等于配置 owner；
    // 沿文件的 `DirectBackend::new(lt, "personal:hjx", "default", None)` 形态里
    // 第二参是 default_scope、第三参才是 owner，MemServer 缺省回填
    // personal:hjx 会被门拒）
    let added = client
        .call_tool(
            CallToolRequestParams::new("memory_add").with_arguments(args(serde_json::json!({
                "type": "episodic",
                "body": "编辑目标原文",
                "scope": "personal:default",
            }))),
        )
        .await?;
    assert_ne!(added.is_error, Some(true));
    let target_id = added.structured_content.expect("memory_add 结构化输出")["id"]
        .as_str()
        .expect("id")
        .to_string();
    lt.set_status(
        &target_id,
        MemoryStatus::Active,
        "human:hjx",
        "smoke 置 active",
    )
    .await?;

    // 1) memory_edit 往返：提案行 status=pending、sources[0] 前缀 lt:edit:；
    //    目标行评审期零改动（gated）
    let edited = client
        .call_tool(
            CallToolRequestParams::new("memory_edit").with_arguments(args(serde_json::json!({
                "id": target_id,
                "body": "新正文至少十个汉字",
            }))),
        )
        .await?;
    assert_ne!(edited.is_error, Some(true));
    let proposal = edited.structured_content.expect("memory_edit 结构化输出");
    assert_eq!(proposal["status"], "pending");
    assert_eq!(
        proposal["type"], "episodic",
        "提案行继承目标类型: {proposal}"
    );
    let sources = proposal["sources"].as_array().expect("sources 数组");
    assert_eq!(sources.len(), 1);
    assert!(
        sources[0].as_str().unwrap().starts_with("lt:edit:"),
        "sources[0] 前缀 lt:edit: : {sources:?}"
    );

    let got = client
        .call_tool(
            CallToolRequestParams::new("memory_get")
                .with_arguments(args(serde_json::json!({"id": target_id}))),
        )
        .await?;
    let got_v = got.structured_content.expect("memory_get 结构化输出");
    assert_eq!(got_v["body"], "编辑目标原文", "目标行评审期零改动: {got_v}");

    // 2) memory_edit 只传 id（全空 patch）→ 工具层 invalid_params
    let empty_patch = client
        .call_tool(
            CallToolRequestParams::new("memory_edit")
                .with_arguments(args(serde_json::json!({"id": target_id}))),
        )
        .await;
    assert!(
        empty_patch.is_err(),
        "全空 patch 必须返回错误而非 panic: {empty_patch:?}"
    );

    // 目标二（deprecate 用）：edit 与 deprecate 同锁互斥，另起目标
    let added_b = client
        .call_tool(
            CallToolRequestParams::new("memory_add").with_arguments(args(serde_json::json!({
                "type": "episodic",
                "body": "废弃目标原文",
                "scope": "personal:default",
            }))),
        )
        .await?;
    assert_ne!(added_b.is_error, Some(true));
    let target_b = added_b.structured_content.expect("memory_add 结构化输出")["id"]
        .as_str()
        .expect("id")
        .to_string();
    lt.set_status(
        &target_b,
        MemoryStatus::Active,
        "human:hjx",
        "smoke 置 active",
    )
    .await?;

    // 3) memory_deprecate 往返：reason 兼提案 body；提案行 status=pending、
    //    sources[0] 前缀 lt:deprecate:
    let deprecated = client
        .call_tool(
            CallToolRequestParams::new("memory_deprecate").with_arguments(args(
                serde_json::json!({
                    "id": target_b,
                    "reason": "过时理由至少一句话吧",
                }),
            )),
        )
        .await?;
    assert_ne!(deprecated.is_error, Some(true));
    let proposal_b = deprecated
        .structured_content
        .expect("memory_deprecate 结构化输出");
    assert_eq!(proposal_b["status"], "pending");
    assert_eq!(
        proposal_b["body"], "过时理由至少一句话吧",
        "reason 兼提案 body: {proposal_b}"
    );
    let sources_b = proposal_b["sources"].as_array().expect("sources 数组");
    assert_eq!(sources_b.len(), 1);
    assert!(
        sources_b[0].as_str().unwrap().starts_with("lt:deprecate:"),
        "sources[0] 前缀 lt:deprecate: : {sources_b:?}"
    );

    // 4) memory_deprecate 缺 reason → invalid_params（reason 必填）
    let no_reason = client
        .call_tool(
            CallToolRequestParams::new("memory_deprecate")
                .with_arguments(args(serde_json::json!({"id": target_b}))),
        )
        .await;
    assert!(
        no_reason.is_err(),
        "缺 reason 必须返回错误而非 panic: {no_reason:?}"
    );

    client.cancel().await?;
    server_handle.await??;
    Ok(())
}

// ---- M52：memory_feedback 检索反馈信号 wire 往返（八件套） ----

/// MCP wire 端到端（M52）：memory_add（scope 显式 personal:default——owner 门
/// 对齐，沿 M51 用例形态）→ memory_feedback adopted（带 query）→ 正文 "ok"
/// （String 返回形态，沿 session_capture 的 content text 断言）；非法 signal →
/// invalid_params（core 枚举校验经 err_data 映射）；缺 memory_id → rmcp
/// 反序列化 invalid_params。落库回读面在 tests/direct.rs（本面只锁 wire）。
#[tokio::test]
async fn memory_feedback_wire_roundtrip() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
        "personal:hjx",
        "default",
        None,
    ));
    let server = MemServer::new(backend, "personal:hjx");

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        server.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    let added = client
        .call_tool(
            CallToolRequestParams::new("memory_add").with_arguments(args(serde_json::json!({
                "type": "episodic",
                "body": "反馈目标记忆正文",
                "scope": "personal:default",
            }))),
        )
        .await?;
    assert_ne!(added.is_error, Some(true));
    let target_id = added.structured_content.expect("memory_add 结构化输出")["id"]
        .as_str()
        .expect("id")
        .to_string();

    // 1) memory_feedback 往返：adopted + query → "ok"（content text）
    let fb = client
        .call_tool(
            CallToolRequestParams::new("memory_feedback").with_arguments(args(serde_json::json!({
                "memory_id": target_id,
                "signal": "adopted",
                "query": "怎么部署 lingtai",
            }))),
        )
        .await?;
    assert_ne!(fb.is_error, Some(true));
    assert_eq!(
        fb.content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.as_str()),
        Some("ok"),
        "memory_feedback 返回 \"ok\"（String 正文形态）"
    );

    // 2) 非法 signal → 工具错误（core 枚举校验 → invalid_params，非 panic）
    let bad_signal = client
        .call_tool(
            CallToolRequestParams::new("memory_feedback").with_arguments(args(serde_json::json!({
                "memory_id": target_id,
                "signal": "meh",
            }))),
        )
        .await;
    assert!(
        bad_signal.is_err(),
        "非法 signal 必须返回错误而非 panic: {bad_signal:?}"
    );

    // 3) 缺 memory_id（serde 必填缺键）→ rmcp 层 invalid_params
    let no_id = client
        .call_tool(
            CallToolRequestParams::new("memory_feedback")
                .with_arguments(args(serde_json::json!({"signal": "adopted"}))),
        )
        .await;
    assert!(
        no_id.is_err(),
        "缺 memory_id 必须返回错误而非 panic: {no_id:?}"
    );

    client.cancel().await?;
    server_handle.await??;
    Ok(())
}

// ---- M95：skills 供给面 stdio 网关往返（RestBackend 中继既有 /api/memories）----

/// stdio 网关形态（`lingtai local` 同构）：MemServer 挂 RestBackend（真
/// HTTP 中继既有 /api/memories——网关零新协议转发面）经 duplex 字节流（与
/// stdio 同构）真分发：rmcp 3.12 client 侧 `list_skills`（server capability
/// 广告 skills 才发——`peer_info.capabilities.supports_skills()` 门）+
/// `resources/read`（stdio 无 HTTP 头面，SEP-2243 不涉）。同源锚：wire 上的
/// SKILL.md 字节与 wire 面 DTO（mock 体）经单源 `render_skill_md` 渲染逐字节
/// 一致——direct 形态由 direct.rs 背书、stateless HTTP 形态由
/// mcp_stateless.rs 背书（三形态等价证据链）。
#[tokio::test]
async fn skills_list_and_read_resource_over_stdio_gateway() -> anyhow::Result<()> {
    let id = "01arz3ndektsv4rrffq69g5fav"; // 小写 ULID——skill_name_to_id 合法域 [a-z0-9]
    let skill_json = serde_json::json!({
        "id": id,
        "type": "procedural",
        "scope": "personal:default",
        "title": "发布检查单",
        "body": "发布前跑 lingtai memory export 校验",
        "confidence": 0.8,
        "status": "active",
        "tags": [],
        "sources": [],
        "modified_at": "2026-11-29T00:00:00Z",
    });
    let server = MockServer::start().await;
    // 两次消费（skills/list 与 resources/read 各拉一次供给面——同 URL 形状）
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .and(query_param("type", "procedural"))
        .and(query_param("status", "active"))
        .and(query_param("limit", "200"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([skill_json.clone()])),
        )
        .expect(2)
        .mount(&server)
        .await;

    let backend = Arc::new(RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    });
    let gateway = MemServer::new(backend, "personal:hjx");

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        gateway.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // 1) skills/list 网关往返：manifest 形态（frontmatter + sha256 digest）
    let listed = client.list_skills(None).await?;
    assert_eq!(listed.skills.len(), 1, "网关供给面恰一条：{listed:?}");
    let s = &listed.skills[0];
    let uri = format!("skill://lingtai-{id}/SKILL.md");
    assert_eq!(s.uri, uri, "uri 单源形态 skill://lingtai-<id>/SKILL.md");
    assert_eq!(
        s.frontmatter.name,
        format!("lingtai-{id}"),
        "frontmatter.name 与 M92 命名同源"
    );
    assert_eq!(
        s.frontmatter.description, "发布检查单",
        "description = headline（title 优先）"
    );
    let SkillResources::Files(files) = &s.resources else {
        panic!("供给面 manifest 应为 Files 形态：{:?}", s.resources);
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].uri, uri, "manifest 恰列自身 SKILL.md");
    assert!(
        files[0].digest.starts_with("sha256:") && files[0].digest.len() == 71,
        "digest 应为 sha256:<64hex> 形态：{}",
        files[0].digest
    );

    // 2) resources/read 网关往返：SKILL.md 字节与单源渲染器逐字节一致
    let read = client
        .read_resource(ReadResourceRequestParams::new(s.uri.clone()))
        .await?;
    assert_eq!(read.contents.len(), 1, "SKILL.md 单内容块");
    let (rc_uri, rc_text) = match &read.contents[0] {
        ResourceContents::TextResourceContents { uri, text, .. } => (uri.clone(), text.clone()),
        other => panic!("SKILL.md 应为 text 内容块：{other:?}"),
    };
    assert_eq!(rc_uri, uri, "contents[0].uri 回显");
    let dto: MemoryDto = serde_json::from_value(skill_json)?;
    assert_eq!(
        rc_text,
        render_skill_md(&dto),
        "stdio 网关 SKILL.md 与 render_skill_md 逐字节一致"
    );

    client.cancel().await?;
    server_handle.await??;
    server.verify().await;
    Ok(())
}
