//! Fixture scenarios whose documents once didn't print. Each prints the construct
//! it's about, checks clean, and applies back as a no-op.

use std::fs;
use std::path::Path;

use group_text::edit::{apply, check, compile};
use serde_json::{Value, json};
use shader_graph::graph::queries::{Query, project_json_text};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};

fn scenario_model(name: &str) -> GraphModel {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures/scenarios")
        .join(format!("{name}.json"));
    let scenario: Value =
        serde_json::from_str(&fs::read_to_string(path).expect("the scenario")).expect("JSON");
    let project = GraphProject::from_json(&scenario["project"].to_string()).expect("the project");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    for command in scenario["commands"].as_array().expect("commands") {
        let command: Command = serde_json::from_value(command.clone()).expect("a command");
        model.apply(&command).expect("the command applies");
    }
    model
}

fn document_text(model: &GraphModel) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("a query");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON");
    answer["text"].as_str().expect("text").to_owned()
}

/// Prints the model, checks the text, and applies it as a no-op. Returns the text.
fn assert_round_trips(model: &mut GraphModel) -> String {
    let text = document_text(model);
    let checked = check(&text, model, &[]);
    let errors: Vec<String> = checked.errors.iter().map(ToString::to_string).collect();
    assert!(errors.is_empty(), "check:\n{}\n{text}", errors.join("\n"));
    let before = project_json_text(model).expect("saves");
    let edit = compile(&text, model, &[]).unwrap_or_else(|_| panic!("compiles:\n{text}"));
    let changing: Vec<&Value> = edit
        .commands
        .iter()
        .filter(|c| c["kind"] != "jumpToPath")
        .collect();
    assert!(changing.is_empty(), "commands: {changing:?}\n{text}");
    apply(&text, model, &[]).unwrap_or_else(|e| panic!("apply: {e:?}\n{text}"));
    assert_eq!(project_json_text(model).expect("saves"), before);
    assert_eq!(document_text(model), text);
    text
}

#[test]
fn custom_wgsl_leaves_an_unlinked_input_out_of_its_call() {
    let mut model = scenario_model("custom-socket-retype-drops-link");
    let text = assert_round_trips(&mut model);
    assert!(text.contains("wgsl() -> (color: vec3f)"), "{text}");
}

#[test]
fn a_frame_without_a_label_prints_as_frame_braces() {
    let mut model = scenario_model("frame-holds-and-releases-nodes");
    let text = assert_round_trips(&mut model);
    assert!(text.contains("\nframe {\n"), "{text}");
    assert!(!text.contains("frame \"\""), "{text}");
}

#[test]
fn an_index_switch_with_no_index_prints_the_default_index() {
    let mut model = scenario_model("index-switch-cases-drop-links");
    let text = assert_round_trips(&mut model);
    assert!(text.contains("[0][0]"), "{text}");
}

#[test]
fn a_type_variable_keyed_by_id_prints_by_its_name() {
    let mut model = scenario_model("type-variable-decided-by-link");
    let text = assert_round_trips(&mut model);
    assert!(text.contains("type T = f32 | vec2f"), "{text}");
}

#[test]
fn a_zone_item_without_initial_or_next_value_prints_and_reads_back() {
    let mut model = scenario_model("zone-items-add-retype-remove");
    let text = assert_round_trips(&mut model);
    assert!(text.contains("state position: vec3f\n"), "{text}");
}
