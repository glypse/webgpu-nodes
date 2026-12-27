//! Every document the `documentAsText` query prints parses as group text, and its
//! statements come out as top-level items. The projects are the demo and the
//! scenarios whose goldens live under `fixtures/text-view/`.

use std::fs;
use std::path::Path;

use group_text::ast::{File, Item};
use group_text::parse;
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

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn scenario(name: &str) -> GraphModel {
    let text = fs::read_to_string(root().join(format!("fixtures/scenarios/{name}.json")))
        .expect("the scenario is there");
    let scenario: Value = serde_json::from_str(&text).expect("JSON");
    let project = GraphProject::from_json(&scenario["project"].to_string()).expect("loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    for command in scenario["commands"].as_array().expect("commands") {
        let command: Command = serde_json::from_value(command.clone()).expect("a command");
        model.apply(&command).expect("applies");
    }
    model
}

fn demo() -> GraphModel {
    let text = fs::read_to_string(root().join("fixtures/perf/demo.json")).expect("the demo");
    let project = GraphProject::from_json(&text).expect("loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

fn document_text(model: &GraphModel) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("parses");
    model.query(&query).expect("answers")["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

#[test]
fn printed_documents_parse_back() {
    let mut cases = vec![("demo".to_owned(), demo())];
    for name in SCENARIOS {
        cases.push(((*name).to_owned(), scenario(name)));
    }
    for (name, model) in cases {
        let text = document_text(&model);
        let file: File = match parse(&text) {
            Ok(file) => file,
            Err(errors) => {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                panic!("{name} doesn't parse:\n{}", lines.join("\n"));
            }
        };
        let statements = file
            .items
            .iter()
            .filter(|item| matches!(item, Item::Stmt(_)))
            .count();
        assert!(statements > 0, "{name} has no document statements");
    }
}
