//! The `documentAsText` query over the demo project and a few shared scenarios.
//! Each project, with its commands applied, is written as document text and
//! compared with its golden under `fixtures/text-view/`. Set `UPDATE_TEXT_VIEW=1`
//! to rewrite them.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};

const SCENARIOS: &[&str] = &[
    "repeat-zone-created",
    "simulation-zone-created",
    "group-selection-builds-interface",
    "zone-nested-link-valid",
    "connect-keeps-every-operand",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn scenario_model(name: &str) -> GraphModel {
    let path = repo_root().join(format!("fixtures/scenarios/{name}.json"));
    let scenario: Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}")))
            .expect("the scenario is JSON");
    let project = GraphProject::from_json(&scenario["project"].to_string()).expect("it loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    for command in scenario["commands"].as_array().expect("commands") {
        let command: Command = serde_json::from_value(command.clone()).expect("a command");
        model.apply(&command).expect("the command applies");
    }
    model
}

fn demo_model() -> GraphModel {
    let path = repo_root().join("fixtures/perf/demo.json");
    let text = fs::read_to_string(path).expect("the demo is there");
    let project = GraphProject::from_json(&text).expect("the demo loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

/// A project's root document as text.
pub fn document_text(model: &GraphModel) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("parses");
    model.query(&query).expect("answers")["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

fn cases() -> Vec<(String, GraphModel)> {
    let mut cases = vec![("demo".to_owned(), demo_model())];
    for name in SCENARIOS {
        cases.push(((*name).to_owned(), scenario_model(name)));
    }
    cases
}

#[test]
fn document_texts_match_their_goldens() {
    let update = std::env::var_os("UPDATE_TEXT_VIEW").is_some();
    let dir = repo_root().join("fixtures/text-view");
    let mut problems = Vec::new();
    for (name, model) in cases() {
        let text = document_text(&model);
        let golden = dir.join(format!("{name}.txt"));
        if update {
            fs::create_dir_all(&dir).expect("the directory can be made");
            fs::write(&golden, &text).expect("the golden is written");
            continue;
        }
        match fs::read_to_string(&golden) {
            Ok(expected) if expected == text => {}
            Ok(_) => problems.push(format!("{name} differs from its golden")),
            Err(_) => problems.push(format!("{name} has no golden")),
        }
    }
    assert!(
        problems.is_empty(),
        "{}; run with UPDATE_TEXT_VIEW=1 to regenerate",
        problems.join("; ")
    );
}

#[test]
fn the_document_text_is_the_same_every_time() {
    let model = demo_model();
    assert_eq!(document_text(&model), document_text(&model));
}

fn apply_json(model: &mut GraphModel, command: Value) -> Result<(), String> {
    let command: Command = serde_json::from_value(command).expect("a command");
    model.apply(&command).map(|_| ()).map_err(|e| e.to_string())
}

fn first_node_of(model: &GraphModel, node_type: &str) -> String {
    model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == node_type)
        .unwrap_or_else(|| panic!("the demo has a {node_type}"))
        .id
        .clone()
}

#[test]
fn a_named_node_prints_under_its_name() {
    let mut model = demo_model();
    let node = first_node_of(&model, "sample-texture");
    apply_json(
        &mut model,
        json!({ "kind": "setNodeName", "args": { "nodeId": node, "name": "picked_texture" } }),
    )
    .expect("the name is taken once");
    assert!(
        document_text(&model).contains("let picked_texture = "),
        "the named node is written under its name"
    );
}

#[test]
fn a_name_is_unique_in_its_document_and_a_text_name() {
    let mut model = demo_model();
    let first = first_node_of(&model, "sample-texture");
    let second = model
        .project()
        .root()
        .nodes()
        .iter()
        .filter(|n| n.node_type == "sample-texture")
        .map(|n| n.id.clone())
        .find(|id| *id != first)
        .expect("the demo has two sample textures");
    apply_json(
        &mut model,
        json!({ "kind": "setNodeName", "args": { "nodeId": first, "name": "tex" } }),
    )
    .expect("the first takes the name");
    let clash = apply_json(
        &mut model,
        json!({ "kind": "setNodeName", "args": { "nodeId": second, "name": "tex" } }),
    );
    assert!(clash.is_err(), "a second node can't take \"tex\"");
    for bad in ["_tex", "Tex", "let", "f32", "two words", "1st"] {
        let refused = apply_json(
            &mut model,
            json!({ "kind": "setNodeName", "args": { "nodeId": second, "name": bad } }),
        );
        assert!(refused.is_err(), "\"{bad}\" is refused as a name");
    }
}

#[test]
fn adding_a_node_leaves_the_handles_of_the_others_unless_one_collides() {
    let before = demo_model();
    let text_before = document_text(&before);
    let mut after = demo_model();
    apply_json(
        &mut after,
        json!({ "kind": "addNode", "args": { "nodeType": "time", "position": { "x": 0, "y": 0 } } }),
    )
    .expect("the node is added");
    let text_after = document_text(&after);
    let handles = |text: &str| -> std::collections::BTreeSet<String> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| w.len() >= 3 && w.len() <= 4 && w.starts_with('_'))
            .map(str::to_owned)
            .collect()
    };
    let kept = handles(&text_before)
        .intersection(&handles(&text_after))
        .count();
    assert!(
        kept + 1 >= handles(&text_before).len(),
        "one new node changes at most one existing handle"
    );
}
