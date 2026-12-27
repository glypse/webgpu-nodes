//! What `changes_since` reports after edits, and undo.

use std::collections::BTreeMap;

use shader_graph::graph::{GraphModel, GraphProject, IdSource, Point, ROOT_ID};

fn model() -> GraphModel {
    GraphModel::with_ids(GraphProject::default(), IdSource::sequential())
}

#[test]
fn moving_one_node_upserts_only_that_node() {
    let mut model = model();
    let id = model
        .add_node("declare", Point::new(0.0, 0.0))
        .expect("a declare node");
    let before = model.revision(ROOT_ID);
    model.move_nodes(
        &BTreeMap::from([(id.clone(), Point::new(0.0, 0.0))]),
        Point::new(5.0, 7.0),
    );
    let patch = model.changes_since(ROOT_ID, before);
    assert_eq!(patch.upserted_nodes.len(), 1);
    assert_eq!(patch.upserted_nodes[0].id, id);
    assert_eq!(patch.upserted_nodes[0].position, Point::new(5.0, 7.0));
    assert!(patch.upserted_edges.is_empty());
    assert!(patch.removed_node_ids.is_empty());
    assert!(patch.removed_edge_ids.is_empty());
    assert!(patch.revision > before);
}

#[test]
fn an_unchanged_document_has_an_empty_patch() {
    let mut model = model();
    model.add_node("declare", Point::new(0.0, 0.0));
    let now = model.revision(ROOT_ID);
    let patch = model.changes_since(ROOT_ID, now);
    assert!(patch.upserted_nodes.is_empty());
    assert!(patch.removed_node_ids.is_empty());
    assert_eq!(patch.revision, now);
}

#[test]
fn everything_since_zero_is_the_whole_document() {
    let mut model = model();
    let a = model.add_node("declare", Point::new(0.0, 0.0)).expect("a");
    let b = model.add_node("declare", Point::new(1.0, 0.0)).expect("b");
    let patch = model.changes_since(ROOT_ID, 0);
    let mut ids: Vec<&str> = patch.upserted_nodes.iter().map(|n| n.id.as_str()).collect();
    ids.sort_unstable();
    let mut wanted = vec![a.as_str(), b.as_str(), model.root().nodes()[0].id.as_str()];
    wanted.sort_unstable();
    assert_eq!(ids, wanted);
}

#[test]
fn deleting_reports_removed_ids() {
    let mut model = model();
    let id = model
        .add_node("declare", Point::new(0.0, 0.0))
        .expect("a declare node");
    let before = model.revision(ROOT_ID);
    assert!(model.delete_nodes(std::slice::from_ref(&id), &[]));
    let patch = model.changes_since(ROOT_ID, before);
    assert_eq!(patch.removed_node_ids, vec![id]);
    assert!(patch.upserted_nodes.is_empty());
}

#[test]
fn undoing_a_move_upserts_the_node_at_its_old_place() {
    let mut model = model();
    let id = model
        .add_node("declare", Point::new(3.0, 4.0))
        .expect("a declare node");
    model.move_nodes(
        &BTreeMap::from([(id.clone(), Point::new(3.0, 4.0))]),
        Point::new(10.0, 10.0),
    );
    let moved = model.revision(ROOT_ID);
    assert!(model.undo());
    let patch = model.changes_since(ROOT_ID, moved);
    assert_eq!(patch.upserted_nodes.len(), 1);
    assert_eq!(patch.upserted_nodes[0].id, id);
    assert_eq!(patch.upserted_nodes[0].position, Point::new(3.0, 4.0));
}

#[test]
fn undoing_an_addition_removes_the_node() {
    let mut model = model();
    let before = model.revision(ROOT_ID);
    let id = model
        .add_node("declare", Point::new(0.0, 0.0))
        .expect("a declare node");
    assert!(model.undo());
    let patch = model.changes_since(ROOT_ID, before);
    assert_eq!(patch.removed_node_ids, vec![id]);
    assert!(patch.upserted_nodes.is_empty());
}
