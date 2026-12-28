//! The plan's wire text, written without building a tree first, is the tree's text byte for byte:
//! for every GPU fixture, with the GLSL and without.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shader_graph::codegen::{
    ShaderOptions, editable_scopes, render_plan_wire_json, render_plan_wire_text,
    render_plan_wire_text_shared,
};
use shader_graph::graph::{GraphModel, GraphProject};

/// The gallery of the fixtures' projects, and the demo, as the tests use them.
fn projects() -> Vec<PathBuf> {
    let mut projects: Vec<PathBuf> = fs::read_dir(root().join("fixtures/gpu"))
        .expect("the fixtures are there")
        .filter_map(|entry| Some(entry.ok()?.path().join("project.json")))
        .filter(|path| path.exists())
        .collect();
    projects.push(root().join("fixtures/perf/demo.json"));
    projects.sort();
    projects
}

/// Every object of `value` with a `serial`, by serial, with the serial left out.
fn passes_by_serial(value: &Value, out: &mut HashMap<u64, Value>) {
    match value {
        Value::Object(map) => {
            if let Some(serial) = map.get("serial").and_then(Value::as_u64) {
                let mut pass = map.clone();
                pass.remove("serial");
                out.insert(serial, Value::Object(pass));
            }
            for child in map.values() {
                passes_by_serial(child, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| passes_by_serial(item, out)),
        _ => {}
    }
}

/// `shared` with each `{"kept":n}` put back as the pass `n` and each `serial` taken out: the whole text's value.
fn put_back(value: &Value, passes: &HashMap<u64, Value>) -> Value {
    match value {
        Value::Object(map) => {
            if let Some(serial) = map.get("kept").and_then(Value::as_u64) {
                return passes[&serial].clone();
            }
            Value::Object(
                map.iter()
                    .filter(|(key, _)| key.as_str() != "serial")
                    .map(|(key, child)| (key.clone(), put_back(child, passes)))
                    .collect(),
            )
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| put_back(item, passes)).collect())
        }
        other => other.clone(),
    }
}

fn count_kept(value: &Value) -> usize {
    match value {
        Value::Object(map) => {
            usize::from(map.contains_key("kept")) + map.values().map(count_kept).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(count_kept).sum(),
        _ => 0,
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

#[test]
fn wire_text_is_the_trees_text_for_every_fixture() {
    let mut compared = 0;
    for path in projects() {
        let json = fs::read_to_string(&path).expect("the project is there");
        let Ok(project) = GraphProject::from_json(&json) else {
            continue;
        };
        let model = GraphModel::new(project);
        for glsl in [false, true] {
            let options = ShaderOptions {
                glsl,
                uniform_scopes: editable_scopes(model.project()),
                interface_only: false,
                no_folding: false,
                no_hoisting: false,
            };
            let Ok(plan) = model.render_plan(&options) else {
                continue;
            };
            let text = render_plan_wire_text(&plan.plan).expect("the plan writes");
            let tree =
                serde_json::to_string(&render_plan_wire_json(&plan.plan)).expect("the tree writes");
            assert_eq!(text, tree, "{} (glsl {glsl})", path.display());
            compared += 1;
        }
    }
    assert!(compared > 500, "only {compared} plans were compared");
}

#[test]
fn shared_text_with_passes_kept_is_the_whole_plan() {
    let mut compared = 0;
    let mut with_kept = 0;
    for path in projects() {
        let json = fs::read_to_string(&path).expect("the project is there");
        let Ok(project) = GraphProject::from_json(&json) else {
            continue;
        };
        let model = GraphModel::new(project);
        for glsl in [false, true] {
            let options = ShaderOptions {
                glsl,
                uniform_scopes: editable_scopes(model.project()),
                interface_only: false,
                no_folding: false,
                no_hoisting: false,
            };
            let Ok(plan) = model.render_plan(&options) else {
                continue;
            };
            let whole: Value =
                serde_json::from_str(&render_plan_wire_text(&plan.plan).expect("the plan writes"))
                    .expect("the whole text parses");
            // Every pass written with its serial, then the first half of them held by the front end.
            let (first, serials) =
                render_plan_wire_text_shared(&plan.plan, &HashSet::new()).expect("the plan writes");
            let mut held_passes = HashMap::new();
            passes_by_serial(
                &serde_json::from_str::<Value>(&first).expect("the text parses"),
                &mut held_passes,
            );
            let all: HashSet<u64> = serials.iter().copied().collect();
            assert_eq!(held_passes.len(), all.len(), "{}", path.display());
            let half: HashSet<u64> = all.iter().copied().take(all.len() / 2).collect();
            for kept in [HashSet::new(), half, all] {
                let (text, _) =
                    render_plan_wire_text_shared(&plan.plan, &kept).expect("the plan writes");
                let shared: Value = serde_json::from_str(&text).expect("the text parses");
                with_kept += count_kept(&shared);
                assert_eq!(
                    put_back(&shared, &held_passes),
                    whole,
                    "{} (glsl {glsl}, {} kept)",
                    path.display(),
                    kept.len()
                );
                compared += 1;
            }
        }
    }
    assert!(compared > 500, "only {compared} plans were compared");
    assert!(with_kept > 0, "no pass was kept");
}
