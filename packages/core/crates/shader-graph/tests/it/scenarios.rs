//! Runs every shared scenario in `fixtures/scenarios`: the commands are applied
//! to a model with sequential ids, then each observer the scenario expects is checked.
//! Every scenario is reported on its own; the test fails listing those that don't pass.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Number, Value, json};
use shader_graph::codegen::{CodegenGraph, ShaderOptions, generate_render_plan};
use shader_graph::graph::{
    Command, CommandError, GraphDocument, GraphModel, GraphProject, IdSource, ROOT_ID,
};
use shader_graph::types::WgslType;

/// The most undo steps a scenario may take before it counts as stuck.
const UNDO_LIMIT: usize = 10_000;

fn scenario_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/scenarios")
}

#[test]
fn every_scenario_passes() {
    let mut files: Vec<PathBuf> = fs::read_dir(scenario_dir())
        .expect("the scenarios are there")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();

    let mut failures = Vec::new();
    for path in &files {
        let name = path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        match run_file(path) {
            Ok(()) => println!("PASS {name}"),
            Err(problems) => {
                println!("FAIL {name}");
                for problem in &problems {
                    println!("     {problem}");
                }
                failures.push(name);
            }
        }
    }
    println!(
        "{} of {} scenarios pass",
        files.len() - failures.len(),
        files.len()
    );
    assert!(
        failures.is_empty(),
        "{} of {} scenarios fail: {}",
        failures.len(),
        files.len(),
        failures.join(", ")
    );
}

fn run_file(path: &Path) -> Result<(), Vec<String>> {
    let text = fs::read_to_string(path).map_err(|e| vec![format!("can't be read: {e}")])?;
    let scenario: Value =
        serde_json::from_str(&text).map_err(|e| vec![format!("isn't JSON: {e}")])?;
    run(&scenario)
}

/// Runs one scenario, giving every problem it has.
fn run(scenario: &Value) -> Result<(), Vec<String>> {
    let project_json = scenario
        .get("project")
        .ok_or_else(|| vec!["has no project".to_owned()])?;
    let project = GraphProject::from_json(&project_json.to_string())
        .map_err(|e| vec![format!("the project doesn't load: {e:?}")])?;
    let commands = scenario
        .get("commands")
        .and_then(Value::as_array)
        .ok_or_else(|| vec!["has no commands".to_owned()])?;
    let expect = scenario.get("expect").cloned().unwrap_or_else(|| json!({}));

    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let start = model.project().to_json();
    let mut problems = Vec::new();
    let mut results = Vec::with_capacity(commands.len());
    for (index, command) in commands.iter().enumerate() {
        let outcome = serde_json::from_value::<Command>(command.clone())
            .map_err(|e| CommandError::Invalid(e.to_string()))
            .and_then(|command| model.apply(&command));
        match outcome {
            Ok(applied) => results.push(applied.result),
            Err(error) => {
                let kind = command.get("kind").and_then(Value::as_str).unwrap_or("?");
                problems.push(format!("command {index} ({kind}) failed: {error}"));
                results.push(Value::Null);
            }
        }
    }
    if let Err(e) = GraphProject::from_json(&model.project().to_json()) {
        problems.push(format!("the saved project is invalid: {e:?}"));
    }

    if let Some(wanted) = expect.get("results") {
        compare("results", wanted, &Value::Array(results), &mut problems);
    }
    if let Some(documents) = expect.get("documents").and_then(Value::as_object) {
        for (key, wanted) in documents {
            let path: Vec<String> = if key.is_empty() {
                Vec::new()
            } else {
                key.split('/').map(str::to_owned).collect()
            };
            let actual = match observe_document(&model, &path, wanted) {
                Ok(actual) => actual,
                Err(problem) => {
                    problems.push(format!("documents[{key}]: {problem}"));
                    continue;
                }
            };
            compare(
                &format!("documents[{key}]"),
                &normalise_links(wanted),
                &actual,
                &mut problems,
            );
        }
    }
    if let Some(groups) = expect.get("groups").and_then(Value::as_object) {
        for (reference, wanted) in groups {
            let actual = group_json(&model, reference)
                .map(|full| project_value(&full, wanted).unwrap_or(Value::Null))
                .unwrap_or(Value::Null);
            compare(
                &format!("groups[{reference}]"),
                wanted,
                &actual,
                &mut problems,
            );
        }
    }
    if let Some(wanted) = expect.get("codegen") {
        compare(
            "codegen",
            wanted,
            &observe_codegen(&model, wanted),
            &mut problems,
        );
    }
    // Undoing changes the model, so it's observed last.
    if let Some(wanted) = expect.get("history") {
        let reached = undo_all(&mut model, &start);
        compare(
            "history",
            wanted,
            &json!({ "undoAll": reached }),
            &mut problems,
        );
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Undo until nothing is left: "start" when that is the starting project, else the saved project reached.
fn undo_all(model: &mut GraphModel, start: &str) -> Value {
    let mut steps = 0;
    while model.can_undo() {
        if steps == UNDO_LIMIT {
            return json!("undo did not run out of history");
        }
        model.undo();
        steps += 1;
    }
    let reached = model.project().to_json();
    if reached == start {
        json!("start")
    } else {
        json!(reached)
    }
}

fn observe_document(model: &GraphModel, path: &[String], wanted: &Value) -> Result<Value, String> {
    let definition = model.definition_ref_at(path);
    if !path.is_empty() && definition == ROOT_ID {
        return Err(format!("no document at path \"{}\"", path.join("/")));
    }
    let doc = model
        .project()
        .document(&definition)
        .ok_or_else(|| format!("no document at path \"{}\"", path.join("/")))?;
    let mut observed = Map::new();
    if wanted.get("nodes").is_some() {
        let nodes: Map<String, Value> = doc
            .nodes()
            .iter()
            .map(|n| (n.id.clone(), json!(n.node_type)))
            .collect();
        observed.insert("nodes".into(), Value::Object(nodes));
    }
    if wanted.get("links").is_some() {
        let mut links: Vec<String> = doc.edges().iter().map(link_label).collect();
        links.sort();
        observed.insert("links".into(), json!(links));
    }
    if let Some(wanted_invalid) = wanted.get("invalidLinks") {
        observed.insert(
            "invalidLinks".into(),
            observe_invalid(model, doc, &definition, wanted_invalid),
        );
    }
    if let Some(wanted_types) = wanted.get("types").and_then(Value::as_object) {
        let mut types = Map::new();
        for (node_id, handles) in wanted_types {
            let mut found = Map::new();
            for handle in handles.as_object().into_iter().flat_map(Map::keys) {
                found.insert(
                    handle.clone(),
                    json!(type_of(model, node_id, handle, path)?),
                );
            }
            types.insert(node_id.clone(), Value::Object(found));
        }
        observed.insert("types".into(), Value::Object(types));
    }
    if let Some(wanted_data) = wanted.get("data").and_then(Value::as_object) {
        let mut data = Map::new();
        for (node_id, fields) in wanted_data {
            let actual = doc
                .nodes()
                .iter()
                .find(|n| &n.id == node_id)
                .and_then(|n| serde_json::to_value(&n.data).ok());
            let shaped = actual
                .and_then(|a| project_value(&a, fields))
                .unwrap_or(Value::Null);
            data.insert(node_id.clone(), shaped);
        }
        observed.insert("data".into(), Value::Object(data));
    }
    Ok(Value::Object(observed))
}

fn link_label(edge: &shader_graph::graph::GraphEdge) -> String {
    format!(
        "{}.{} -> {}.{}",
        edge.source, edge.source_handle, edge.target, edge.target_handle
    )
}

/// Invalid links of a document: those the zone rules or an instance's sockets
/// make invalid, each with its reason ("" when it has none). An expected
/// substring of the reason is echoed back, so a mismatch shows the real text.
fn observe_invalid(
    model: &GraphModel,
    doc: &GraphDocument,
    definition: &str,
    wanted: &Value,
) -> Value {
    let zones = model.zone_analysis(doc);
    let unavailable = model.unavailable_links(definition, model.path());
    let mut found = Map::new();
    for edge in doc.edges() {
        if !zones.invalid_edges.contains(&edge.id) && !unavailable.contains(&edge.id) {
            continue;
        }
        let label = link_label(edge);
        let reason = zones.reasons.get(&edge.id).copied().unwrap_or("");
        let expected = wanted.get(&label).and_then(Value::as_str);
        let shown = match expected {
            Some(text) if reason.contains(text) => text,
            _ => reason,
        };
        found.insert(label, json!(shown));
    }
    Value::Object(found)
}

fn type_of(
    model: &GraphModel,
    node_id: &str,
    handle: &str,
    path: &[String],
) -> Result<String, String> {
    let (side, id) = handle
        .strip_prefix("in:")
        .map(|id| ("in", id))
        .or_else(|| handle.strip_prefix("out:").map(|id| ("out", id)))
        .ok_or_else(|| format!("type key \"{handle}\" must start with \"in:\" or \"out:\""))?;
    if model.node(node_id).is_none() {
        return Ok("no node".to_owned());
    }
    let types = model.types_of(node_id, Some(path));
    let ty = match (side, types) {
        ("in", Some(t)) => t.input_type(id).unwrap_or(WgslType::F32),
        ("out", Some(t)) => t.output_handle_type(id),
        _ => WgslType::F32,
    };
    serde_json::to_value(ty)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| "a type has no name".to_owned())
}

/// A definition's interface, as JSON: the shape scenarios expect.
fn group_json(model: &GraphModel, reference: &str) -> Option<Value> {
    let def = model.project().document(reference)?;
    Some(json!({
        "inputs": serde_json::to_value(&def.inputs).ok()?,
        "outputs": serde_json::to_value(&def.outputs).ok()?,
        "defaults": serde_json::to_value(&def.defaults).ok()?,
        "typeVariables": serde_json::to_value(&def.type_variables).ok()?,
    }))
}

fn observe_codegen(model: &GraphModel, wanted: &Value) -> Value {
    let uniform_scopes: Vec<String> = model
        .project()
        .definitions
        .iter()
        .filter(|(_, doc)| !doc.locked)
        .map(|(key, _)| key.clone())
        .collect();
    let options = ShaderOptions {
        interface_only: false,
        no_folding: false,
        no_hoisting: false,
        uniform_scopes,
        glsl: false,
    };
    let graph = CodegenGraph {
        project: model.project(),
        resolver: model.resolver(),
    };
    match generate_render_plan(graph, &options) {
        Ok(_) => json!("ok"),
        Err(error) => {
            let message = error.to_string();
            let expected = wanted.get("refused").and_then(Value::as_str);
            let shown = match expected {
                Some(text) if message.contains(text) => text.to_owned(),
                _ => message,
            };
            json!({ "refused": shown })
        }
    }
}

/// The actual value shaped as `wanted` names it, for comparing partial expectations.
fn project_value(actual: &Value, wanted: &Value) -> Option<Value> {
    match (wanted, actual) {
        (Value::Object(wanted), Value::Object(actual)) => {
            let mut shaped = Map::new();
            for (key, expected) in wanted {
                let Some(value) = actual.get(key) else {
                    continue;
                };
                shaped.insert(
                    key.clone(),
                    project_value(value, expected).unwrap_or_else(|| value.clone()),
                );
            }
            Some(Value::Object(shaped))
        }
        (Value::Array(wanted), Value::Array(actual)) => Some(Value::Array(
            actual
                .iter()
                .enumerate()
                .map(|(i, item)| match wanted.get(i) {
                    Some(expected) => project_value(item, expected).unwrap_or_else(|| item.clone()),
                    None => item.clone(),
                })
                .collect(),
        )),
        _ => Some(actual.clone()),
    }
}

/// Sorts a document expectation's links before comparing.
fn normalise_links(wanted: &Value) -> Value {
    let mut wanted = wanted.clone();
    if let Some(links) = wanted.get_mut("links").and_then(Value::as_array_mut) {
        links.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    }
    wanted
}

/// Records how `actual` differs from `expected`, leaf by leaf. Numbers compare as
/// f64, since saved files don't say which numeric type a value has.
fn compare(path: &str, expected: &Value, actual: &Value, problems: &mut Vec<String>) {
    let (expected, actual) = (canonical(expected), canonical(actual));
    diff(path, &expected, &actual, problems);
}

fn diff(path: &str, expected: &Value, actual: &Value, problems: &mut Vec<String>) {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (key, value) in e {
                match a.get(key) {
                    Some(found) => diff(&format!("{path}.{key}"), value, found, problems),
                    None => problems.push(format!("{path}.{key}: missing, expected {value}")),
                }
            }
            for (key, value) in a {
                if !e.contains_key(key) {
                    problems.push(format!("{path}.{key}: unexpected {value}"));
                }
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                problems.push(format!(
                    "{path}: expected {} items, got {} ({})",
                    e.len(),
                    a.len(),
                    short(&Value::Array(a.clone()))
                ));
            }
            for (i, (value, found)) in e.iter().zip(a).enumerate() {
                diff(&format!("{path}[{i}]"), value, found, problems);
            }
        }
        _ if expected == actual => {}
        _ => problems.push(format!(
            "{path}: expected {}, got {}",
            short(expected),
            short(actual)
        )),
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

fn canonical(value: &Value) -> Value {
    match value {
        Value::Number(n) => n
            .as_f64()
            .and_then(Number::from_f64)
            .map_or_else(|| value.clone(), Value::Number),
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), canonical(v))).collect())
        }
        _ => value.clone(),
    }
}
