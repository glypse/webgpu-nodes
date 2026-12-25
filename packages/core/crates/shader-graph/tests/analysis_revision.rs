//! The analysis revision never serves a stale answer: over every project of the fixtures and
//! every scenario, after each edit, the pass, frame value and hidden input answers of a model
//! whose analysis revision is the one an answer was kept at equal a fresh answer.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Command, GraphModel, GraphProject, IdSource};
use shader_graph::nodes::resolve_descriptor;
use shader_graph::passes::is_size_input;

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

/// The project a fixture file holds, and the commands it carries.
fn read_project(path: &Path) -> Option<(GraphProject, Vec<Value>)> {
    let value: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let commands = value
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let project = value.get("project").cloned().unwrap_or(value);
    project.get("definitions")?;
    Some((
        GraphProject::from_json(&project.to_string()).ok()?,
        commands,
    ))
}

/// Every project the fixtures hold, with the commands of the scenario it comes from.
fn projects() -> Vec<(PathBuf, GraphProject, Vec<Value>)> {
    let fixtures = repo_root().join("fixtures");
    let mut paths = json_files(&fixtures.join("scenarios"));
    let gpu = fs::read_dir(fixtures.join("gpu")).expect("the gpu fixtures are there");
    let mut gpu: Vec<PathBuf> = gpu
        .filter_map(|e| e.ok().map(|e| e.path().join("project.json")))
        .filter(|p| p.exists())
        .collect();
    gpu.sort();
    paths.extend(gpu);
    paths.extend(json_files(&fixtures.join("perf")));
    paths.extend(json_files(&repo_root().join("packages/core/src/scenes")));
    paths
        .into_iter()
        .filter_map(|path| read_project(&path).map(|(p, c)| (path, p, c)))
        .collect()
}

/// Small deterministic random numbers: the same edits on every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count.max(1) as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        items.get(self.below(items.len()))
    }
}

fn query(model: &GraphModel, kind: &str, path: &[String]) -> String {
    let query: Query = serde_json::from_value(json!({ "kind": kind, "args": { "path": path } }))
        .expect("the query parses");
    model
        .query_text(&query)
        .unwrap_or_else(|e| format!("error: {e}"))
}

/// The answers the editor keeps by the analysis revision: at the root, and inside some groups.
fn answers(model: &GraphModel) -> BTreeMap<String, String> {
    let mut paths: Vec<Vec<String>> = vec![Vec::new()];
    paths.extend(
        model
            .root()
            .nodes()
            .iter()
            .filter(|n| n.definition_ref().is_some())
            .take(3)
            .map(|n| vec![n.id.clone()]),
    );
    let mut out = BTreeMap::new();
    for path in &paths {
        for kind in ["passLinks", "frameValueAnalysis", "hiddenInputs"] {
            // A path that stopped being a document answers with its error, which is an answer.
            out.insert(format!("{kind} {path:?}"), query(model, kind, path));
        }
    }
    let renders: Query =
        serde_json::from_value(json!({ "kind": "passRenders" })).expect("the query parses");
    out.insert(
        "passRenders".to_owned(),
        model
            .query_text(&renders)
            .unwrap_or_else(|e| format!("error: {e}")),
    );
    out
}

/// What a front end holding answers by the analysis revision would serve.
#[derive(Default)]
struct Kept {
    revision: Option<u64>,
    answers: BTreeMap<String, String>,
    /// Checks that found the revision unmoved, so the kept answers were served.
    served: usize,
    /// Of those, the ones after an edit of a stored value.
    served_after_values: usize,
}

impl Kept {
    fn check(&mut self, model: &GraphModel, what: &str, value_edit: bool) {
        // An edit that can't change the groups the project refers to skips giving it the library
        // documents they reach: it holds the same documents as one given them now.
        let mut registered = model.project().clone();
        shader_graph::library::register(&mut registered);
        assert_eq!(
            registered.definitions.keys().collect::<Vec<_>>(),
            model.project().definitions.keys().collect::<Vec<_>>(),
            "{what}: the project lacks library documents it reaches"
        );
        // The zones the model shares are those a fresh analysis finds.
        let options = shader_graph::zones::zone_options(model.project());
        for doc in std::iter::once(model.root()).chain(model.project().definitions.values().take(3))
        {
            let fresh = shader_graph::zones::analyze_zones_checked(
                model.resolver(),
                model.project(),
                doc,
                doc.nodes(),
                doc.edges(),
                &options,
            );
            assert_eq!(
                format!("{:?}", model.zone_analysis(doc)),
                format!("{fresh:?}"),
                "{what}: the zones of a document are stale"
            );
        }
        let revision = model.project().analysis_revision();
        let fresh = answers(model);
        if self.revision == Some(revision) {
            self.served += 1;
            self.served_after_values += usize::from(value_edit);
            for (key, kept) in &self.answers {
                assert_eq!(
                    fresh.get(key),
                    Some(kept),
                    "{what}: the answer {key} is stale at analysis revision {revision}"
                );
            }
        } else {
            self.revision = Some(revision);
            self.answers = fresh;
        }
    }
}

/// A command a random edit makes, from the state of `model`.
fn random_command(model: &GraphModel, random: &mut Random) -> Option<(Value, bool)> {
    let root = model.root();
    let nodes = root.nodes();
    let node = random.pick(nodes)?;
    Some(match random.below(10) {
        0..=5 => {
            let descriptor = resolve_descriptor(node, model.project());
            let mut inputs: Vec<String> = descriptor.inputs.iter().map(|i| i.id.clone()).collect();
            inputs.extend(node.data.values.keys().cloned());
            let input = random.pick(&inputs)?.clone();
            let value = [
                json!(0),
                json!(1),
                json!(2),
                json!(3),
                json!(0.5),
                json!(300),
                json!(-1),
            ];
            let value = if random.below(8) == 0 {
                Value::Null
            } else {
                random.pick(&value)?.clone()
            };
            (
                json!({ "kind": "setInputValue", "args": { "nodeId": node.id, "input": input, "value": value } }),
                true,
            )
        }
        6 => {
            let source = random.pick(nodes)?;
            let outputs = resolve_descriptor(source, model.project());
            let output = random.pick(&outputs.outputs)?;
            let inputs = resolve_descriptor(node, model.project());
            let input = random.pick(&inputs.inputs)?;
            (
                json!({ "kind": "connect", "args": { "connection": {
                    "source": source.id, "sourceHandle": output.id,
                    "target": node.id, "targetHandle": input.id
                } } }),
                false,
            )
        }
        7 => (
            json!({ "kind": "deleteNodes", "args": { "nodeIds": [node.id] } }),
            false,
        ),
        8 => (json!({ "kind": "undo" }), false),
        _ => (json!({ "kind": "redo" }), false),
    })
}

/// The inputs of the root's nodes an analysis may read a stored value of: those of a group node
/// that an enum or a `compiled` handle takes, a Color Ramp's space, an Index Switch's index and
/// the sizes of textures and buffers.
fn read_inputs(model: &GraphModel) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for node in model.root().nodes() {
        let descriptor = resolve_descriptor(node, model.project());
        let definition = node
            .definition_ref()
            .and_then(|reference| model.project().document(reference));
        for input in &descriptor.inputs {
            let in_group = definition.is_some_and(|definition| {
                definition.inputs.iter().any(|handle| {
                    handle.id == input.id
                        && (handle.variants.is_some() || handle.compiled == Some(true))
                })
            });
            if in_group
                || (node.node_type == "color-ramp" && input.id == "space")
                || input.id == "index"
                || is_size_input(&input.id)
            {
                found.push((node.id.clone(), input.id.clone()));
            }
        }
    }
    found
}

#[test]
fn a_kept_answer_equals_a_fresh_one_after_every_edit() {
    let mut served = 0;
    let mut served_after_values = 0;
    let mut moved_by_values = 0;
    let projects = projects();
    assert!(projects.len() > 300, "the fixtures hold projects");
    for (at, (path, project, commands)) in projects.into_iter().enumerate() {
        let name = path.display().to_string();
        let mut model = GraphModel::with_ids(project, IdSource::sequential());
        let mut kept = Kept::default();
        kept.check(&model, &format!("{name}, loaded"), false);
        // The scenario's own commands cover every kind of edit it was written for.
        for (index, command) in commands.iter().enumerate() {
            if let Ok(command) = serde_json::from_value::<Command>(command.clone()) {
                let _ = model.apply(&command);
            }
            kept.check(&model, &format!("{name}, command {index}"), false);
        }
        // Every value of the inputs an analysis may read, each in turn.
        for (node, input) in read_inputs(&model).into_iter().take(4) {
            for value in [json!(0), json!(1), json!(2), json!(3)] {
                let command = json!({ "kind": "setInputValue", "args": { "nodeId": node, "input": input, "value": value } });
                if let Ok(command) = serde_json::from_value::<Command>(command) {
                    let _ = model.apply(&command);
                }
                kept.check(&model, &format!("{name}, {node}.{input} = {value}"), false);
            }
        }
        let mut random = Random(0x9E37_79B9_7F4A_7C15 ^ (at as u64 + 1));
        for step in 0..8 {
            let Some((command, value_edit)) = random_command(&model, &mut random) else {
                break;
            };
            let before = model.project().analysis_revision();
            if let Ok(command) = serde_json::from_value::<Command>(command) {
                let _ = model.apply(&command);
            }
            moved_by_values +=
                usize::from(value_edit && model.project().analysis_revision() != before);
            kept.check(&model, &format!("{name}, random edit {step}"), value_edit);
        }
        served += kept.served;
        served_after_values += kept.served_after_values;
    }
    assert!(
        served_after_values > 100,
        "plain values leave the revision alone ({served_after_values} of {served} served)"
    );
    assert!(
        moved_by_values > 0,
        "a value that an analysis reads moves the revision"
    );
}

#[test]
fn a_plain_number_leaves_the_revision_and_a_setting_moves_it() {
    let (project, _) = read_project(&repo_root().join("packages/core/src/scenes/default.json"))
        .expect("the default scene loads");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let declare = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "declare")
        .map(|n| n.id.clone())
        .expect("the scene has a declare node");
    let before = model.project().analysis_revision();
    let content = model.project().content_revision();
    model.set_input_value(&declare, "x", Some(0.75.into()));
    assert!(model.project().content_revision() > content);
    assert_eq!(model.project().analysis_revision(), before);
    let setting = model.root().nodes().iter().find_map(|n| {
        n.data
            .settings
            .keys()
            .next()
            .map(|key| (n.id.clone(), key.clone()))
    });
    if let Some((node, key)) = setting {
        model.update_node_data(&node, |data| {
            data.settings.insert(key, "changed".to_owned());
        });
        assert!(model.project().analysis_revision() > before);
    }
}

#[test]
fn a_value_stored_or_removed_moves_the_revision() {
    let mut model = GraphModel::with_ids(GraphProject::default(), IdSource::sequential());
    let command = serde_json::from_value::<Command>(
        json!({ "kind": "addNode", "args": { "nodeType": "sample-texture", "position": { "x": 0, "y": 0 } } }),
    )
    .expect("the command parses");
    model.apply(&command).expect("a sample is added");
    let sample = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "sample-texture")
        .map(|n| n.id.clone())
        .expect("the sample is there");
    let edits = [
        (json!([0.5, 0.5]), true),
        (json!([0.25, 0.5]), false),
        (Value::Null, true),
    ];
    for (value, moves) in edits {
        let before = model.project().analysis_revision();
        let command = serde_json::from_value::<Command>(
            json!({ "kind": "setInputValue", "args": { "nodeId": sample, "input": "uv", "value": value } }),
        )
        .expect("the command parses");
        model.apply(&command).expect("the value is set");
        assert_eq!(
            model.project().analysis_revision() != before,
            moves,
            "a UV of {value}"
        );
    }
}

#[test]
fn a_model_holding_only_what_it_reaches_gains_the_library_groups_an_edit_reaches() {
    let mut model = GraphModel::with_ids_replacing_reached(
        GraphProject::default(),
        IdSource::sequential(),
        &[],
    );
    // A group that nests others when the library has one, so the documents it reaches are more than its own.
    let entries = shader_graph::library::entries();
    let entry = entries
        .iter()
        .find(|entry| entry.definition.group_refs().next().is_some())
        .or_else(|| entries.first())
        .expect("the library has groups");
    assert!(!model.project().definitions.contains_key(&entry.reference));
    let document = |nodes: Value| -> Command {
        serde_json::from_value(json!({ "kind": "replaceDefinition", "args": {
            "definitionRef": "mine", "definition": { "nodes": nodes, "edges": [] }
        } }))
        .expect("a command")
    };
    let empty: Command = serde_json::from_value(json!({ "kind": "addDefinition", "args": {
        "definitionRef": "mine", "definition": { "nodes": [], "edges": [] }
    } }))
    .expect("a command");
    model.apply(&empty).expect("the group is added");
    let nodes = json!([{
        "id": "inner", "type": "group", "data": {}, "position": { "x": 0, "y": 0 },
        "group": { "definitionRef": entry.reference, "locked": true }
    }]);
    model
        .apply(&document(nodes))
        .expect("the group is replaced");
    assert!(
        model.project().definitions.contains_key(&entry.reference),
        "the document the edit reaches is held"
    );
    for nested in entry.definition.group_refs() {
        assert!(
            model.project().definitions.contains_key(nested),
            "{nested} is reached"
        );
    }
}
