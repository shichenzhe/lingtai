//! rmcp 协议层冒烟（in-process，duplex 字节流与 stdio 同构）：
//! list_tools 4 个固定工具名 + mem_add → mem_search 往返 + 错误路径不 panic。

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
    });
    let server = MemServer::new(backend, "personal:hjx");

    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        server.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // 四个工具名固定（跨任务契约）
    let tools = client.list_tools(Default::default()).await?;
    let mut names: Vec<String> = tools.tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec!["mem_add", "mem_capture", "mem_get", "mem_search"]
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
