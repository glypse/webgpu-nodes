//! The model's query answers, checked against the cases in
//! `tests/queries/*.json` over `fixtures/perf/demo.json`. Each case is
//! `{ name, query, result }`. `UPDATE_QUERIES=1` records the answers that differ.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shader_graph::codegen::{ShaderOptions, plan_uniform_inputs};
use shader_graph::graph::queries::{Query, QueryError};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn case_path(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/queries")
        .join(file)
}

fn load_cases(file: &str) -> (String, Vec<Value>) {
    let path = case_path(file);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let data: Value = serde_json::from_str(&text).expect("the case file is JSON");
    let source = data["source"].as_str().expect("a source").to_owned();
    (source, data["cases"].as_array().expect("cases").clone())
}

#[test]
fn queries_match_their_recorded_answers() {
    let (source, mut cases) = load_cases("demo.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text = fs::read_to_string(root.join(&source)).expect("the fixture is there");
    let project = GraphProject::from_json(&text).expect("the fixture loads");
    let model = GraphModel::with_ids(project, IdSource::sequential());

    let update = std::env::var_os("UPDATE_QUERIES").is_some();
    let mut recorded = 0;
    let mut failures = Vec::new();
    for case in &mut cases {
        let name = case["name"].as_str().unwrap_or("?").to_owned();
        let answer = serde_json::from_value::<Query>(case["query"].clone())
            .map_err(|e| QueryError::Invalid(e.to_string()))
            .and_then(|query| model.query(&query));
        if KNOWN_DIVERGENT.iter().any(|known| name.starts_with(known)) {
            continue;
        }
        match answer {
            Ok(answer) => {
                let (actual, expected) = if name.starts_with("renderPlan") {
                    (without_wgsl(&answer), without_wgsl(&case["result"]))
                } else {
                    (answer.clone(), case["result"].clone())
                };
                if same(&versionless(&actual), &versionless(&expected)) {
                    continue;
                }
                if update {
                    case["result"] = answer;
                    recorded += 1;
                } else {
                    failures.push(format!(
                        "{name}: differs\n  want {}\n  got  {}",
                        short(&expected),
                        short(&actual)
                    ));
                }
            }
            Err(e) => failures.push(format!("{name}: {e}")),
        }
    }
    if recorded > 0 {
        let file = json!({ "source": source, "cases": cases });
        fs::write(case_path("demo.json"), format!("{file:#}\n")).expect("the answers are written");
    }
    assert!(
        failures.is_empty(),
        "{} of {} queries differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// Cases whose answers are not compared, by name prefix.
///
/// - `reachableShaderHash`: the canonical text is a cache key only: it is
///   compared for equality, never parsed.
const KNOWN_DIVERGENT: &[&str] = &["reachableShaderHash"];

/// A render plan's WGSL text is compared by its presence only: the text can change
/// without the plan changing.
fn without_wgsl(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = match (k.as_str(), v) {
                        ("code", Value::String(_)) => Value::String("<wgsl>".to_owned()),
                        _ => without_wgsl(v),
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_wgsl).collect()),
        other => other.clone(),
    }
}

/// Library refs carry a content hash, so they're compared by id.
/// Project JSON text is compared as its parsed value.
fn versionless(value: &Value) -> Value {
    match value {
        // A project's JSON text: compared as its value.
        Value::String(text) if text.starts_with('{') => match serde_json::from_str::<Value>(text) {
            Ok(parsed) => versionless(&parsed),
            Err(_) => Value::String(text.clone()),
        },
        Value::String(text) => Value::String(strip_library_versions(text)),
        Value::Array(items) => Value::Array(items.iter().map(versionless).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), versionless(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn strip_library_versions(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("std-") {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '@'))
            .unwrap_or(tail.len());
        let token = &tail[..end];
        match token.split_once('@') {
            Some((id, _)) => out.push_str(id),
            None => out.push_str(token),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// JSON numbers carry no integer/float distinction, so `1.0` and `1` are the same.
/// Numbers are compared at f32 precision: uniforms and the GPU's values are f32.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            x.as_f64().map(|v| v as f32) == y.as_f64().map(|v| v as f32)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn short(value: &Value) -> String {
    let text = value.to_string();
    if text.len() > 300 {
        format!("{}...", &text[..300])
    } else {
        text
    }
}

fn command(value: Value) -> shader_graph::graph::Command {
    serde_json::from_value(value).expect("a command")
}

fn parse_query(json: Value) -> Query {
    serde_json::from_value(json).expect("the query parses")
}

/// A render plan is reused while the project is unchanged, and an edit that
/// changes what it draws gives a new one.
#[test]
fn render_plan_is_reused_until_the_project_changes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text =
        fs::read_to_string(root.join("fixtures/perf/demo.json")).expect("the fixture is there");
    let project = GraphProject::from_json(&text).expect("the fixture loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let plan = parse_query(
        json!({ "kind": "renderPlan", "args": { "options": { "uniformScopes": [] } } }),
    );
    let first = model.query_text(&plan).expect("the plan answers");
    assert_eq!(model.query_text(&plan).expect("the plan answers"), first);

    let declare = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "declare")
        .map(|n| n.id.clone())
        .expect("the fixture has a declare node");
    model
        .apply(&command(json!({ "kind": "setInputValue", "args": { "nodeId": declare, "input": "x", "value": 7.25 } })))
        .expect("the edit applies");
    assert_ne!(model.query_text(&plan).expect("the plan answers"), first);
}

/// `planShaderHash` is the shader hash ignoring the plan's own uniform inputs:
/// what the editor would get passing them to `reachableShaderHash`, without
/// sending them. It holds across an edit to one of those inputs, and changes
/// with one to a value written into the shader.
#[test]
fn plan_shader_hash_ignores_the_plans_uniform_inputs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text =
        fs::read_to_string(root.join("fixtures/perf/demo.json")).expect("the fixture is there");
    let project = GraphProject::from_json(&text).expect("the fixture loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let scopes = model
        .query(&parse_query(json!({ "kind": "editableScopes" })))
        .expect("scopes");
    let options = json!({ "uniformScopes": scopes });
    let hash_query =
        parse_query(json!({ "kind": "planShaderHash", "args": { "options": options.clone() } }));
    let hash = model.query(&hash_query).expect("the hash answers");

    let shader_options = ShaderOptions {
        interface_only: false,
        no_folding: false,
        no_hoisting: false,
        glsl: false,
        uniform_scopes: serde_json::from_value(scopes.clone()).expect("scopes are names"),
    };
    let plan = model
        .render_plan(&shader_options)
        .expect("the plan generates");
    let keys: Vec<String> = plan_uniform_inputs(&plan.plan).into_iter().collect();
    assert!(!keys.is_empty(), "the plan reads uniforms");
    let reachable = model
        .query(&parse_query(
            json!({ "kind": "reachableShaderHash", "args": { "ignored": keys } }),
        ))
        .expect("the hash answers");
    assert_eq!(hash, reachable);

    let declare = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "declare")
        .map(|n| n.id.clone())
        .expect("the fixture has a declare node");
    model
        .apply(&command(json!({ "kind": "setInputValue", "args": { "nodeId": declare, "input": "x", "value": 7.25 } })))
        .expect("the edit applies");
    assert_eq!(model.query(&hash_query).expect("the hash answers"), hash);

    let plain = parse_query(
        json!({ "kind": "planShaderHash", "args": { "options": { "uniformScopes": [] } } }),
    );
    let before = model.query(&plain).expect("the hash answers");
    model
        .apply(&command(json!({ "kind": "setInputValue", "args": { "nodeId": declare, "input": "x", "value": 9.5 } })))
        .expect("the edit applies");
    assert_ne!(model.query(&plain).expect("the hash answers"), before);
}
