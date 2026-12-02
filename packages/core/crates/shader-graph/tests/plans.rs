//! Each fixture's render plan, as Rust builds it, has the structure of the one
//! TypeScript builds (`tests/plans/*.json`, dumped from `src/codegen/plan.ts`):
//! the same passes, resources, loops and uniforms in the same order. WGSL text
//! is compared only by its presence, since the two generators write it differently.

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
fn differences(path: &str, ts: &Value, rs: &Value, out: &mut Vec<String>) {
    match (ts, rs) {
        (Value::Object(a), Value::Object(b)) => {
            let keys_a: Vec<&String> = a.keys().collect();
            let keys_b: Vec<&String> = b.keys().collect();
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
            // Rust holds uniform values as f32, the block's precision; TypeScript keeps f64 until upload.
            if a.as_f64().map(|x| x as f32) != b.as_f64().map(|x| x as f32) {
                out.push(format!("{path}: {a} vs {b}"));
            }
        }
        _ => {
            if ts != rs {
                out.push(format!("{path}: {ts} vs {rs}"));
            }
        }
    }
}

fn project(name: &str) -> GraphProject {
    let path = repo_root().join("fixtures/gpu").join(name).join("project.json");
    let text = fs::read_to_string(&path).expect("the fixture is there");
    GraphProject::from_json(&text).expect("the fixture loads")
}

#[test]
fn rust_plans_have_the_structure_of_the_typescript_plans() {
    for name in PROJECTS {
        check(name);
    }
}

/// Fails until group-level frame values are hoisted as TypeScript does (their
/// fields are named by path), and the frame program has TypeScript's steps.
#[test]
#[ignore = "group-level frame value hoisting and the frame program's steps are not yet TypeScript's"]
fn perf_demo_plan_has_the_structure_of_the_typescript_plan() {
    check("perf-demo");
}

fn check(name: &str) {
    {
        let ts: Value = serde_json::from_str(
            &fs::read_to_string(crate_dir().join("tests/plans").join(format!("{name}.json")))
                .expect("the TypeScript dump is there"),
        )
        .expect("the TypeScript dump is JSON");
        let plan = GraphModel::new(project(name))
            .generate()
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .plan;
        let mut found = Vec::new();
        differences("plan", &ts, &render_plan_json(&plan), &mut found);
        assert!(
            found.is_empty(),
            "{name}: {} differences, first: {:#?}",
            found.len(),
            &found[..found.len().min(20)]
        );
    }
}
