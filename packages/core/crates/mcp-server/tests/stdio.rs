//! Drives `webgpu-nodes-mcp` over stdio, as an MCP client does: open, search,
//! apply, undo, render, save and reopen the fixture project.

use std::path::PathBuf;

use base64::Engine as _;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt, service::RunningService};
use serde_json::{Value, json};

type Client = RunningService<RoleClient, ()>;

async fn connect() -> Client {
    let command = tokio::process::Command::new(env!("CARGO_BIN_EXE_webgpu-nodes-mcp"));
    let transport = TokioChildProcess::new(command).expect("the server starts");
    ().serve(transport).await.expect("the client connects")
}

/// The result as JSON: `{ "isError": bool, "content": [...] }`.
async fn call(client: &Client, name: &str, arguments: Value) -> Value {
    let map = arguments.as_object().cloned().unwrap_or_default();
    let result = client
        .call_tool(CallToolRequestParams::new(name.to_owned()).with_arguments(map))
        .await
        .expect("the call is answered");
    serde_json::to_value(result).expect("the result serialises")
}

fn text_of(result: &Value) -> String {
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_error(result: &Value) -> bool {
    result["isError"].as_bool().unwrap_or(false)
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/solid.json")
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_tools_with_read_only_hints() {
    let client = connect().await;
    let tools = client.list_all_tools().await.expect("lists");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    for expected in [
        "project_open",
        "project_save",
        "project_info",
        "catalog_search",
        "graph_read",
        "graph_apply",
        "undo",
        "redo",
        "render",
        "diagnostics",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    let render = tools.iter().find(|t| t.name == "render").expect("render");
    assert_eq!(
        render.annotations.as_ref().and_then(|a| a.read_only_hint),
        Some(true)
    );
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn open_edit_render_save_reopen() {
    let client = connect().await;
    let opened = call(&client, "project_open", json!({ "path": fixture() })).await;
    assert!(!is_error(&opened), "{}", text_of(&opened));

    let info = text_of(&call(&client, "project_info", json!({})).await);
    assert!(info.contains("root: 2 nodes, 1 links"), "{info}");

    let found = text_of(
        &call(
            &client,
            "catalog_search",
            json!({ "query": "declare", "limit": 5 }),
        )
        .await,
    );
    assert!(
        found.contains("type=declare") && found.contains("out ["),
        "{found}"
    );

    let add = json!([{ "kind": "addNode", "args": { "nodeType": "declare", "position": { "x": 0, "y": 200 } } }]);
    let dry = text_of(
        &call(
            &client,
            "graph_apply",
            json!({ "commands": add, "dry_run": true }),
        )
        .await,
    );
    assert!(dry.starts_with("dry run of 1 command"), "{dry}");
    let still = text_of(&call(&client, "project_info", json!({})).await);
    assert!(
        still.contains("root: 2 nodes"),
        "a dry run changed the project: {still}"
    );

    let applied = call(&client, "graph_apply", json!({ "commands": add })).await;
    assert!(!is_error(&applied), "{}", text_of(&applied));
    assert!(
        text_of(&applied).contains("+1 node(s)"),
        "{}",
        text_of(&applied)
    );
    let text = text_of(&call(&client, "graph_read", json!({})).await);
    assert_eq!(
        text.lines().count(),
        4,
        "a header and one line per node: {text}"
    );
    let page = text_of(&call(&client, "graph_read", json!({ "format": "json" })).await);
    let page: Value = serde_json::from_str(&page).expect("graph_read is JSON");
    assert_eq!(page["nodes"].as_array().map(Vec::len), Some(3));

    let undone = text_of(&call(&client, "undo", json!({})).await);
    assert!(undone.starts_with("undid one step"), "{undone}");
    let page: Value = serde_json::from_str(&text_of(
        &call(&client, "graph_read", json!({ "format": "json" })).await,
    ))
    .expect("JSON");
    assert_eq!(page["nodes"].as_array().map(Vec::len), Some(2));
    call(&client, "redo", json!({})).await;

    let bad = call(
        &client,
        "graph_apply",
        json!({ "commands": [{ "kind": "noSuchCommand", "args": {} }] }),
    )
    .await;
    assert!(is_error(&bad), "an unknown command must fail");
    assert!(
        text_of(&bad).contains("op 0 (noSuchCommand) failed"),
        "{}",
        text_of(&bad)
    );

    let named = call(
        &client,
        "graph_apply",
        json!({ "commands": [
            { "ref": "extra", "kind": "addNode", "args": { "nodeType": "declare", "position": { "x": 0, "y": 400 } } },
            { "kind": "connect", "args": { "connection": {
                "source": { "ref": "extra" }, "sourceHandle": "value",
                "target": "out", "targetHandle": "color" } } }
        ] }),
    )
    .await;
    assert!(!is_error(&named), "{}", text_of(&named));
    assert!(
        text_of(&named).contains("refs: extra="),
        "{}",
        text_of(&named)
    );
    let undone = text_of(&call(&client, "undo", json!({})).await);
    assert!(undone.starts_with("undid one step"), "{undone}");

    let render = call(
        &client,
        "render",
        json!({ "time": 0.0, "width": 16, "height": 16 }),
    )
    .await;
    if is_error(&render) && text_of(&render).contains("GPU adapter") {
        println!("SKIP render: {}", text_of(&render));
    } else {
        assert!(!is_error(&render), "{}", text_of(&render));
        let image = render["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["type"] == "image")
            .expect("an image block");
        let png = base64::engine::general_purpose::STANDARD
            .decode(image["data"].as_str().expect("data"))
            .expect("base64");
        let decoded = image::load_from_memory(&png).expect("a PNG").to_rgba8();
        assert_eq!(decoded.dimensions(), (16, 16));
        let pixel = decoded.get_pixel(0, 0).0;
        // The declared linear values (0.2, 0.4, 0.6) presented as sRGB.
        for (got, want) in pixel.iter().zip([124u8, 170, 203, 255]) {
            assert!(
                (i32::from(*got) - i32::from(want)).abs() <= 2,
                "pixel {pixel:?}"
            );
        }
    }

    let dir = tempfile::tempdir().expect("a temp dir");
    let bundle = dir.path().join("out.wgnodes");
    let saved = call(&client, "project_save", json!({ "path": bundle })).await;
    assert!(!is_error(&saved), "{}", text_of(&saved));
    let json_path = dir.path().join("out.json");
    assert!(!is_error(
        &call(&client, "project_save", json!({ "path": json_path })).await
    ));

    for path in [&bundle, &json_path] {
        let reopened = call(&client, "project_open", json!({ "path": path })).await;
        assert!(!is_error(&reopened), "{}", text_of(&reopened));
        let info = text_of(&call(&client, "project_info", json!({})).await);
        assert!(info.contains("root: 3 nodes, 1 links"), "{info}");
    }
    let diagnostics = text_of(&call(&client, "diagnostics", json!({})).await);
    let problems: Value = serde_json::from_str(&diagnostics).expect("diagnostics is JSON");
    assert!(
        problems
            .as_array()
            .is_some_and(|list| list.iter().all(|p| p["severity"] != "error")),
        "{diagnostics}"
    );
    client.cancel().await.expect("stops");
}
