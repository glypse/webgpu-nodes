//! Every fixture project prints as text that checks clean and applies back as a
//! no-op, and every group's text applies at its instance's path as a no-op.

use std::fs;
use std::path::{Path, PathBuf};

use group_text::edit::{apply, check, compile};
use serde_json::{Value, json};
use shader_graph::graph::queries::{Query, project_json_text};
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource, ROOT_ID};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn model_from(text: &str) -> GraphModel {
    let project = GraphProject::from_json(text).expect("the project loads");
    GraphModel::with_ids(project, IdSource::sequential())
}

/// The default scene, the demo, the large perf project, and every scenario whose
/// commands all apply, each as the model it makes.
fn fixture_models() -> Vec<(String, GraphModel)> {
    let mut models = vec![
        (
            "default scene".to_owned(),
            model_from(
                &fs::read_to_string(repo().join("packages/core/src/scenes/default.json"))
                    .expect("the default scene"),
            ),
        ),
        (
            "demo".to_owned(),
            model_from(
                &fs::read_to_string(repo().join("fixtures/perf/demo.json")).expect("the demo"),
            ),
        ),
        (
            "large".to_owned(),
            model_from(
                &fs::read_to_string(repo().join("fixtures/perf/large.json")).expect("the large"),
            ),
        ),
    ];
    let mut scenarios: Vec<PathBuf> = fs::read_dir(repo().join("fixtures/scenarios"))
        .expect("the scenarios")
        .map(|entry| entry.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    scenarios.sort();
    for path in scenarios {
        let name = path
            .file_stem()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let Ok(scenario) = serde_json::from_str::<Value>(&fs::read_to_string(&path).expect("read"))
        else {
            continue;
        };
        let Ok(project) = GraphProject::from_json(&scenario["project"].to_string()) else {
            continue;
        };
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let applied = scenario["commands"].as_array().is_some_and(|commands| {
            commands.iter().all(|command| {
                serde_json::from_value::<Command>(command.clone())
                    .is_ok_and(|command| model.apply(&command).is_ok())
            })
        });
        if applied {
            models.push((format!("scenario {name}"), model));
        }
    }
    // The compute zone fixtures: root zones, and groups holding workgroup memory.
    let mut gpu: Vec<PathBuf> = fs::read_dir(repo().join("fixtures/gpu"))
        .expect("the gpu fixtures")
        .map(|entry| entry.expect("entry").path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("feature-compute-zone"))
        })
        .collect();
    gpu.sort();
    for path in gpu {
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let text = fs::read_to_string(path.join("project.json")).expect("the project");
        models.push((format!("gpu fixture {name}"), model_from(&text)));
    }
    models
}

fn query(model: &GraphModel, value: Value) -> Result<Value, String> {
    let query: Query = serde_json::from_value(value).expect("a query");
    model.query(&query).map_err(|e| e.to_string())
}

fn document_text(model: &GraphModel) -> Result<String, String> {
    let answer = query(model, json!({ "kind": "documentAsText", "args": {} }))?;
    Ok(answer["text"].as_str().expect("text").to_owned())
}

/// Projects and groups that don't round-trip yet, by the start of their failure
/// line, with why. Each is a gap to close, not an accepted difference.
const KNOWN: &[(&str, &str)] = &[
    (
        "scenario passes-zone-in-repeat-invalid:",
        "a passes zone's count reads a repeat zone's start from outside its block, an invalid link; the text names it as the zone's end",
    ),
    (
        "gpu fixture feature-compute-zone-block-average:",
        "an image node's asset can't be written yet",
    ),
    (
        "gpu fixture feature-compute-zone-in-repeat:",
        "an image node's asset can't be written yet",
    ),
    (
        "gpu fixture feature-compute-zone-invert:",
        "an image node's asset can't be written yet",
    ),
    (
        "gpu fixture feature-compute-zone-video-invert:",
        "a video node's asset can't be written yet",
    ),
    (
        "gpu fixture feature-compute-zone-share:",
        "a scalar Declare's unused components are kept in the project, and `u32(1)` sets them to their defaults",
    ),
    (
        "gpu fixture feature-compute-zone-group-share:",
        "a scalar Declare's unused components are kept in the project, and `u32(1)` sets them to their defaults",
    ),
];

fn unknown(failures: Vec<String>) -> Vec<String> {
    failures
        .into_iter()
        .filter(|f| !KNOWN.iter().any(|(start, _)| f.starts_with(start)))
        .collect()
}

fn errors_text(errors: &[group_text::Error]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn printed_documents_round_trip_as_no_ops() {
    let mut failures = Vec::new();
    let models = fixture_models();
    let count = models.len();
    for (name, mut model) in models {
        let text = match document_text(&model) {
            Ok(text) => text,
            Err(error) => {
                failures.push(format!("{name}: documentAsText {error}"));
                continue;
            }
        };
        let checked = check(&text, &model, &[]);
        if !checked.errors.is_empty() {
            failures.push(format!("{name}: check\n{}", errors_text(&checked.errors)));
            continue;
        }
        let before = project_json_text(&model).expect("saves");
        let edit = match compile(&text, &model, &[]) {
            Ok(edit) => edit,
            Err(errors) => {
                failures.push(format!("{name}: compile\n{}", errors_text(&errors)));
                continue;
            }
        };
        let changing: Vec<&Value> = edit
            .commands
            .iter()
            .filter(|c| c["kind"] != "jumpToPath")
            .collect();
        if !changing.is_empty() {
            failures.push(format!(
                "{name}: {} commands, e.g. {}",
                changing.len(),
                changing[0]
            ));
            continue;
        }
        if let Err(error) = apply(&text, &mut model, &[]) {
            failures.push(format!("{name}: apply {error:?}"));
            continue;
        }
        if project_json_text(&model).expect("saves") != before
            || document_text(&model).as_deref() != Ok(text.as_str())
        {
            failures.push(format!(
                "{name}: applying the printed text changed the project"
            ));
        }
    }
    let failures = unknown(failures);
    assert!(
        failures.is_empty(),
        "of {count} projects:\n{}",
        failures.join("\n")
    );
}

/// The path from the root to the first instance of `key`, or `None` when no
/// instance of it is in the project.
fn instance_path(model: &GraphModel, key: &str) -> Option<Vec<String>> {
    let mut queue = vec![(ROOT_ID.to_owned(), Vec::<String>::new())];
    while let Some((doc_key, path)) = queue.pop() {
        let doc = model.project().document(&doc_key)?;
        for node in doc.nodes() {
            let Some(reference) = node.definition_ref() else {
                continue;
            };
            let mut here = path.clone();
            here.push(node.id.clone());
            if reference == key {
                return Some(here);
            }
            queue.push((reference.to_owned(), here));
        }
    }
    None
}

#[test]
fn every_group_text_applies_as_a_no_op_at_its_path() {
    let mut failures = Vec::new();
    let mut tested = 0;
    for (name, mut model) in fixture_models() {
        let keys: Vec<String> = model
            .project()
            .definitions
            .keys()
            .filter(|k| k.as_str() != ROOT_ID)
            .cloned()
            .collect();
        for key in keys {
            let Some(path) = instance_path(&model, &key) else {
                continue;
            };
            tested += 1;
            let text = match query(
                &model,
                json!({ "kind": "groupAsText", "args": { "reference": key } }),
            ) {
                Ok(value) => value["source"].as_str().expect("source").to_owned(),
                Err(error) => {
                    failures.push(format!("{name} {key}: groupAsText {error}"));
                    continue;
                }
            };
            let before = project_json_text(&model).expect("saves");
            if let Err(error) = apply(&text, &mut model, &path) {
                failures.push(format!("{name} {key}: {error:?}"));
                continue;
            }
            if project_json_text(&model).expect("saves") != before {
                failures.push(format!(
                    "{name} {key}: applying its text changed the project"
                ));
            }
        }
    }
    assert!(tested > 0, "no group was tested");
    let failures = unknown(failures);
    assert!(
        failures.is_empty(),
        "of {tested} groups:\n{}",
        failures.join("\n")
    );
}
