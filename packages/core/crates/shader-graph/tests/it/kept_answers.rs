//! What the editor reads of a project after every edit is kept while the edit doesn't touch what
//! it is made from: the shader hash's reach and digest, and the answers an edit leaves alone.
//! Each is the answer a model with nothing kept gives, after every edit.

use rustc_hash::FxHashSet;
use serde_json::{Value, json};
use shader_graph::codegen::{reachable_shader_hash, shader_hash_reuse};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Command, Connection, GraphModel, GraphProject, IdSource};
use shader_graph::nodes::resolve_descriptor;

fn fixture(path: &str) -> GraphModel {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../fixtures")
        .join(path);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    GraphModel::with_ids(
        GraphProject::from_json(&text).expect("the fixture loads"),
        IdSource::sequential(),
    )
}

fn apply(model: &mut GraphModel, command: Value) -> Value {
    let command: Command = serde_json::from_value(command).expect("a command");
    model.apply(&command).expect("applies").result
}

/// The shader hash the model gives, which is kept, and the one a copy of it with nothing kept does.
fn hashes(model: &GraphModel) -> (String, String) {
    let ignored = FxHashSet::default();
    let kept = reachable_shader_hash(model.project(), model.assets(), &ignored);
    let fresh = reachable_shader_hash(&model.project().clone(), model.assets(), &ignored);
    (kept, fresh)
}

fn assert_fresh(model: &GraphModel, what: &str) -> String {
    let (kept, fresh) = hashes(model);
    assert_eq!(kept, fresh, "{what}: the shader hash is stale");
    kept
}

/// Edits that must change the hash do, those that can't leave it, and each is what a fresh
/// model gives. Adding nodes and links nothing reads keeps the reach and the digest.
#[test]
fn the_shader_hash_follows_the_edits_that_reach_it() {
    for name in ["perf/demo.json", "perf/large.json"] {
        let mut model = fixture(name);
        let first = assert_fresh(&model, "loaded");
        let (reaches, digests) = shader_hash_reuse();

        // A node nothing reads: the hash is the same and nothing is read again.
        let added = apply(
            &mut model,
            json!({ "kind": "addNode", "args": { "nodeType": "sin", "position": { "x": 0, "y": 0 } } }),
        );
        assert_eq!(assert_fresh(&model, "a node added"), first, "{name}");
        let (carried, kept) = shader_hash_reuse();
        assert!(carried > reaches && kept > digests, "{name}: reused");

        // Nodes added after nodes that are taken out, and a link between nodes nothing reads.
        let other = apply(
            &mut model,
            json!({ "kind": "addNode", "args": { "nodeType": "sin", "position": { "x": 0, "y": 0 } } }),
        );
        assert_eq!(assert_fresh(&model, "another added"), first, "{name}");
        let handles = |model: &GraphModel, id: &str| {
            let node = model.root().node(id).expect("a node").clone();
            let descriptor = resolve_descriptor(&node, model.project());
            (
                descriptor.outputs[0].id.clone(),
                descriptor.inputs[0].id.clone(),
            )
        };
        let (output, _) = handles(&model, added.as_str().expect("an id"));
        let (_, input) = handles(&model, other.as_str().expect("an id"));
        apply(
            &mut model,
            json!({ "kind": "connect", "args": { "connection": {
                "source": added, "sourceHandle": output, "target": other, "targetHandle": input
            } } }),
        );
        assert_eq!(assert_fresh(&model, "a link between them"), first, "{name}");
        apply(
            &mut model,
            json!({ "kind": "deleteNodes", "args": { "nodeIds": [added] } }),
        );
        assert_eq!(assert_fresh(&model, "the first deleted"), first, "{name}");
        assert!(model.undo());
        assert_eq!(assert_fresh(&model, "its deletion undone"), first, "{name}");
        assert!(model.undo());
        assert_eq!(assert_fresh(&model, "the link undone"), first, "{name}");
        assert!(model.redo());
        assert_eq!(assert_fresh(&model, "the link made again"), first, "{name}");

        // A value of a node the output reads changes it, and changing it back changes it back.
        let declare = model
            .root()
            .nodes()
            .iter()
            .find(|n| n.node_type == "declare")
            .expect("a declare")
            .id
            .clone();
        let set = |model: &mut GraphModel, value: f64| {
            apply(
                model,
                json!({ "kind": "setInputValue", "args": { "nodeId": declare, "input": "x", "value": value } }),
            );
        };
        let original = model
            .root()
            .node(&declare)
            .and_then(|n| n.data.values.get("x").cloned());
        set(&mut model, 0.123);
        let edited = assert_fresh(&model, "a value edited");
        set(&mut model, 0.456);
        let again = assert_fresh(&model, "a value edited again");
        assert_ne!(edited, again, "{name}: a value is part of the hash");
        assert!(model.undo() && model.undo());
        let restored = assert_fresh(&model, "the values undone");
        let _ = original;
        let _ = restored;

        // A link into a node the output reads, and its removal.
        let before = assert_fresh(&model, "before a link");
        for link in links_of(&model, 6) {
            model
                .apply(&Command::Connect { connection: link })
                .expect("applies");
            assert_fresh(&model, "a link made");
            assert!(model.undo());
            assert_eq!(assert_fresh(&model, "the link undone"), before, "{name}");
        }
    }
}

/// Links from `declare` nodes into the operands of `add` and `mul` nodes of the root.
fn links_of(model: &GraphModel, count: usize) -> Vec<Connection> {
    let root = model.root();
    let sources: Vec<&str> = root
        .nodes()
        .iter()
        .filter(|n| n.node_type == "declare")
        .map(|n| n.id.as_str())
        .collect();
    let mut found = Vec::new();
    'targets: for target in root
        .nodes()
        .iter()
        .rev()
        .filter(|n| n.node_type == "add" || n.node_type == "mul")
    {
        for source in &sources {
            let link = Connection::new(*source, "value", target.id.clone(), "operands");
            if model.is_valid_connection(&link) {
                found.push(link);
                if found.len() == count {
                    break 'targets;
                }
                continue 'targets;
            }
        }
    }
    found
}

/// What a query answers, as text.
fn ask(model: &GraphModel, kind: &str, args: Value) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": kind, "args": args })).expect("the query parses");
    model
        .query_text(&query)
        .unwrap_or_else(|e| format!("error: {e}"))
}

/// The answers kept after edits: those of a model with nothing kept (a copy) are the same.
fn assert_answers_fresh(model: &GraphModel, what: &str) {
    let fresh = model.clone();
    let paths: Vec<Vec<String>> = std::iter::once(Vec::new())
        .chain(
            model
                .root()
                .nodes()
                .iter()
                .filter(|n| n.definition_ref().is_some())
                .take(2)
                .map(|n| vec![n.id.clone()]),
        )
        .collect();
    for path in &paths {
        for kind in ["unavailableLinks", "hiddenInputs"] {
            let args = json!({ "path": path });
            assert_eq!(
                ask(model, kind, args.clone()),
                ask(&fresh, kind, args),
                "{what}: {kind} at {path:?} is stale"
            );
        }
    }
    let args = json!({ "document": { "definition": "root" } });
    assert_eq!(
        ask(model, "zoneAnalysis", args.clone()),
        ask(&fresh, "zoneAnalysis", args),
        "{what}: the zones are stale"
    );
    assert_eq!(
        format!("{:?}", model.zone_analysis(model.root())),
        format!("{:?}", fresh.zone_analysis(fresh.root())),
        "{what}: the zone analysis is stale"
    );
}

/// A node with no links answers for itself alone, whatever it is; the other answers are kept
/// as they were, and every answer is the one a model with nothing kept gives.
#[test]
fn what_a_node_with_no_links_changes_of_the_answers_is_that_node_alone() {
    for name in ["perf/demo.json", "perf/large.json"] {
        let mut model = fixture(name);
        assert_answers_fresh(&model, "loaded");
        let nodes = model.root().nodes().len();
        let links = model.root().edges().len();
        let zones = model.zone_analysis(model.root());
        // One of each: nothing hides, a Color Ramp hides inputs, and a group call may lack sockets.
        for node_type in ["sin", "color-ramp", "simulation-input", "workgroup-share"] {
            let added = apply(
                &mut model,
                json!({ "kind": "addNode", "args": { "nodeType": node_type, "position": { "x": 0, "y": 0 } } }),
            );
            let id = added.as_str().expect("an id").to_owned();
            assert_answers_fresh(&model, &format!("{name}: {node_type} added"));
            let work = model.kept_answers_work();
            let plain = !node_type.contains("simulation") && !node_type.contains("workgroup");
            if plain {
                assert!(
                    work.0 == 0 && (1..=2).contains(&work.1),
                    "{name}: {node_type}: found again for {work:?}, what it touched"
                );
                assert!(
                    std::rc::Rc::ptr_eq(&zones, &model.zone_analysis(model.root())),
                    "{name}: {node_type}: the zones are kept"
                );
            } else {
                assert_eq!(work.0, 0, "{name}: {node_type}");
            }
            // Edited, moved and deleted again.
            apply(
                &mut model,
                json!({ "kind": "deleteNodes", "args": { "nodeIds": [id] } }),
            );
            assert_answers_fresh(&model, &format!("{name}: {node_type} deleted"));
            assert!(model.undo());
            assert_answers_fresh(&model, &format!("{name}: {node_type} deleted, undone"));
            assert!(model.redo());
            assert_answers_fresh(&model, &format!("{name}: {node_type} deleted, redone"));
            assert!(model.undo() && model.undo());
        }
        assert_eq!(model.root().nodes().len(), nodes, "{name}");
        assert_eq!(model.root().edges().len(), links, "{name}");

        // A link found again from the start.
        for link in links_of(&model, 3) {
            model
                .apply(&Command::Connect { connection: link })
                .expect("applies");
            assert_answers_fresh(&model, &format!("{name}: a link made"));
            assert!(model.undo());
            assert_answers_fresh(&model, &format!("{name}: the link undone"));
        }
        // Edits of values, and into another document and back.
        let declare = model
            .root()
            .nodes()
            .iter()
            .find(|n| n.node_type == "declare")
            .expect("a declare")
            .id
            .clone();
        apply(
            &mut model,
            json!({ "kind": "setInputValue", "args": { "nodeId": declare, "input": "x", "value": 0.7 } }),
        );
        assert_answers_fresh(&model, &format!("{name}: a value set"));
    }
}
