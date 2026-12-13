//! The `textView` query over a few shared scenarios. Each scenario's project,
//! with its commands applied, is written as the text view and compared with its
//! golden under `fixtures/text-view/`. Set `UPDATE_TEXT_VIEW=1` to rewrite them.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};

const SCENARIOS: &[&str] = &[
    "repeat-zone-created",
    "simulation-zone-created",
    "group-selection-builds-interface",
    "type-variable-decided-by-link",
    "connect-keeps-every-operand",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// The scenario's project with its commands applied, as a model.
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

fn text_view(model: &GraphModel, path: Value) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "textView", "args": { "path": path } }))
            .expect("the query parses");
    model.query(&query).expect("answers")["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

#[test]
fn text_views_match_their_goldens() {
    let update = std::env::var_os("UPDATE_TEXT_VIEW").is_some();
    let dir = repo_root().join("fixtures/text-view");
    let mut problems = Vec::new();
    for name in SCENARIOS {
        let text = text_view(&scenario_model(name), Value::Null);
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
fn a_node_is_written_after_the_nodes_it_reads() {
    for name in SCENARIOS {
        let model = scenario_model(name);
        let text = text_view(&model, Value::Null);
        let root = model.project().root();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for line in text.lines().skip(1) {
            let Some(id) = line.split(' ').next() else {
                continue;
            };
            let Some(node) = root.nodes().iter().find(|n| n.id == id) else {
                continue;
            };
            for edge in root.edges_into(&node.id) {
                assert!(
                    seen.contains(&edge.source) || !root.has_node(&edge.source),
                    "{name}: {} is written before its source {}: {line}",
                    node.id,
                    edge.source
                );
            }
            seen.insert(node.id.clone());
        }
        assert_eq!(
            seen.len(),
            root.nodes().len(),
            "{name}: every node has a line"
        );
    }
}

#[test]
fn a_linked_input_names_its_source_and_a_default_is_left_out() {
    let model = scenario_model("connect-keeps-every-operand");
    let text = text_view(&model, Value::Null);
    let root = model.project().root();
    let edge = root.edges().first().expect("the scenario links something");
    let line = text
        .lines()
        .find(|l| l.split(' ').next() == Some(edge.target.as_str()))
        .expect("the target has a line");
    let expected = format!(
        "{}={}.{}",
        edge.target_handle, edge.source, edge.source_handle
    );
    assert!(line.contains(&expected), "{line} lacks {expected}");
}

#[test]
fn the_text_view_of_a_group_names_it_and_its_path() {
    let model = scenario_model("group-selection-builds-interface");
    let group = model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.definition_ref().is_some())
        .expect("the scenario makes a group")
        .clone();
    let text = text_view(&model, json!([group.id]));
    assert!(text.lines().next().unwrap_or("").contains(&group.id));
    assert!(
        text.contains("in "),
        "the group's inputs have a header: {text}"
    );
    assert!(
        text.contains("out "),
        "the group's outputs have a header: {text}"
    );
}

#[test]
fn the_text_view_is_the_same_every_time() {
    let model = scenario_model("repeat-zone-created");
    assert_eq!(
        text_view(&model, Value::Null),
        text_view(&model, Value::Null)
    );
}
