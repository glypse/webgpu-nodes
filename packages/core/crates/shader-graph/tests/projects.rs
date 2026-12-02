//! Every saved project in the repository loads, validates and saves back as
//! the TypeScript core writes it: the same JSON, read and written by both.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shader_graph::graph::{GraphProject, ProjectSettings};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{} can't be read: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    files
}

/// Each project in the shared fixtures, with the JSON it was saved as.
fn saved_projects() -> Vec<(PathBuf, Value)> {
    let fixtures = repo_root().join("fixtures");
    let scenes = repo_root().join("packages/core/src/scenes");
    let mut projects = Vec::new();
    for path in json_files(&fixtures.join("scenarios")) {
        let scenario: Value = read_json(&path);
        let project = scenario
            .get("project")
            .cloned()
            .unwrap_or_else(|| panic!("{} has no project", path.display()));
        projects.push((path, project));
    }
    for dir in fs::read_dir(fixtures.join("gpu"))
        .expect("the gpu fixtures are there")
        .filter_map(|e| e.ok().map(|e| e.path().join("project.json")))
        .filter(|p| p.exists())
    {
        projects.push((dir.clone(), read_json(&dir)));
    }
    for path in json_files(&fixtures.join("perf"))
        .into_iter()
        .chain(json_files(&scenes))
    {
        projects.push((path.clone(), read_json(&path)));
    }
    projects
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} can't be read: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} isn't JSON: {e}", path.display()))
}

/// A saved project as the TypeScript core would write it on save, so a file
/// that predates a key compares with what's written. Two differences are
/// intentional, neither visible to a reader:
/// - `settings` and `assets` are always written, `locked` on every document too.
/// - Rust omits empty `values`, `settings` and `types` records; TS keeps them once a node has them.
/// - Loading fills each node's type defaults, as TS's hydrate does, so a file
///   that omits them gains them on save. Those extra keys are allowed; every
///   key the file has must come back unchanged, and saving again must give the same JSON.
fn as_saved_by_ts(mut saved: Value) -> Value {
    if let Some(object) = saved.as_object_mut() {
        object.entry("settings").or_insert_with(|| {
            serde_json::to_value(ProjectSettings::default()).unwrap_or_default()
        });
        object
            .entry("assets")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(definitions) = object.get_mut("definitions").and_then(Value::as_object_mut) {
            for document in definitions.values_mut() {
                let Some(document) = document.as_object_mut() else {
                    continue;
                };
                document.entry("locked").or_insert(Value::Bool(false));
                for node in document
                    .get_mut("nodes")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    let Some(data) = node.get_mut("data").and_then(Value::as_object_mut) else {
                        continue;
                    };
                    for key in ["values", "settings", "types"] {
                        if data
                            .get(key)
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.is_empty())
                        {
                            data.remove(key);
                        }
                    }
                }
            }
        }
    }
    saved
}

/// The first place two JSON values differ, as a path, or `None` when they're equal.
fn first_difference(path: &str, saved: &Value, written: &Value) -> Option<String> {
    match (saved, written) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            keys.into_iter().find_map(|k| {
                let here = format!("{path}.{k}");
                match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => first_difference(&here, x, y),
                    (Some(_), None) => Some(format!("{here}: not written")),
                    (None, Some(_)) => None,
                    (None, None) => None,
                }
            })
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Some(format!(
                    "{path}: {} items saved, {} written",
                    a.len(),
                    b.len()
                ));
            }
            a.iter()
                .zip(b)
                .enumerate()
                .find_map(|(i, (x, y))| first_difference(&format!("{path}[{i}]"), x, y))
        }
        // Compared as numbers: `0` and `0.0` are the same JSON to a reader.
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => None,
        _ if saved == written => None,
        _ => Some(format!("{path}: saved {saved}, written {written}")),
    }
}

#[test]
fn every_project_loads_validates_and_saves_back_as_it_was() {
    let projects = saved_projects();
    assert!(projects.len() > 100, "found {} projects", projects.len());

    let mut failures = Vec::new();
    for (path, saved) in &projects {
        let saved = as_saved_by_ts(saved.clone());
        let text = saved.to_string();
        let project = match GraphProject::from_json(&text) {
            Ok(project) => project,
            Err(e) => {
                failures.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let written = serde_json::to_value(&project).expect("a project serialises");
        if let Some(difference) = first_difference("", &saved, &written) {
            failures.push(format!("{}: {difference}", path.display()));
            continue;
        }
        let again = GraphProject::from_json(&written.to_string())
            .ok()
            .and_then(|p| serde_json::to_value(&p).ok());
        if again.as_ref() != Some(&written) {
            failures.push(format!("{}: saving again changes the JSON", path.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} projects differ:\n{}",
        failures.len(),
        projects.len(),
        failures.join("\n")
    );
}
