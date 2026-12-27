//! Each fixture's render plan has the expected structure: the same passes,
//! resources, loops and uniforms in the same order. WGSL text is checked only
//! for presence.

use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use shader_graph::codegen::render_plan_json;
use shader_graph::graph::{GraphModel, GraphProject};

const PROJECTS: [&str; 4] = [
    "feature-passes-several-items",
    "feature-repeat-one-iteration",
    "feature-previous-frame",
    "feature-passes-nested",
];

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn repo_root() -> PathBuf {
    crate_dir().join("../../../..")
}

/// Every difference between the two trees, as the path to it.
fn differences(path: &str, recorded: &Value, rs: &Value, out: &mut Vec<String>) {
    match (recorded, rs) {
        (Value::Object(a), Value::Object(b)) => {
            // Key order isn't structure: serde_json may keep insertion order.
            let mut keys_a: Vec<&String> = a.keys().collect();
            let mut keys_b: Vec<&String> = b.keys().collect();
            keys_a.sort_unstable();
            keys_b.sort_unstable();
            if keys_a != keys_b {
                out.push(format!("{path}: keys {keys_a:?} vs {keys_b:?}"));
                return;
            }
            for (key, value) in a {
                let child = format!("{path}.{key}");
                if key == "code" {
                    if value.is_string() != b[key].is_string() {
                        out.push(format!("{child}: WGSL presence differs"));
                    }
                    continue;
                }
                differences(&child, value, &b[key], out);
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(format!("{path}: length {} vs {}", a.len(), b.len()));
                return;
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                differences(&format!("{path}[{i}]"), x, y, out);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            // Uniform values are held as f32, the block's precision, so compare at f32.
            if a.as_f64().map(|x| x as f32) != b.as_f64().map(|x| x as f32) {
                out.push(format!("{path}: {a} vs {b}"));
            }
        }
        _ => {
            if recorded != rs {
                out.push(format!("{path}: {recorded} vs {rs}"));
            }
        }
    }
}

fn project(name: &str) -> GraphProject {
    let path = repo_root()
        .join("fixtures/gpu")
        .join(name)
        .join("project.json");
    let text = fs::read_to_string(&path).expect("the fixture is there");
    GraphProject::from_json(&text).expect("the fixture loads")
}

#[test]
fn plans_have_the_recorded_structure() {
    for name in PROJECTS {
        check(name);
    }
}

#[test]
fn perf_demo_plan_has_the_recorded_structure() {
    check("perf-demo");
}

/// Rewrites the recorded plans from the current generator. Only runs with `UPDATE_PLANS` set.
#[test]
fn update_recorded_plans() {
    if std::env::var_os("UPDATE_PLANS").is_none() {
        return;
    }
    for name in PROJECTS.iter().copied().chain(["perf-demo"]) {
        let plan = GraphModel::new(project(name))
            .generate()
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .plan;
        let path = crate_dir().join("tests/plans").join(format!("{name}.json"));
        let plan = render_plan_json(&plan);
        // The recorded files are formatted by the repository's formatter: a rewrite would undo it.
        let recorded = fs::read_to_string(&path).ok();
        if recorded.and_then(|text| serde_json::from_str(&text).ok()) == Some(plan.clone()) {
            continue;
        }
        fs::write(path, format!("{plan:#}\n")).expect("the recorded plan is written");
    }
}

fn check(name: &str) {
    {
        let recorded: Value = serde_json::from_str(
            &fs::read_to_string(crate_dir().join("tests/plans").join(format!("{name}.json")))
                .expect("the recorded plan is there"),
        )
        .expect("the recorded plan is JSON");
        let plan = GraphModel::new(project(name))
            .generate()
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .plan;
        let mut found = Vec::new();
        differences("plan", &recorded, &render_plan_json(&plan), &mut found);
        assert!(
            found.is_empty(),
            "{name}: {} differences, first: {:#?}",
            found.len(),
            &found[..found.len().min(20)]
        );
    }
}
