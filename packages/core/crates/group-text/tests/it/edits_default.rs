//! Edits on the default scene's root document, each checked for what it changes and nothing else.

use std::fs;
use std::path::Path;

use group_text::edit::apply;
use serde_json::Value;
use shader_graph::graph::group_text::node_handles;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::types::{InputValue, ScalarValue};

fn default_scene() -> GraphModel {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text = fs::read_to_string(root.join("packages/core/src/scenes/default.json"))
        .expect("the default scene");
    GraphModel::with_ids(
        GraphProject::from_json(&text).expect("loads"),
        IdSource::sequential(),
    )
}

/// Every root node as JSON, by id, so an edit's effect on each node can be compared.
fn snapshot(model: &GraphModel) -> Vec<(String, Value)> {
    model
        .project()
        .root()
        .nodes()
        .iter()
        .map(|n| (n.id.clone(), serde_json::to_value(n).expect("a node")))
        .collect()
}

#[test]
fn a_value_inside_a_frame_changes_only_that_value() {
    let mut model = default_scene();
    let before = snapshot(&model);
    let (handle, socket, number) = {
        let root = model.project().root();
        let handles = node_handles(root).expect("handles");
        root.nodes()
            .iter()
            .filter(|n| n.frame.is_some())
            .find_map(|n| {
                let handle = handles.get(&n.id)?.clone();
                n.data
                    .values
                    .iter()
                    .find_map(|(socket, value)| match value {
                        InputValue::Scalar(ScalarValue::Num(x)) => {
                            Some((handle.clone(), socket.clone(), *x))
                        }
                        _ => None,
                    })
            })
            .expect("a number inside a frame")
    };
    let text = format!("{handle}.{socket} = {}", number + 0.25);
    let applied = apply(&text, &mut model, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(applied.report.changed.len(), 1, "{:?}", applied.report);

    let after = snapshot(&model);
    assert_eq!(before.len(), after.len());
    let changed: Vec<&String> = before
        .iter()
        .zip(&after)
        .filter(|(a, b)| a != b)
        .map(|((id, _), _)| id)
        .collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    let node = model.project().root().node(changed[0]).expect("the node");
    assert_eq!(
        node.data.values.get(&socket),
        Some(&InputValue::Scalar(ScalarValue::Num(number + 0.25)))
    );
    assert!(node.frame.is_some(), "the node stays in its frame");
}
