//! `@max_iterations(n)` on a repeat zone.

use group_text::build;
use group_text::edit::apply;
use serde_json::{Value, json};
use shader_graph::graph::queries::{Query, project_json_text};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};

fn group(attrs: &str, count: &str) -> String {
    format!(
        "group count {{\n  in n: i32 = 5000\n  {attrs}repeat {count} as i {{\n    state total: f32 = 0.0\n    total += 1.0\n  }}\n  out v = total\n}}\n"
    )
}

/// The stored maximum of the group's repeat zone.
fn stored(text: &str) -> Value {
    let built = build(text).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
    let definition = serde_json::to_value(&built.entries[0].definition).expect("serialises");
    let nodes = definition["nodes"].as_array().expect("nodes");
    let zone = nodes
        .iter()
        .find(|n| n["type"] == "repeat-input")
        .expect("a repeat");
    zone["data"]["maxIterations"].clone()
}

fn refusal(text: &str) -> String {
    build(text)
        .err()
        .unwrap_or_else(|| panic!("builds:\n{text}"))
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The group of `text` as the model holding it prints it.
fn printed(text: &str) -> String {
    let built = build(text).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
    let id = built.entries[0].id.clone();
    let project = json!({
        "definitions": {
            &id: built.entries[0].definition,
            "__root__": { "nodes": [], "edges": [], "label": "Root", "locked": false, "inputs": [], "outputs": [] }
        },
        "settings": { "canvas": { "width": 4, "height": 4, "followPreview": false },
                      "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "layout": {}, "assets": []
    });
    let project = GraphProject::from_json(&project.to_string()).expect("a project");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": id } }))
            .expect("a query");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON");
    answer["source"].as_str().expect("source").to_owned()
}

#[test]
fn the_maximum_is_stored_and_printed_back_where_it_isnt_the_default() {
    let text = group("@max_iterations(5000) ", "n");
    assert_eq!(stored(&text), json!(5000));
    let again = printed(&text);
    assert!(again.contains("@max_iterations(5000) repeat n"), "{again}");
    assert_eq!(stored(&again), json!(5000));

    let default = printed(&group("@max_iterations(1024) ", "n"));
    assert!(!default.contains("max_iterations"), "{default}");

    let both = printed(&group("@unroll @max_iterations(8) ", "4"));
    assert!(
        both.contains("@unroll @max_iterations(8) repeat 4"),
        "{both}"
    );

    // A count written over a stated maximum keeps the attribute, without which it
    // wouldn't build.
    let capped = printed(&group("@max_iterations(1024) ", "2000"));
    assert!(
        capped.contains("@max_iterations(1024) repeat 2000"),
        "{capped}"
    );
}

#[test]
fn a_count_written_over_the_maximum_is_refused() {
    let error = refusal(&group("", "2000"));
    assert!(error.contains("write @max_iterations(2000)"), "{error}");
    assert!(error.starts_with("3:10 "), "{error}");
    assert_eq!(
        stored(&group("@max_iterations(2000) ", "2000")),
        json!(2000)
    );
    let passes = "group p {\n  passes 5000 as i {\n    state total: f32 = 0.0\n    total += 1.0\n  }\n  out v = total\n}\n";
    assert!(refusal(passes).contains("at most 4096"));
}

#[test]
fn a_maximum_out_of_range_or_on_another_zone_is_refused() {
    for attr in [
        "@max_iterations(-1) ",
        "@max_iterations(1.5) ",
        "@max_iterations(3000000000) ",
    ] {
        let error = refusal(&group(attr, "n"));
        assert!(
            error.starts_with("3:3 ") && error.contains("2147483647"),
            "{error}"
        );
    }
    let passes = "group p {\n  @max_iterations(9) passes 4 as i {\n    state total: f32 = 0.0\n    total += 1.0\n  }\n  out v = total\n}\n";
    assert!(refusal(passes).contains("for repeat zones"));
}

fn empty() -> GraphModel {
    let project = json!({
        "definitions": { "__root__": {
            "nodes": [], "edges": [], "label": "Root", "locked": false, "inputs": [], "outputs": []
        } },
        "settings": { "canvas": { "width": 4, "height": 4, "followPreview": false },
                      "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "layout": {}, "assets": []
    });
    let project = GraphProject::from_json(&project.to_string()).expect("a project");
    GraphModel::with_ids(project, IdSource::sequential())
}

/// The root's nodes of type `node_type`.
fn nodes_of(model: &GraphModel, node_type: &str) -> Vec<Value> {
    let saved = project_json_text(model).expect("saves");
    let saved: Value = serde_json::from_str(&saved).expect("JSON");
    let nodes = saved["definitions"]["__root__"]["nodes"]
        .as_array()
        .expect("nodes");
    nodes
        .iter()
        .filter(|n| n["type"] == node_type)
        .cloned()
        .collect()
}

/// Applies `text`, expecting it to change the one node of `node_type`, then
/// undoes it in one step and applies it again.
fn edit(model: &mut GraphModel, text: &str, node_type: &str) -> Value {
    let before = nodes_of(model, node_type);
    apply(text, model, &[]).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
    let after = nodes_of(model, node_type);
    model.apply(&Command::Undo).expect("undoes");
    assert_eq!(nodes_of(model, node_type), before, "one undo: {text}");
    apply(text, model, &[]).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
    assert_eq!(nodes_of(model, node_type), after, "{text}");
    assert_eq!(after.len(), 1, "{after:?}");
    after[0]["data"].clone()
}

#[test]
fn an_edit_adds_changes_and_removes_a_zones_attributes() {
    let mut model = empty();
    let source = |attrs: &str| {
        format!("{attrs}repeat 4 as i {{\n  state total: f32 = 0.0\n  total += 1.0\n}}\n")
    };
    apply(&source(""), &mut model, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    for (attrs, max, unroll) in [
        ("@max_iterations(9) ", json!(9), json!(null)),
        ("@max_iterations(12) @unroll ", json!(12), json!(true)),
        ("@unroll ", json!(1024), json!(true)),
        ("", json!(1024), json!(null)),
    ] {
        let data = edit(&mut model, &source(attrs), "repeat-input");
        assert_eq!(data["maxIterations"], max, "{attrs}");
        assert_eq!(data["unroll"], unroll, "{attrs}");
    }
}

#[test]
fn an_edit_sets_and_removes_a_lets_label_and_changes_its_types_and_cases() {
    let mut model = empty();
    apply("let a = f32(1.0)\n", &mut model, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    let labelled = edit(&mut model, "@label(\"Seed\") let a = f32(1.0)\n", "declare");
    assert_eq!(labelled["label"], json!("Seed"));
    let cleared = edit(&mut model, "let a = f32(1.0)\n", "declare");
    assert_eq!(cleared["label"], json!(null));
    let retyped = edit(&mut model, "let a = i32(1)\n", "declare");
    assert_eq!(retyped["types"]["declare"], json!("i32"));

    apply("let pick = [1.0, 2.0][a]\n", &mut model, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    let more = edit(
        &mut model,
        "let pick = [1.0, 2.0, 3.0][a]\n",
        "index-switch",
    );
    assert_eq!(more["cases"], json!(3));
    let fewer = edit(&mut model, "let pick = [1.0, 2.0][a]\n", "index-switch");
    assert_eq!(fewer["cases"], json!(2));
}
