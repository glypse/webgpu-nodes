//! The `diagnostics` query: what the core reports for a project, the codes it
//! uses, and how the path scope and the asset files narrow it.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shader_graph::codegen::ShaderOptions;
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn model_of(path: &str) -> GraphModel {
    let text = fs::read_to_string(repo_root().join(path))
        .unwrap_or_else(|e| panic!("{path} can't be read: {e}"));
    let project = GraphProject::from_json(&text).unwrap_or_else(|e| panic!("{path}: {e:?}"));
    GraphModel::with_ids(project, IdSource::sequential())
}

/// A model of a project JSON given inline. The loader checks the file's
/// structure, not its types or sockets, so a graph that breaks those loads.
fn model_of_json(project: Value) -> GraphModel {
    let project = GraphProject::from_json(&project.to_string()).expect("the project loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

fn diagnostics(model: &GraphModel, args: Value) -> Vec<Value> {
    let query = json!({ "kind": "diagnostics", "args": args });
    let query: Query = serde_json::from_value(query).expect("the query parses");
    model
        .query(&query)
        .expect("the query answers")
        .as_array()
        .expect("the answer is a list")
        .clone()
}

fn codes(found: &[Value]) -> Vec<String> {
    found
        .iter()
        .map(|d| d["code"].as_str().expect("a code").to_owned())
        .collect()
}

/// A root whose `declare` node outputs a vec4 and feeds a node that takes an f32.
fn vec4_into_scalar() -> Value {
    json!({
        "definitions": {
            "__root__": {
                "nodes": [
                    { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
                    { "id": "c", "type": "declare", "data": { "types": { "declare": "vec4f" } }, "position": { "x": 0, "y": 0 } },
                    { "id": "s", "type": "sin", "data": { "types": { "e": "f32" } }, "position": { "x": 0, "y": 0 } }
                ],
                "edges": [
                    { "id": "e1", "source": "c", "target": "s", "sourceHandle": "value", "targetHandle": "e" },
                    { "id": "e2", "source": "s", "target": "out", "sourceHandle": "result", "targetHandle": "color" }
                ]
            }
        },
        "settings": {
            "canvas": { "width": 16, "height": 16, "followPreview": false },
            "timing": { "fps": 60, "realtime": true },
            "colorSpace": "srgb"
        },
        "assets": []
    })
}

#[test]
fn a_compatible_project_reports_nothing_for_a_renderer() {
    let model = model_of("fixtures/compatibility/compatible/project.json");
    let found = diagnostics(&model, json!({}));
    assert!(
        found.iter().all(|d| d["renderer"].is_null()),
        "a compatible project reports no renderer problem: {found:?}"
    );
}

#[test]
fn a_renderer_that_cannot_run_a_node_is_named_with_the_node() {
    let model = model_of("fixtures/compatibility/color-targets/project.json");
    let found = diagnostics(&model, json!({}));
    let problem = found
        .iter()
        .find(|d| d["code"] == "color-targets")
        .unwrap_or_else(|| panic!("no color-targets diagnostic: {found:?}"));
    assert_eq!(problem["severity"], "warning");
    assert_eq!(problem["renderer"], "webgl2");
    assert_eq!(problem["nodeId"], "drawn");
    assert_eq!(problem["path"], json!([]));
}

#[test]
fn a_link_whose_type_does_not_fit_is_an_error() {
    let model = model_of_json(vec4_into_scalar());
    let found = diagnostics(&model, json!({}));
    let problem = found
        .iter()
        .find(|d| d["code"] == "link-type-mismatch")
        .unwrap_or_else(|| panic!("no link-type-mismatch diagnostic: {found:?}"));
    assert_eq!(problem["severity"], "error");
    let edge = model
        .project()
        .root()
        .edges()
        .iter()
        .find(|e| e.target == "s")
        .expect("the link");
    assert_eq!(problem["edgeId"], edge.id.as_str());
    assert_eq!(problem["nodeId"], "s");
    assert_eq!(problem["socket"], "e");
}

#[test]
fn a_link_to_a_socket_the_node_lacks_is_a_warning() {
    let mut project = vec4_into_scalar();
    project["definitions"]["__root__"]["edges"][0]["targetHandle"] = json!("nope");
    let model = model_of_json(project);
    let found = diagnostics(&model, json!({}));
    let problem = found
        .iter()
        .find(|d| d["code"] == "link-socket-missing")
        .unwrap_or_else(|| panic!("no link-socket-missing diagnostic: {found:?}"));
    assert_eq!(problem["severity"], "warning");
    assert!(problem["edgeId"].is_string());
    assert_eq!(problem["nodeId"], "s");
    assert_eq!(problem["socket"], "nope");
}

#[test]
fn an_image_whose_file_is_missing_is_reported_at_its_node() {
    let model = model_of("fixtures/gpu/flow-noise/project.json");
    let none = diagnostics(&model, json!({ "withFile": [] }));
    let missing: Vec<&Value> = none
        .iter()
        .filter(|d| d["code"] == "asset-file-missing")
        .collect();
    assert_eq!(missing.len(), 2, "both images lack a file: {none:?}");
    assert!(missing.iter().all(|d| d["severity"] == "warning"));
    assert!(missing.iter().all(|d| d["nodeId"].is_string()));

    let all = diagnostics(&model, json!({ "withFile": ["previous", "current"] }));
    assert!(
        !codes(&all).iter().any(|c| c.starts_with("asset-")),
        "files present, nothing to report: {all:?}"
    );
}

#[test]
fn without_a_list_of_files_no_file_is_reported_missing() {
    let model = model_of("fixtures/gpu/flow-noise/project.json");
    let found = diagnostics(&model, json!({}));
    assert!(
        !codes(&found).iter().any(|c| c == "asset-file-missing"),
        "the caller can't tell which files exist: {found:?}"
    );
}

#[test]
fn the_path_keeps_only_the_problems_inside_it() {
    let model = model_of("fixtures/compatibility/color-targets/project.json");
    let whole = diagnostics(&model, json!({}));
    assert!(!whole.is_empty());
    let elsewhere = diagnostics(&model, json!({ "path": ["not-a-group"] }));
    assert!(
        elsewhere.is_empty(),
        "a problem at the root is outside another group: {elsewhere:?}"
    );
}

#[test]
fn every_code_is_kebab_case() {
    let projects = [
        "fixtures/compatibility/color-targets/project.json",
        "fixtures/compatibility/wgsl-builtin/project.json",
        "fixtures/compatibility/editor-only/project.json",
        "fixtures/gpu/flow-noise/project.json",
    ];
    for path in projects {
        for problem in diagnostics(&model_of(path), json!({ "withFile": [] })) {
            let code = problem["code"].as_str().expect("a code");
            assert!(
                code.split('-').all(|part| {
                    !part.is_empty()
                        && part
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                }),
                "{path}: {code} is not kebab-case"
            );
        }
    }
}

fn link_type_mismatches(model: &GraphModel) -> Vec<Value> {
    diagnostics(model, json!({}))
        .into_iter()
        .filter(|d| d["code"] == "link-type-mismatch")
        .collect()
}

#[test]
fn the_perf_demos_report_no_link_type_mismatch() {
    let projects = [
        "fixtures/perf/demo.json",
        "fixtures/perf/large.json",
        "fixtures/gpu/perf-demo/project.json",
        "fixtures/gpu/perf-large/project.json",
    ];
    for path in projects {
        let found = link_type_mismatches(&model_of(path));
        assert!(found.is_empty(), "{path}: {found:?}");
    }
}

/// A vec2f declare feeding the x of a vec4f declare: the component takes a scalar.
fn vector_into_declare_component() -> Value {
    json!({
        "definitions": {
            "__root__": {
                "nodes": [
                    { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
                    { "id": "src", "type": "declare", "data": { "types": { "declare": "vec2f" }, "values": { "x": 0.5, "y": 0.25 } }, "position": { "x": 0, "y": 0 } },
                    { "id": "c", "type": "declare", "data": { "types": { "declare": "vec4f" } }, "position": { "x": 0, "y": 0 } }
                ],
                "edges": [
                    { "id": "e1", "source": "src", "target": "c", "sourceHandle": "value", "targetHandle": "x" },
                    { "id": "e2", "source": "c", "target": "out", "sourceHandle": "value", "targetHandle": "color" }
                ]
            }
        },
        "settings": {
            "canvas": { "width": 16, "height": 16, "followPreview": false },
            "timing": { "fps": 60, "realtime": true },
            "colorSpace": "srgb"
        },
        "assets": []
    })
}

#[test]
fn a_vector_into_a_declare_scalar_socket_is_a_link_type_mismatch() {
    let model = model_of_json(vector_into_declare_component());
    let found = link_type_mismatches(&model);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["nodeId"], "c");
    assert_eq!(found[0]["socket"], "x");
}

#[test]
fn a_vector_into_a_declare_scalar_socket_is_a_codegen_error() {
    let model = model_of_json(vector_into_declare_component());
    let Err(error) = model.render_plan(&ShaderOptions::default()) else {
        panic!("the shader generates");
    };
    let message = format!("{error:?}");
    assert!(
        message.contains("takes a scalar") && message.contains("vec2f"),
        "{message}"
    );
}

#[test]
fn the_color_targets_fixture_links_only_valid_sockets() {
    let model = model_of("fixtures/compatibility/color-targets/project.json");
    assert!(link_type_mismatches(&model).is_empty());
    assert!(
        model.render_plan(&ShaderOptions::default()).is_ok(),
        "the fixture generates"
    );
}

#[test]
fn every_standard_library_group_has_no_link_type_mismatch() {
    // Diagnostics only check the documents the root reaches, so the root
    // places one node of every library group.
    let nodes: Vec<Value> = shader_graph::library::entries()
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            json!({
                "id": format!("g{i}"),
                "type": "node-group",
                "data": {},
                "position": { "x": 0, "y": 0 },
                "group": { "definitionRef": entry.reference, "locked": true }
            })
        })
        .collect();
    let root = json!({
        "definitions": { "__root__": { "nodes": nodes, "edges": [] } },
        "settings": {
            "canvas": { "width": 16, "height": 16, "followPreview": false },
            "timing": { "fps": 60, "realtime": true },
            "colorSpace": "srgb"
        },
        "assets": []
    });
    let mut project = GraphProject::from_json(&root.to_string()).expect("the project loads");
    shader_graph::library::register(&mut project);
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let found: Vec<String> = link_type_mismatches(&model)
        .iter()
        .map(|d| format!("{} {} {}", d["path"], d["nodeId"], d["message"]))
        .collect();
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn a_vector_into_a_declare_scalar_socket_is_an_error_where_values_are_uniforms() {
    let model = model_of_json(vector_into_declare_component());
    let options = ShaderOptions {
        uniform_scopes: vec!["__root__".to_owned()],
        ..ShaderOptions::default()
    };
    let Err(error) = model.render_plan(&options) else {
        panic!("the shader generates");
    };
    assert!(format!("{error:?}").contains("takes a scalar"), "{error:?}");
}
