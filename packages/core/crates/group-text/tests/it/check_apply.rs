//! `check` reports where a text fails without changing the model; `apply` takes
//! a text that compiles as one undo step and changes nothing when it doesn't.

use std::fs;
use std::path::Path;

use group_text::edit::{ApplyError, apply, check};
use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn scenario() -> GraphModel {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text = fs::read_to_string(root.join("fixtures/scenarios/connect-keeps-every-operand.json"))
        .expect("the scenario");
    let scenario: Value = serde_json::from_str(&text).expect("JSON");
    GraphModel::with_ids(
        GraphProject::from_json(&scenario["project"].to_string()).expect("loads"),
        IdSource::sequential(),
    )
}

fn printed(model: &GraphModel) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("parses");
    model.query(&query).expect("answers")["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

#[test]
fn check_points_at_the_line_and_column_of_each_error() {
    let model = scenario();
    let before = printed(&model);
    let text = "let k = mul(time().seconds, 2.0)\nfrag_output(colr = k)\nlet j = bogus_node()";
    let found = check(text, &model, &[]);
    let at: Vec<(u32, u32, &str)> = found
        .errors
        .iter()
        .map(|e| (e.line, e.column, e.code.as_str()))
        .collect();
    assert_eq!(
        at,
        vec![(2, 13, "unknown-socket"), (3, 9, "unknown-node")],
        "{:?}",
        found.errors
    );
    assert_eq!(printed(&model), before, "check changes nothing");
}

#[test]
fn check_of_a_text_that_compiles_has_no_errors_and_its_notes() {
    let model = scenario();
    let found = check(
        "let k = mul(time().seconds, 2.0)\nfrag_output(color = k)",
        &model,
        &[],
    );
    assert!(found.errors.is_empty(), "{:?}", found.errors);
}

#[test]
fn apply_is_one_undo_step_that_undoes_to_the_printed_text() {
    let mut model = scenario();
    let before = printed(&model);
    let steps = model.history_counts().undo;
    let text = "let k = mul(time().seconds, 2.0)\nfrag_output(color = k)";
    let applied = apply(text, &mut model, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(
        applied.report.added.contains(&"k".to_owned()),
        "{:?}",
        applied.report
    );
    assert_eq!(model.history_counts().undo, steps + 1, "one undo step");
    assert_ne!(printed(&model), before);

    assert!(model.undo());
    assert_eq!(printed(&model), before);
}

#[test]
fn a_text_with_an_error_applies_nothing() {
    let mut model = scenario();
    let before = printed(&model);
    let steps = model.history_counts().undo;
    let text = "let k = mul(time().seconds, 2.0)\nfrag_output(colr = k)";
    match apply(text, &mut model, &[]) {
        Err(ApplyError::Text(errors)) => assert_eq!(errors.len(), 1, "{errors:?}"),
        Err(ApplyError::Command(error)) => panic!("expected text errors, got {error}"),
        Ok(_) => panic!("expected text errors"),
    }
    assert_eq!(printed(&model), before);
    assert_eq!(model.history_counts().undo, steps);
}

#[test]
fn a_path_that_is_not_a_group_is_refused_without_change() {
    let mut model = scenario();
    let before = printed(&model);
    let path = vec!["no-such-group".to_owned()];
    assert!(apply("let k = time().seconds", &mut model, &path).is_err());
    assert_eq!(printed(&model), before);
}
