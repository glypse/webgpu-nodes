//! Group text the printer writes for a group with an unlinked output, and for a
//! render whose output has a label: each prints, and builds back to the same text.

use group_text::build;
use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn printed_group(source: &str) -> String {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{}", lines.join("\n"))
    });
    let entry = &built.entries[0];
    let mut project = GraphProject::from_json(
        &json!({ "definitions": { "__root__": { "nodes": [], "edges": [] } } }).to_string(),
    )
    .expect("a project");
    project
        .definitions
        .insert(entry.id.clone(), entry.definition.clone());
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": entry.id } }))
            .expect("parses");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON");
    answer["source"].as_str().expect("source").to_owned()
}

#[test]
fn an_unlinked_output_prints_without_a_value_and_reads_back() {
    let first = printed_group("group r \"R\" {\n  in a: f32\n  out x: f32\n  out y = a\n}\n");
    assert!(first.contains("out x: f32\n"), "{first}");
    assert!(!first.contains("out x: f32 ="), "{first}");
    let second = printed_group(&first);
    assert_eq!(second, first);
}

#[test]
fn a_render_output_label_prints_and_reads_back() {
    let source = "group r \"R\" {\n  in a: vec4f\n  let pic = render @size(scale(1)) {\n    out picture \"Picture\" = a\n  }\n  out y = pic.picture\n}\n";
    let first = printed_group(source);
    assert!(first.contains("out picture \"Picture\" = "), "{first}");
    let second = printed_group(&first);
    assert_eq!(second, first);
}
