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
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_webgpu-nodes-mcp"));
    // No live bridge: these tests never attach an editor, and the default port may be in use.
    command.args(["--live-port", "0"]);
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
        "export_component",
        "groups_list",
        "groups_export",
        "groups_import",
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
    assert!(
        text.lines().any(|line| line.starts_with("frag_output(")),
        "the sink is a call statement: {text}"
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

#[tokio::test(flavor = "multi_thread")]
async fn export_component_writes_project_bin_element_wrapper_and_manifest() {
    let client = connect().await;
    let opened = call(&client, "project_open", json!({ "path": fixture() })).await;
    assert!(!is_error(&opened), "{}", text_of(&opened));

    let dir = tempfile::tempdir().expect("a temp dir");
    let out = dir.path().join("component");
    let exported = call(
        &client,
        "export_component",
        json!({ "out_dir": out, "name": "solid-shader", "framework": "svelte" }),
    )
    .await;
    assert!(!is_error(&exported), "{}", text_of(&exported));
    for file in ["project.bin", "solid-shader.ts", "manifest.json"] {
        assert!(out.join(file).is_file(), "missing {file}");
    }
    let wrapper = std::fs::read_dir(&out)
        .expect("lists")
        .filter_map(Result::ok)
        .any(|entry| entry.file_name().to_string_lossy().ends_with(".svelte"));
    assert!(wrapper, "no Svelte wrapper in {}", out.display());
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("manifest.json")).expect("reads"))
            .expect("manifest is JSON");
    assert_eq!(manifest["tag"], "solid-shader");

    // project.bin is what the renderer loads: read it and compile its plan.
    let bytes = std::fs::read(out.join("project.bin")).expect("reads project.bin");
    let project = player_wgpu::Project::read(&bytes).expect("project.bin reads");
    match player_wgpu::Renderer::headless() {
        Err(e) => println!("SKIP compile of project.bin: {e}"),
        Ok(mut renderer) => {
            let input = project
                .plan_input(std::collections::HashMap::new())
                .expect("the plan input");
            renderer.compile(input).expect("project.bin compiles");
        }
    }

    let inline = call(
        &client,
        "export_component",
        json!({ "out_dir": dir.path().join("inline"), "name": "solid-shader", "mode": "inline" }),
    )
    .await;
    assert!(is_error(&inline), "inline must be refused");
    assert!(
        text_of(&inline).contains("player:build-inline"),
        "{}",
        text_of(&inline)
    );
    assert!(
        !dir.path().join("inline").exists(),
        "a refused export wrote files"
    );
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn groups_export_import_round_trip_to_catalog() {
    let client = connect().await;
    let opened = call(&client, "project_open", json!({ "path": fixture() })).await;
    assert!(!is_error(&opened), "{}", text_of(&opened));
    let grouped = call(
        &client,
        "graph_apply",
        json!({ "commands": [{ "kind": "groupSelection", "args": { "selected": ["c"] } }] }),
    )
    .await;
    assert!(!is_error(&grouped), "{}", text_of(&grouped));

    let listed = text_of(&call(&client, "groups_list", json!({})).await);
    let id = listed
        .lines()
        .nth(1)
        .and_then(|line| line.split_whitespace().next())
        .expect("a group is listed")
        .to_owned();

    let missing = call(
        &client,
        "groups_export",
        json!({ "groups": ["no-such-group"], "path": "unused.groups" }),
    )
    .await;
    assert!(is_error(&missing), "an unknown group must fail");

    let dir = tempfile::tempdir().expect("a temp dir");
    let bundle = dir.path().join("mine.groups");
    let exported = call(
        &client,
        "groups_export",
        json!({ "groups": [id], "path": bundle }),
    )
    .await;
    assert!(!is_error(&exported), "{}", text_of(&exported));
    let read = text_of(&call(&client, "groups_list", json!({ "path": bundle })).await);
    assert!(read.contains(&id), "{read}");

    // A fresh project, with none of the group in it.
    let reopened = call(&client, "project_open", json!({ "path": fixture() })).await;
    assert!(!is_error(&reopened), "{}", text_of(&reopened));
    let imported = call(&client, "groups_import", json!({ "path": bundle })).await;
    assert!(!is_error(&imported), "{}", text_of(&imported));
    assert!(
        text_of(&imported).contains("imported 1 group(s)"),
        "{}",
        text_of(&imported)
    );

    let listed = text_of(&call(&client, "groups_list", json!({})).await);
    assert!(
        listed.contains(&id),
        "the import brought no group: {listed}"
    );
    let label = listed
        .lines()
        .find(|line| line.starts_with(&id))
        .and_then(|line| line.split('"').nth(1))
        .expect("the group's label")
        .to_owned();
    let found = text_of(
        &call(
            &client,
            "catalog_search",
            json!({ "query": label, "limit": 10 }),
        )
        .await,
    );
    assert!(found.contains(&label) && found.contains("group"), "{found}");
    let undone = text_of(&call(&client, "undo", json!({})).await);
    assert!(undone.starts_with("undid one step"), "{undone}");
    client.cancel().await.expect("stops");
}

const COMPONENT_SUM: &str = r#"import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup(
	{ id: "my-component-sum", label: "Component Sum", category: "vector" },
	(g) => {
		const t = g.typeVariable("t", "T", [types.vec3f, types.f32]);
		const vector = g.input("vector", { type: t, label: "Vector" });
		const dot = g.op("dot", vector, 1);
		g.output("sum", g.widthSwitch(vector, [vector, dot, dot, dot]), {
			type: types.f32,
			label: "Sum",
		});
	},
);
"#;

#[tokio::test(flavor = "multi_thread")]
async fn run_script_defines_component_sum_and_catalog_finds_it() {
    let client = connect().await;
    let opened = call(&client, "project_open", json!({ "path": fixture() })).await;
    assert!(!is_error(&opened), "{}", text_of(&opened));

    let ran = call(&client, "run_script", json!({ "source": COMPONENT_SUM })).await;
    assert!(!is_error(&ran), "{}", text_of(&ran));
    let text = text_of(&ran);
    assert!(text.contains("defined 1 group(s)"), "{text}");
    assert!(
        text.contains("my-component-sum@") && text.contains("\"Component Sum\""),
        "{text}"
    );

    let found = text_of(
        &call(
            &client,
            "catalog_search",
            json!({ "query": "component sum", "limit": 5 }),
        )
        .await,
    );
    assert!(found.contains("my-component-sum"), "{found}");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_script_dry_run_checks_and_changes_nothing() {
    let client = connect().await;
    call(&client, "project_open", json!({ "path": fixture() })).await;
    let dry = call(
        &client,
        "run_script",
        json!({ "source": COMPONENT_SUM, "dry_run": true }),
    )
    .await;
    assert!(!is_error(&dry), "{}", text_of(&dry));
    assert!(text_of(&dry).contains("dry run"), "{}", text_of(&dry));
    let found = text_of(
        &call(
            &client,
            "catalog_search",
            json!({ "query": "component sum", "limit": 5 }),
        )
        .await,
    );
    assert!(!found.contains("my-component-sum"), "{found}");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_script_type_error_names_the_call_and_its_line() {
    let client = connect().await;
    call(&client, "project_open", json!({ "path": fixture() })).await;
    // Line 7 links a vec3 vector to an f32 output: the builder rejects that call.
    let source = r#"import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup(
	{ id: "bad-output", label: "Bad", category: "vector" },
	(g) => {
		const t = g.typeVariable("t", "T", [types.vec3f]);
		const vector = g.input("vector", { type: t, label: "Vector" });
		g.output("sum", vector, { type: types.f32, label: "Sum" });
	},
);
"#;
    let failed = call(&client, "run_script", json!({ "source": source })).await;
    assert!(is_error(&failed), "{}", text_of(&failed));
    let text = text_of(&failed);
    assert!(text.contains("at line 8"), "{text}");
    assert!(text.contains("output"), "the call is named: {text}");
    assert!(text.contains("Nothing was changed"), "{text}");
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_script_stops_an_infinite_loop() {
    let client = connect().await;
    call(&client, "project_open", json!({ "path": fixture() })).await;
    let started = std::time::Instant::now();
    let looped = call(
        &client,
        "run_script",
        json!({ "source": "while (true) {}\n" }),
    )
    .await;
    assert!(is_error(&looped), "{}", text_of(&looped));
    assert!(
        text_of(&looped).contains("ran longer than 5 s"),
        "{}",
        text_of(&looped)
    );
    assert!(started.elapsed().as_secs() < 30);
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_script_refuses_imports_other_than_the_facade() {
    let client = connect().await;
    call(&client, "project_open", json!({ "path": fixture() })).await;
    for source in [
        "import fs from \"fs\";\nconsole.log(fs);\n",
        "const m = await import(\"node:os\");\n",
    ] {
        let refused = call(&client, "run_script", json!({ "source": source })).await;
        assert!(is_error(&refused), "{}", text_of(&refused));
        assert!(
            text_of(&refused).contains("can import only"),
            "{}",
            text_of(&refused)
        );
    }
    client.cancel().await.expect("stops");
}

#[tokio::test(flavor = "multi_thread")]
async fn run_script_instance_with_ref_wires_and_renders() {
    let client = connect().await;
    call(&client, "project_open", json!({ "path": fixture() })).await;
    let source = r#"import { defineGroup, types } from "@webgpu-nodes/groups";

const pass = defineGroup(
	{ id: "my-pass", label: "My Pass", category: "color" },
	(g) => {
		const color = g.input("color", { type: types.vec4f, label: "Color" });
		g.output("color", color, { type: types.vec4f, label: "Color" });
	},
);

console.log("defined", pass.id);
apply([
	{ ref: "pass", kind: "addMenuEntry", args: { entry: { key: "group:" + pass.entry.id }, position: { x: 150, y: 0 } } },
	{ kind: "connect", args: { connection: { source: "c", sourceHandle: "value", target: { ref: "pass" }, targetHandle: "color" } } },
	{ kind: "connect", args: { connection: { source: { ref: "pass" }, sourceHandle: "color", target: "out", targetHandle: "color" } } },
]);
"#;
    let ran = call(&client, "run_script", json!({ "source": source })).await;
    assert!(!is_error(&ran), "{}", text_of(&ran));
    let text = text_of(&ran);
    assert!(text.contains("defined 1 group(s)"), "{text}");
    assert!(text.contains("console:"), "{text}");
    assert!(text.contains("defined my-pass"), "{text}");

    let info = text_of(&call(&client, "project_info", json!({})).await);
    assert!(info.contains("root: 3 nodes"), "{info}");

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
    }
    client.cancel().await.expect("stops");
}
