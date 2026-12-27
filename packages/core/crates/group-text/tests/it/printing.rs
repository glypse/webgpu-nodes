//! Group text the printer writes for a group with an unlinked output, and for a
//! render whose output has a label: each prints, and builds back to the same text.

use group_text::build;
use serde_json::{Value, json};
use shader_graph::graph::Command;
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::library;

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
        .insert_shared(entry.id.clone(), entry.definition.clone());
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

/// Imports the groups `sources` build into an empty project, and prints each back.
fn imported_texts(sources: &[&str]) -> Vec<String> {
    let entries: Vec<Value> = sources
        .iter()
        .map(|source| {
            let built = build(source).unwrap_or_else(|errors| {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                panic!("{}", lines.join("\n"))
            });
            serde_json::to_value(&built.entries[0]).expect("an entry serialises")
        })
        .collect();
    let project = GraphProject::from_json(
        &json!({ "definitions": { "__root__": { "nodes": [], "edges": [] } } }).to_string(),
    )
    .expect("a project");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let command: Command = serde_json::from_value(
        json!({ "kind": "importGroups", "args": { "files": [{ "groups": entries }] } }),
    )
    .expect("the import parses");
    model.apply(&command).expect("the groups import");
    let keys: Vec<String> = model
        .project()
        .definitions
        .keys()
        .filter(|key| key.as_str() != "__root__" && library::entry_for_ref(key).is_none())
        .cloned()
        .collect();
    keys.iter()
        .map(|key| {
            let query: Query = serde_json::from_value(
                json!({ "kind": "groupAsText", "args": { "reference": key } }),
            )
            .expect("parses");
            let answer: Value =
                serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON");
            answer["source"].as_str().expect("source").to_owned()
        })
        .collect()
}

#[test]
fn an_imported_group_prints_its_category_and_its_own_id_as_its_name() {
    let texts = imported_texts(&[
        "@category(vector)\ngroup my-sum \"Sum\" {\n  in x: f32 \"X\"\n  out y: f32 \"Y\" = x\n}\n",
    ]);
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("@category(vector)"), "{}", texts[0]);
    assert!(texts[0].contains("group my-sum \"Sum\""), "{}", texts[0]);
}

#[test]
fn an_imported_group_whose_id_is_taken_by_another_gets_a_suffix() {
    let texts = imported_texts(&[
        "group my-sum \"Sum\" {\n  in x: f32 \"X\"\n  out y: f32 \"Y\" = x\n}\n",
        "group my-sum \"Other\" {\n  in x: f32 \"X\"\n  out y: f32 \"Y\" = x * 2.0\n}\n",
    ]);
    assert_eq!(texts.len(), 2);
    assert!(
        texts.iter().any(|t| t.contains("group my-sum \"Sum\"")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("group my-sum-2 \"Other\"")),
        "{texts:?}"
    );
}

#[test]
fn an_input_shown_for_several_variants_prints_and_reads_back() {
    let source = "group r \"R\" {\n  in mode: enum { low, mid, high } = low\n  @show_if(mode: mid | high) in a: f32 = 1\n  @show_if(mode == low) in b: f32 = 2\n  out y = a + b\n}\n";
    let first = printed_group(source);
    assert!(first.contains("@show_if(mode: mid | high) in a"), "{first}");
    assert!(first.contains("@show_if(mode == low) in b"), "{first}");
    assert_eq!(printed_group(&first), first);
}

#[test]
fn a_variant_that_falls_back_prints_and_reads_back() {
    let source = "group r \"R\" {\n  in quality: enum { exact, @falls_back_to(exact) auto \"Automatic\" } = auto\n  out y = [1, 2][quality]\n}\n";
    let first = printed_group(source);
    assert!(
        first.contains("enum { exact, @falls_back_to(exact) auto \"Automatic\" } = auto"),
        "{first}"
    );
    assert_eq!(printed_group(&first), first);
}

/// A long chain of single-use nodes prints as several expressions, each within the parser's
/// nesting limit, and the text reads back unchanged.
#[test]
fn a_long_chain_prints_within_the_nesting_limit_and_reads_back() {
    let mut source = String::from("group chain \"Chain\" {\n  in a: f32\n");
    let mut previous = "a".to_owned();
    for i in 0..300 {
        let step = if i % 2 == 0 {
            format!("add({previous}, 0.5)")
        } else {
            format!("{previous} * 0.5 + a")
        };
        source.push_str(&format!("  let n{i} = {step}\n"));
        previous = format!("n{i}");
    }
    source.push_str(&format!("  out y = {previous}\n}}\n"));

    let first = printed_group(&source);
    assert!(build(&first).is_ok(), "{first}");
    let second = printed_group(&first);
    assert_eq!(second, first);
}
