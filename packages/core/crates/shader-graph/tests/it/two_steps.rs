//! The layout and the export in two steps, as the editor's WebAssembly core does them: the core
//! gives what the layout engine or the code printer takes, the engine or printer answers in its
//! own module, and the core applies the answer. Natively, with the engines built in, the steps
//! give what the one step gives, and what the editor gets from its modules (the facade's tests
//! read the same files in `fixtures/two-steps/`, written with `UPDATE_TWO_STEPS=1`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};
use shader_graph::export::{
    ExportContents, ExportMode, ExportOptions, Framework, Language, Renderer,
};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn load(path: &str, ids: IdSource) -> GraphModel {
    let text = fs::read_to_string(repo_root().join(path)).expect("the fixture");
    GraphModel::with_ids(GraphProject::from_json(&text).expect("loads"), ids)
}

fn command(kind: &str, placements: &Value) -> Command {
    serde_json::from_value(json!({
        "kind": kind,
        "args": { "options": { "placements": placements } },
    }))
    .expect("a layout command")
}

fn project_value(model: &GraphModel) -> Value {
    serde_json::to_value(model.project()).expect("serialises")
}

/// What `graph-layout`, the module the editor loads, does with the graphs it is asked.
fn laid_out(model: &GraphModel, kind: &str) -> Vec<Value> {
    let asked = model
        .layout_graphs(&command(kind, &json!([])))
        .expect("the graphs to lay out");
    assert!(!asked.is_empty(), "something to lay out");
    asked
        .into_iter()
        .map(|asked| {
            let graph = BASE64_STANDARD.decode(&asked.graph).expect("base64");
            let at = graph_layout::layout_positions(&graph).expect("lays out");
            json!({
                "definitionRef": asked.definition_ref,
                "nodes": asked.nodes,
                "sizes": asked.sizes,
                "ids": asked.ids,
                // NaN, as JSON writes it.
                "positions": at.iter().map(|v| (!v.is_nan()).then_some(*v)).collect::<Vec<_>>(),
            })
        })
        .collect()
}

#[test]
fn asking_for_the_graphs_changes_nothing() {
    let model = load("fixtures/perf/demo.json", IdSource::sequential());
    let before = project_value(&model);
    let asked = model
        .layout_graphs(&command("layoutProject", &json!([])))
        .expect("the graphs");
    assert!(!asked.is_empty());
    assert_eq!(project_value(&model), before);
}

#[test]
fn the_two_steps_lay_out_as_the_one_does() {
    for kind in ["layoutProject", "layoutDocument"] {
        let mut one = load("fixtures/perf/demo.json", IdSource::sequential());
        let mut two = load("fixtures/perf/demo.json", IdSource::sequential());
        let one_step: Command = serde_json::from_value(json!({ "kind": kind, "args": null }))
            .expect("a layout command");
        let moved = one.apply(&one_step).expect("lays out").result;
        let answers = laid_out(&two, kind);
        let moved_in_two = two
            .apply(&command(kind, &Value::Array(answers)))
            .expect("applies the answers")
            .result;
        assert_eq!(moved, json!(true), "{kind} moved something");
        assert_eq!(moved_in_two, moved, "{kind}");
        assert_eq!(project_value(&two), project_value(&one), "{kind}");
    }
}

#[test]
fn the_two_steps_are_one_undo_step() {
    let mut model = load("fixtures/perf/demo.json", IdSource::sequential());
    let before = project_value(&model);
    let counts = model.history_counts();
    let answers = laid_out(&model, "layoutProject");
    model
        .apply(&command("layoutProject", &Value::Array(answers)))
        .expect("applies");
    assert_ne!(project_value(&model), before);
    assert_eq!(model.history_counts().undo, counts.undo + 1);
    model.undo();
    assert_eq!(project_value(&model), before);
}

/// What applying `answers` to the demo says, and whether the project is as it was.
fn refused(answers: Vec<Value>, kind: &str) -> String {
    let mut model = load("fixtures/perf/demo.json", IdSource::sequential());
    let before = project_value(&model);
    let counts = model.history_counts();
    let error = model
        .apply(&command(kind, &Value::Array(answers)))
        .expect_err("refused");
    assert_eq!(project_value(&model), before, "nothing changed");
    assert_eq!(model.history_counts().undo, counts.undo, "no undo step");
    error.to_string()
}

fn demo_answers(kind: &str) -> Vec<Value> {
    laid_out(
        &load("fixtures/perf/demo.json", IdSource::sequential()),
        kind,
    )
}

#[test]
fn an_answer_missing_for_a_document_is_refused() {
    let mut answers = demo_answers("layoutProject");
    assert!(answers.len() > 1, "the demo has several documents");
    answers.remove(0);
    let error = refused(answers, "layoutProject");
    assert!(error.contains("no placement was given"), "{error}");
}

#[test]
fn an_answer_for_a_node_that_is_gone_is_refused() {
    let mut answers = demo_answers("layoutProject");
    answers[0]["nodes"][0] = json!("gone");
    let error = refused(answers, "layoutProject");
    assert!(error.contains("\"gone\" isn't in it"), "{error}");
}

#[test]
fn an_answer_with_the_wrong_count_is_refused() {
    let mut answers = demo_answers("layoutProject");
    answers[0]["positions"].as_array_mut().expect("array").pop();
    let error = refused(answers, "layoutProject");
    assert!(error.contains("doesn't fit"), "{error}");
}

#[test]
fn an_answer_for_a_document_the_project_lacks_is_refused() {
    let mut answers = demo_answers("layoutProject");
    answers.push(json!({
        "definitionRef": "nowhere", "nodes": [], "sizes": [], "ids": [], "positions": [],
    }));
    let error = refused(answers, "layoutProject");
    assert!(error.contains("isn't a document of the project"), "{error}");
}

/// The positions of the nodes the project had, by document and id.
fn positions(model: &GraphModel, known: &Value) -> BTreeMap<String, BTreeMap<String, [f64; 2]>> {
    let mut out = BTreeMap::new();
    for (key, document) in &model.project().definitions {
        let ids: Vec<&str> = known["definitions"][key]["nodes"]
            .as_array()
            .map(|nodes| nodes.iter().filter_map(|n| n["id"].as_str()).collect())
            .unwrap_or_default();
        let nodes: BTreeMap<String, [f64; 2]> = document
            .nodes()
            .iter()
            .filter(|n| ids.contains(&n.id.as_str()))
            .map(|n| (n.id.clone(), [n.position.x, n.position.y]))
            .collect();
        if !nodes.is_empty() {
            out.insert(key.clone(), nodes);
        }
    }
    out
}

fn recorded(name: &str, current: &Value) {
    let path = repo_root().join("fixtures/two-steps").join(name);
    if std::env::var_os("UPDATE_TWO_STEPS").is_some() {
        fs::create_dir_all(path.parent().expect("a folder")).expect("creates it");
        fs::write(
            &path,
            serde_json::to_string_pretty(current).expect("JSON") + "\n",
        )
        .expect("writes");
    }
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{name} is missing: run with UPDATE_TWO_STEPS=1"));
    let expected: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(
        &expected, current,
        "{name} differs: run with UPDATE_TWO_STEPS=1 to record it again"
    );
}

#[test]
fn the_layout_of_the_demo_is_as_recorded() {
    let mut model = load("fixtures/perf/demo.json", IdSource::sequential());
    let known = project_value(&model);
    model
        .apply(
            &serde_json::from_value(json!({ "kind": "layoutProject", "args": null }))
                .expect("command"),
        )
        .expect("lays out");
    recorded(
        "demo-layout.json",
        &serde_json::to_value(positions(&model, &known)).expect("JSON"),
    );
}

#[test]
fn the_printed_exports_are_as_recorded() {
    let model = load(
        "fixtures/props/root-interface/project.json",
        IdSource::sequential(),
    );
    let mut all = BTreeMap::new();
    for (name, language, framework) in [
        ("typescript-vue", Language::Typescript, Some(Framework::Vue)),
        ("javascript", Language::Javascript, None),
    ] {
        let export = model
            .export_project(&ExportOptions {
                tag: "root-interface".to_owned(),
                renderers: vec![Renderer::Webgpu, Renderer::Webgl2],
                language,
                mode: ExportMode::Npm,
                framework,
                touch: None,
            })
            .expect("exports");
        let files: BTreeMap<String, String> = export
            .files
            .into_iter()
            .filter_map(|file| match file.contents {
                ExportContents::Text { text } => Some((file.path, text)),
                ExportContents::Base64 { .. } => None,
            })
            .collect();
        assert!(!files.is_empty());
        all.insert(name, files);
    }
    recorded("exports.json", &serde_json::to_value(all).expect("JSON"));
}
