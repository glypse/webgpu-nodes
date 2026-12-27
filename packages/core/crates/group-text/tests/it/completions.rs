//! Completions in each context: the callable names at a statement or value, the
//! sockets inside a call, the variants after an enum socket's `=`, the names in scope, and
//! the groups of the project.

use std::fs;
use std::path::Path;

use group_text::complete::{Kind, byte_offset, complete};
use group_text::edit::compile;
use serde_json::{Value, json};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};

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

/// Completes with the cursor at the end of `text`.
fn at_end(model: &GraphModel, text: &str) -> Vec<group_text::complete::Completion> {
    complete(text, text.len(), model, &[])
}

fn labels_of(items: &[group_text::complete::Completion], kind: Kind) -> Vec<String> {
    items
        .iter()
        .filter(|c| c.kind == kind)
        .map(|c| c.label.clone())
        .collect()
}

#[test]
fn a_statement_offers_node_and_library_group_names_with_signatures() {
    let model = scenario();
    let items = at_end(&model, "let k = time().seconds\n");
    let nodes = labels_of(&items, Kind::Node);
    assert!(nodes.contains(&"mul".to_owned()), "{nodes:?}");
    let mul = items.iter().find(|c| c.label == "mul").expect("mul");
    assert!(
        mul.detail.as_deref().is_some_and(|d| d.contains('(')),
        "{mul:?}"
    );
    assert!(
        !labels_of(&items, Kind::Group).is_empty(),
        "library groups are offered"
    );
}

#[test]
fn a_call_offers_the_sockets_of_the_called_node() {
    let model = scenario();
    let items = at_end(&model, "frag_output(");
    let sockets = labels_of(&items, Kind::Socket);
    assert!(sockets.contains(&"color".to_owned()), "{sockets:?}");
}

#[test]
fn after_an_enum_sockets_equals_sign_the_variants_are_offered() {
    let model = scenario();
    let items = at_end(&model, "let c = color_ramp(space = ");
    let variants: Vec<&group_text::complete::Completion> =
        items.iter().filter(|c| c.kind == Kind::Variant).collect();
    assert!(!variants.is_empty(), "{items:?}");
    assert!(
        items.iter().all(|c| c.kind == Kind::Variant),
        "only variants: {items:?}"
    );
}

#[test]
fn a_value_offers_the_names_in_scope_and_the_document_s_nodes() {
    let model = scenario();
    let items = at_end(&model, "let a = time().seconds\nlet k = ");
    let names = labels_of(&items, Kind::Name);
    assert!(names.contains(&"a".to_owned()), "{names:?}");
    assert!(
        names.len() > 1,
        "the document's node names and handles are offered too: {names:?}"
    );
}

#[test]
fn a_comment_or_a_member_access_offers_nothing() {
    let model = scenario();
    assert!(at_end(&model, "// mul").is_empty());
    assert!(at_end(&model, "let k = time().").is_empty());
}

#[test]
fn offsets_count_utf16_units() {
    let text = "a\u{1F600}b";
    assert_eq!(byte_offset(text, 1), Some(1));
    assert_eq!(byte_offset(text, 2), None, "inside the surrogate pair");
    assert_eq!(byte_offset(text, 4), Some(text.len()));
    assert_eq!(byte_offset(text, 5), None);
}

const SUM: &str = "group my-sum \"My Sum\" {\n  in a: f32\n  in b: f32\n  out total = a + b\n}";
const SCALED: &str =
    "group scaled \"Scaled\" {\n  in x: f32\n  let s = my_sum(a = x, b = 2.0)\n  out y = s\n}";

/// A model with the project's groups `texts`, each written as a group block.
fn project_with(texts: &[&str]) -> GraphModel {
    let mut model = GraphModel::with_ids(GraphProject::default(), IdSource::sequential());
    for text in texts {
        let edit = compile(text, &model, &[]).expect("compiles");
        let command: Command = serde_json::from_value(json!({
            "kind": "batch",
            "args": { "ops": edit.commands, "dryRun": false }
        }))
        .expect("a batch");
        model.apply(&command).expect("applies");
    }
    model
}

#[test]
fn a_statement_offers_the_project_groups_with_signatures() {
    let model = project_with(&[SUM, SCALED]);
    let items = at_end(&model, "let k = ");
    let groups = labels_of(&items, Kind::Group);
    assert!(groups.contains(&"my_sum".to_owned()), "{groups:?}");
    assert!(groups.contains(&"scaled".to_owned()), "{groups:?}");
    let sum = items.iter().find(|c| c.label == "my_sum").expect("my_sum");
    assert!(
        sum.detail.as_deref().is_some_and(|d| d.contains("total")),
        "its signature names its output: {sum:?}"
    );
}

#[test]
fn a_call_of_a_project_group_offers_its_sockets() {
    let model = project_with(&[SUM]);
    let sockets = labels_of(&at_end(&model, "my_sum("), Kind::Socket);
    assert_eq!(
        sockets,
        ["a", "b"].map(str::to_owned).to_vec(),
        "{sockets:?}"
    );
}

#[test]
fn a_group_offers_no_group_that_would_make_a_cycle_with_it() {
    let mut model = project_with(&[SUM, SCALED]);
    group_text::edit::apply("let m = my_sum(a = 1.0, b = 2.0)\n", &mut model, &[])
        .expect("applies");
    let edited_id = model
        .project()
        .root()
        .nodes()
        .iter()
        .find(|n| n.definition_ref() == Some("my-sum"))
        .map(|n| n.id.clone())
        .expect("an instance of my-sum in the root");
    let items = complete("let k = ", 8, &model, &[edited_id]);
    let groups = labels_of(&items, Kind::Group);
    assert!(!groups.contains(&"my_sum".to_owned()), "itself: {groups:?}");
    assert!(
        !groups.contains(&"scaled".to_owned()),
        "calls it: {groups:?}"
    );
}
