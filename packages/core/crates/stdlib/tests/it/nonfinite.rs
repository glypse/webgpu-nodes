//! Non-finite scalars through the library's groups on the CPU. Pad Vector
//! keeps an infinite or NaN scalar in x and gives y, z and w positive zeros,
//! as a Declare's constants are. Hash takes integers, so a float link into it
//! converts as WGSL's CPU rules say: saturating, and NaN to 0.

use serde_json::{Value, json};
use shader_graph::evaluate::evaluate;
use shader_graph::graph::{GraphModel, GraphProject, GroupSide, IdSource};
use shader_graph::library;

fn declare(id: &str, ty: &str, x: f64) -> Value {
    json!({
        "id": id,
        "type": "declare",
        "data": { "types": { "declare": ty }, "values": { "x": x } },
        "position": { "x": 0, "y": 0 }
    })
}

/// A node of the library group `group`, by its id.
fn group(id: &str, group: &str) -> Value {
    let reference = library::entries()
        .iter()
        .find(|e| e.id == group)
        .unwrap_or_else(|| panic!("{group} is in the library"))
        .reference
        .clone();
    json!({
        "id": id,
        "type": "node-group",
        "data": {},
        "position": { "x": 0, "y": 0 },
        "group": { "definitionRef": reference, "locked": true }
    })
}

/// The handle id of the group `group`'s socket labelled `label` (sockets are
/// linked by their ids, which the labels name).
fn socket(group: &str, side: GroupSide, label: &str) -> String {
    let entry = library::entries()
        .iter()
        .find(|e| e.id == group)
        .unwrap_or_else(|| panic!("{group} is in the library"));
    entry
        .definition()
        .interface(side)
        .iter()
        .find(|h| h.label == label)
        .unwrap_or_else(|| panic!("{group} has no socket \"{label}\""))
        .id
        .clone()
}

fn edge(id: &str, source: &str, target: &str, from: &str, to: &str) -> Value {
    json!({ "id": id, "source": source, "target": target, "sourceHandle": from, "targetHandle": to })
}

/// The root document with `nodes` and `edges`, the library registered.
fn model(nodes: Vec<Value>, edges: Vec<Value>) -> GraphModel {
    let root = json!({
        "definitions": { "__root__": { "nodes": nodes, "edges": edges } },
        "settings": {
            "canvas": { "width": 16, "height": 16, "followPreview": false },
            "timing": { "fps": 60, "realtime": true },
            "colorSpace": "srgb"
        },
        "assets": []
    });
    let mut project = GraphProject::from_json(&root.to_string()).expect("the project loads");
    library::register(&mut project);
    GraphModel::with_ids(project, IdSource::sequential())
}

/// A root with `inf` (1e39, past f32's range, so infinity) and `nan` (inf - inf)
/// feeding Pad Vector as `pad-inf` and `pad-nan`.
fn pad_model() -> GraphModel {
    model(
        vec![
            declare("inf", "f32", 1e39),
            json!({ "id": "nan", "type": "sub", "data": {}, "position": { "x": 0, "y": 0 } }),
            group("pad-inf", "std-pad-vector"),
            group("pad-nan", "std-pad-vector"),
        ],
        vec![
            edge("a", "inf", "nan", "value", "a"),
            edge("b", "inf", "nan", "value", "b"),
            edge(
                "c",
                "inf",
                "pad-inf",
                "value",
                &socket("std-pad-vector", GroupSide::Input, "Vector"),
            ),
            edge(
                "d",
                "nan",
                "pad-nan",
                "result",
                &socket("std-pad-vector", GroupSide::Input, "Vector"),
            ),
        ],
    )
}

fn assert_positive_zeros(padded: &[f64]) {
    assert_eq!(padded.len(), 4, "{padded:?}");
    for zero in &padded[1..] {
        assert_eq!(
            zero.to_bits(),
            0.0_f64.to_bits(),
            "a positive zero: {padded:?}"
        );
    }
}

#[test]
fn pad_vector_keeps_an_infinite_scalar_and_zeroes_the_rest() {
    let model = pad_model();
    let padded = evaluate(
        &model,
        "pad-inf",
        &socket("std-pad-vector", GroupSide::Output, "Padded"),
    )
    .expect("pad of infinity");
    assert!(padded[0].is_infinite() && padded[0] > 0.0, "{padded:?}");
    assert_positive_zeros(&padded);
}

#[test]
fn pad_vector_keeps_a_nan_scalar_and_zeroes_the_rest() {
    let model = pad_model();
    let padded = evaluate(
        &model,
        "pad-nan",
        &socket("std-pad-vector", GroupSide::Output, "Padded"),
    )
    .expect("pad of NaN");
    assert!(padded[0].is_nan(), "{padded:?}");
    assert_positive_zeros(&padded);
}

#[test]
fn hash_reads_a_non_finite_float_as_the_integer_it_converts_to() {
    let hash_in = socket("std-hash", GroupSide::Input, "Value");
    let hash_out = socket("std-hash", GroupSide::Output, "Hash");
    let model = model(
        vec![
            declare("inf", "f32", 1e39),
            declare("nan-source", "f32", 1e39),
            json!({ "id": "nan", "type": "sub", "data": {}, "position": { "x": 0, "y": 0 } }),
            declare("max", "i32", 2147483647.0),
            declare("zero", "i32", 0.0),
            group("hash-inf", "std-hash"),
            group("hash-max", "std-hash"),
            group("hash-nan", "std-hash"),
            group("hash-zero", "std-hash"),
        ],
        vec![
            edge("a", "nan-source", "nan", "value", "a"),
            edge("b", "nan-source", "nan", "value", "b"),
            edge("c", "inf", "hash-inf", "value", &hash_in),
            edge("d", "max", "hash-max", "value", &hash_in),
            edge("e", "nan", "hash-nan", "result", &hash_in),
            edge("f", "zero", "hash-zero", "value", &hash_in),
        ],
    );
    let hash = |id: &str| evaluate(&model, id, &hash_out).unwrap_or_else(|e| panic!("{id}: {e:?}"));
    assert_eq!(
        hash("hash-inf"),
        hash("hash-max"),
        "infinity saturates to i32::MAX"
    );
    assert_eq!(hash("hash-nan"), hash("hash-zero"), "NaN converts to 0");
    assert_ne!(
        hash("hash-inf"),
        hash("hash-zero"),
        "the links carry their values"
    );
}
