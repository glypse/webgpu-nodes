//! Completions in each context: the callable names at a statement or value, the
//! sockets inside a call, the variants after an enum socket's `=`, and the names in scope.

use std::fs;
use std::path::Path;

use group_text::complete::{Kind, byte_offset, complete};
use serde_json::Value;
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
