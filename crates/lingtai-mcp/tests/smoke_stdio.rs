//! rmcp 协议层冒烟（in-process，duplex 字节流与 stdio 同构）：
//! list_tools 5 个固定工具名 + mem_add → mem_search 往返 + 错误路径不 panic。
//! M31 起：mem_get 附 sources_readable 键（§A4-3）+ mem_source 五件套在列（§A4-2）。

use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_mcp::{DirectBackend, MemServer};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParam;

fn args(v: serde_json::Value) -> Option<serde_json::Map<String, serde_json::Value>> {
    Some(v.as_object().unwrap().clone())
}

#[tokio::test]
async fn tools_list_and_roundtrip_over_duplex() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    let backend = Arc::new(DirectBackend {
        lt,
        default_scope: "personal:hjx".into(),
        owner: "default".into(),
    });
    let server = MemServer::new(backend, "personal:hjx");

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        server.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // 五个工具名固定（跨任务契约；M31 第五件 mem_source——spec §A4-2）
    let tools = client.list_tools(Default::default()).await?;
    let mut names: Vec<String> = tools.tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "mem_add",
            "mem_capture",
            "mem_get",
            "mem_search",
            "mem_source"
        ]
    );

    // 参数名契约：类型参数的 wire 名一律 `type`（mem_add 与 mem_search 一致，无 `type_`）
    let schema_of = |n: &str| {
        let t = tools.tools.iter().find(|t| t.name == n).unwrap();
        serde_json::to_value(t.input_schema.as_ref()).unwrap()
    };
    let add_s = schema_of("mem_add");
    assert!(
        add_s["properties"].get("type").is_some(),
        "mem_add 参数名必须含 type: {add_s}"
    );
    assert!(add_s["properties"].get("body").is_some());
    assert!(add_s["properties"].get("tags").is_some());
    let search_s = schema_of("mem_search");
    assert!(search_s["properties"].get("query").is_some());
    assert!(
        search_s["properties"].get("type").is_some(),
        "mem_search 参数名必须含 type: {search_s}"
    );
    assert!(
        search_s["properties"].get("type_").is_none(),
        "mem_search 不得残留 type_ 参数: {search_s}"
    );
    assert!(search_s["properties"].get("scope").is_some());
    // mem_source 入参契约：{id: string}（记忆 id）
    let source_s = schema_of("mem_source");
    assert!(
        source_s["properties"].get("id").is_some(),
        "mem_source 参数名必须含 id: {source_s}"
    );
    assert_eq!(
        source_s["properties"].as_object().unwrap().len(),
        1,
        "mem_source 只有 id 一个参数: {source_s}"
    );

    // mem_add → mem_get → mem_search 往返
    let added = client
        .call_tool(CallToolRequestParam {
            name: "mem_add".into(),
            arguments: args(serde_json::json!({
                "type": "procedural",
                "body": "发布前跑 lingtai export 校验",
                "title": "发布检查单",
                "tags": ["release"],
            })),
        })
        .await?;
    assert_ne!(added.is_error, Some(true));
    let added_v = added.structured_content.expect("mem_add 结构化输出");
    assert_eq!(added_v["status"], "pending");
    // 输出 wire 键同样统一为 type（无 type_）
    assert_eq!(added_v["type"], "procedural");
    assert!(added_v.get("type_").is_none());
    let id = added_v["id"].as_str().expect("id").to_string();

    let got = client
        .call_tool(CallToolRequestParam {
            name: "mem_get".into(),
            arguments: args(serde_json::json!({"id": id})),
        })
        .await?;
    let got_v = got.structured_content.expect("mem_get 结构化输出");
    assert_eq!(got_v["body"], "发布前跑 lingtai export 校验");
    // sources_readable 三态之 false：该记忆无 lt:t:/lt:e: 指针（spec §A4-3
    // additive 键；R-M34-5 起两类指针任一在场才 true）
    assert_eq!(got_v["sources_readable"], false, "{got_v}");

    // 带 lt:t: 指针的记忆：mem_get → sources_readable=true + mem_source 回溯
    // （direct 面：scope personal:hjx 反解 owner=hjx，会话无行 → missing+note）
    let traced = client
        .call_tool(CallToolRequestParam {
            name: "mem_add".into(),
            arguments: args(serde_json::json!({
                "type": "episodic",
                "body": "带指针的记忆正文",
                "sources": ["lt:t:mac-smoke:s-1:0123456789abcdef"],
            })),
        })
        .await?;
    assert_ne!(traced.is_error, Some(true));
    let traced_v = traced.structured_content.expect("mem_add 结构化输出");
    let traced_id = traced_v["id"].as_str().expect("id").to_string();

    let got = client
        .call_tool(CallToolRequestParam {
            name: "mem_get".into(),
            arguments: args(serde_json::json!({"id": traced_id})),
        })
        .await?;
    let got_v = got.structured_content.expect("mem_get 结构化输出");
    assert_eq!(got_v["sources_readable"], true, "{got_v}");

    let src = client
        .call_tool(CallToolRequestParam {
            name: "mem_source".into(),
            arguments: args(serde_json::json!({"id": traced_id})),
        })
        .await?;
    assert_ne!(src.is_error, Some(true));
    let src_v = src.structured_content.expect("mem_source 结构化输出");
    assert_eq!(src_v["memory"]["id"], serde_json::json!(traced_id));
    assert_eq!(src_v["memory"]["type"], "episodic");
    let entries = src_v["sources"].as_array().expect("sources 数组");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["status"], "missing");
    assert!(entries[0].get("content").is_none());
    assert!(entries[0]["note"].as_str().unwrap().contains("missing"));

    // mem_source 未命中记忆 → null（与 mem_get 同契约）
    let src_miss = client
        .call_tool(CallToolRequestParam {
            name: "mem_source".into(),
            arguments: args(serde_json::json!({"id": "no-such-id"})),
        })
        .await?;
    assert_ne!(src_miss.is_error, Some(true));
    assert!(
        src_miss.structured_content.is_none()
            || src_miss.structured_content == Some(serde_json::Value::Null)
    );

    // mem_get 未命中 → null（值为 null，经 JSON-RPC 往返后 structuredContent 缺席、正文为 "null"）
    let miss = client
        .call_tool(CallToolRequestParam {
            name: "mem_get".into(),
            arguments: args(serde_json::json!({"id": "no-such-id"})),
        })
        .await?;
    assert_ne!(miss.is_error, Some(true));
    assert!(
        miss.structured_content.is_none()
            || miss.structured_content == Some(serde_json::Value::Null)
    );
    let miss_text = miss
        .content
        .first()
        .and_then(|c| c.raw.as_text())
        .map(|t| t.text.as_str());
    assert_eq!(miss_text, Some("null"));

    let found = client
        .call_tool(CallToolRequestParam {
            name: "mem_search".into(),
            arguments: args(serde_json::json!({"query": "export 校验"})),
        })
        .await?;
    let found_v = found.structured_content.expect("mem_search 结构化输出");
    assert!(
        found_v
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["id"] == serde_json::json!(id)),
        "检索应命中刚新增的记忆: {found_v}"
    );

    // mem_capture：kind=hook → "ok"；缺字段 transcript → Err 而非 panic；未知工具 → Err
    let cap = client
        .call_tool(CallToolRequestParam {
            name: "mem_capture".into(),
            arguments: args(serde_json::json!({"kind": "hook", "payload": {"tool": "mem_add"}})),
        })
        .await?;
    assert!(!cap.is_error.unwrap_or(false));
    assert_eq!(
        cap.content
            .first()
            .and_then(|c| c.raw.as_text())
            .map(|t| t.text.as_str()),
        Some("ok")
    );

    let bad_transcript = client
        .call_tool(CallToolRequestParam {
            name: "mem_capture".into(),
            arguments: args(serde_json::json!({"kind": "transcript", "payload": {"machine": "m"}})),
        })
        .await;
    assert!(
        bad_transcript.is_err(),
        "缺字段 transcript 必须返回错误: {bad_transcript:?}"
    );

    let bad_type = client
        .call_tool(CallToolRequestParam {
            name: "mem_add".into(),
            arguments: args(serde_json::json!({"type": "bogus", "body": "类型错误的记忆内容"})),
        })
        .await;
    assert!(
        bad_type.is_err(),
        "未知记忆类型必须返回错误而非 panic: {bad_type:?}"
    );

    let unknown = client
        .call_tool(CallToolRequestParam {
            name: "mem_nothing".into(),
            arguments: args(serde_json::json!({})),
        })
        .await;
    assert!(unknown.is_err(), "未知工具必须返回错误: {unknown:?}");

    client.cancel().await?;
    server_handle.await??;
    Ok(())
}

// ---- M11（R-M11-2）：mem_search scope 尾星前缀——MCP wire 端到端 ----

/// B 批⑤：mem_search 的 `scope` 参数原样透传（工具层不剥星）——
/// `team:eng*` 经 DirectBackend → hybrid → BM25/knn 三面前缀语义只回
/// team:eng 子树（兄弟/他人 scope 不含）；纯星 `*` → 工具错误
/// （CoreError::Invalid → JSON-RPC invalid_params，不允许 panic）。
#[tokio::test]
async fn mem_search_scope_prefix_passthrough_over_wire() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lt = Arc::new(Lingtai::open(dir.path())?);
    let backend = Arc::new(DirectBackend {
        lt,
        default_scope: "personal:hjx".into(),
        owner: "default".into(),
    });
    let server = MemServer::new(backend, "personal:hjx");

    // 跨 scope 语料（共享锚点「级联」；经 mem_add 的请求形状直落）
    let mut scopes_by_id = Vec::new();
    for (i, scope) in ["team:eng", "team:eng:be", "team:ops", "personal:hjx"]
        .into_iter()
        .enumerate()
    {
        let req: lingtai_mcp::AddMemoryRequest = serde_json::from_value(serde_json::json!({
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
        .call_tool(CallToolRequestParam {
            name: "mem_search".into(),
            arguments: args(serde_json::json!({
                "query": "级联",
                "scope": "team:eng*"
            })),
        })
        .await?;
    assert!(!found.is_error.unwrap_or(false));
    let v = found.structured_content.expect("mem_search 结构化输出");
    let hits = v.as_array().expect("hits 数组");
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
        .call_tool(CallToolRequestParam {
            name: "mem_search".into(),
            arguments: args(serde_json::json!({"query": "级联"})),
        })
        .await?;
    let v = found.structured_content.expect("mem_search 结构化输出");
    assert_eq!(v.as_array().unwrap().len(), 4);

    // 纯星 `*` → 工具错误（invalid_params，不是 panic / 空结果）
    let bad = client
        .call_tool(CallToolRequestParam {
            name: "mem_search".into(),
            arguments: args(serde_json::json!({"query": "级联", "scope": "*"})),
        })
        .await;
    assert!(bad.is_err(), "纯星应回工具错误：{bad:?}");

    client.cancel().await?;
    server_handle.await??;
    Ok(())
}
