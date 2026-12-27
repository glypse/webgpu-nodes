//! A check holds only the library documents its block reaches, and reports only the block's
//! own problems. This compares each such check with the whole-library check, which holds the
//! whole library and reports every document's problems: over the library's own groups as
//! project groups, the demo's document, and texts with errors.

use std::fs;

use group_builder::set_whole_library_checks;
use group_text::analysis::Analysis;
use serde_json::{Value, json};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::library;

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// The model of the demo project, which holds the whole library as the editor's does.
fn demo() -> GraphModel {
    let text = fs::read_to_string(root().join("fixtures/perf/demo.json")).expect("the demo");
    let project = GraphProject::from_json(&text).expect("loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

/// A group as group text, as the editor's Code pane would hold it.
fn group_text(model: &GraphModel, reference: &str) -> String {
    let query = json!({ "kind": "groupAsText", "args": { "reference": reference } });
    let query = serde_json::from_value(query).expect("a query");
    let value: Value = model.query(&query).expect("answers");
    value["source"].as_str().expect("source").to_owned()
}

fn document_text(model: &GraphModel) -> String {
    let query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("a query");
    let value: Value = model.query(&query).expect("answers");
    value["text"].as_str().expect("text").to_owned()
}

fn check(text: &str, model: &GraphModel) -> Vec<String> {
    Analysis::analyze_in_project(text, model, &[])
        .diagnostics()
        .iter()
        .map(|d| format!("{d:?}"))
        .collect()
}

/// Every text checked, with the model it is checked in.
fn cases(demo: &GraphModel) -> Vec<(String, String, bool)> {
    let mut cases = Vec::new();
    // Each library group, as a project group under a name of its own.
    for entry in library::entries() {
        let text = group_text(demo, &entry.reference);
        let renamed = text.replacen(&format!("group {} ", entry.id), "group reach-copy ", 1);
        cases.push((format!("library {}", entry.id), renamed, false));
    }
    cases.push(("demo document".to_owned(), document_text(demo), true));
    let errors = [
        "group t1 \"T\" {\n  in x: f32\n  let a = no_such_group(x)\n  out y = a\n}\n",
        "group t2 \"T\" {\n  in rgb: vec3f\n  out y = dot(rgb, 1.0)\n}\n",
        "group t3 \"T\" {\n  in x: f32\n  let a = max(x)\n  out y = a\n}\n",
        "group t4 \"T\" {\n  in x: f32\n  let a = t4(x)\n  out y = a\n}\n",
        "group p1 \"P\" {\n  in x: f32\n  out y = x * 2.0\n}\ngroup t5 \"T\" {\n  in x: f32\n  let a = p1(x = x)\n  out y = a\n}\n",
        "group t6 \"T\" {\n  in rgb: vec3f\n  let l = luma(rgb = rgb)\n  out y = l\n}\n",
        "group t7 \"T\" {\n  in rgb: vec3f\n  let l = luma(rgb = rgb)\n  out y = l\n}\n",
        "group std-luma \"Luma\" {\n  in rgb: vec3f\n  out luma = rgb.x\n}\n",
        "group t8 \"T\" {\n  in x: f32\n  let a = x + 1.0\n}\n",
    ];
    for (i, text) in errors.iter().enumerate() {
        cases.push((format!("error text {i}"), (*text).to_owned(), false));
        cases.push((format!("error text {i} in demo"), (*text).to_owned(), true));
    }
    cases
}

#[test]
fn reached_checks_match_whole_library_checks() {
    let demo = demo();
    let empty = GraphModel::with_ids(GraphProject::default(), IdSource::sequential());
    let all = cases(&demo);
    let answers = |whole: bool| -> Vec<Vec<String>> {
        set_whole_library_checks(whole);
        let found = all
            .iter()
            .map(|(_, text, in_demo)| check(text, if *in_demo { &demo } else { &empty }))
            .collect();
        set_whole_library_checks(false);
        found
    };
    let whole = answers(true);
    let reached = answers(false);
    let mismatches: Vec<String> = all
        .iter()
        .zip(whole.iter().zip(&reached))
        .filter(|(_, (w, r))| w != r)
        .map(|((name, _, _), _)| name.clone())
        .collect();
    assert!(
        mismatches.is_empty(),
        "the reached check answers differently for: {mismatches:?}"
    );
    let reported: usize = reached.iter().map(Vec::len).sum();
    assert!(
        reported > 0,
        "the cases report nothing, so they prove nothing"
    );
}
