//! Minimal documents that print and compile back as no-ops. Each reproduces one
//! kind of link the matcher used to miss, so it re-added a node that was there.
//! Each node under test is read by a consumer, so the printer writes it inline and
//! the matcher finds it by its structure rather than by its handle.

use group_text::edit::compile;
use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn model_of(nodes: Value, edges: Value) -> GraphModel {
    let project = GraphProject::from_json(
        &json!({ "definitions": { "__root__": { "nodes": nodes, "edges": edges } } }).to_string(),
    )
    .expect("a project");
    GraphModel::with_ids(project, IdSource::sequential())
}

fn printed(model: &GraphModel) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("parses");
    model.query(&query).expect("answers")["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

/// The commands that would change the model when the model's own text is compiled back.
fn changes_on_round_trip(model: &GraphModel) -> Vec<Value> {
    let text = printed(model);
    let edit = compile(&text, model, &[]).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{text}\n{}", lines.join("\n"))
    });
    edit.commands
        .into_iter()
        .filter(|c| c["kind"] != "jumpToPath")
        .collect()
}

fn compare_node(id: &str) -> Value {
    json!({ "id": id, "type": "compare", "position": { "x": 400, "y": 0 },
            "data": { "values": { "b": 0 }, "settings": { "op": ">" } } })
}

#[test]
fn a_constant_feeding_a_node_keeps_its_node() {
    let model = model_of(
        json!([
            { "id": "d", "type": "declare", "position": { "x": 0, "y": 0 },
              "data": { "values": { "x": 0, "y": 0, "z": 0, "w": 0 }, "types": { "declare": "i32" } } },
            { "id": "c", "type": "compare", "position": { "x": 200, "y": 0 },
              "data": { "values": { "b": 0 }, "settings": { "op": ">" } } },
            compare_node("r")
        ]),
        json!([
            { "id": "e1", "source": "d", "target": "c", "sourceHandle": "value", "targetHandle": "a" },
            { "id": "e2", "source": "c", "target": "r", "sourceHandle": "result", "targetHandle": "a" }
        ]),
    );
    let changes = changes_on_round_trip(&model);
    assert!(changes.is_empty(), "{changes:?}");
}

#[test]
fn a_link_through_an_unlabelled_reroute_matches_its_source() {
    let model = model_of(
        json!([
            { "id": "d", "type": "declare", "position": { "x": 0, "y": 0 },
              "data": { "values": { "x": 0, "y": 0, "z": 0, "w": 0 }, "types": { "declare": "i32" } } },
            { "id": "rr", "type": "reroute", "position": { "x": 100, "y": 0 }, "data": {} },
            { "id": "c", "type": "compare", "position": { "x": 200, "y": 0 },
              "data": { "values": { "b": 0 }, "settings": { "op": ">" } } },
            compare_node("r")
        ]),
        json!([
            { "id": "e1", "source": "d", "target": "rr", "sourceHandle": "value", "targetHandle": "in" },
            { "id": "e2", "source": "rr", "target": "c", "sourceHandle": "out", "targetHandle": "a" },
            { "id": "e3", "source": "c", "target": "r", "sourceHandle": "result", "targetHandle": "a" }
        ]),
    );
    let changes = changes_on_round_trip(&model);
    assert!(changes.is_empty(), "{changes:?}");
}

#[test]
fn variadic_operands_match_whatever_order_their_ids_sort_in() {
    let model = model_of(
        json!([
            { "id": "m", "type": "max", "position": { "x": 200, "y": 0 }, "data": {} },
            { "id": "z", "type": "delta", "position": { "x": 0, "y": 0 }, "data": {} },
            { "id": "a", "type": "delta", "position": { "x": 0, "y": 100 }, "data": {} },
            compare_node("r")
        ]),
        json!([
            { "id": "e1", "source": "z", "target": "m", "sourceHandle": "delta", "targetHandle": "operands" },
            { "id": "e2", "source": "a", "target": "m", "sourceHandle": "delta", "targetHandle": "operands" },
            { "id": "e3", "source": "m", "target": "r", "sourceHandle": "result", "targetHandle": "a" }
        ]),
    );
    let changes = changes_on_round_trip(&model);
    assert!(changes.is_empty(), "{changes:?}");
}

#[test]
fn a_variadic_literal_matches_its_declare_with_unread_components() {
    let model = model_of(
        json!([
            { "id": "m", "type": "max", "position": { "x": 200, "y": 0 }, "data": {} },
            { "id": "t", "type": "delta", "position": { "x": 0, "y": 0 }, "data": {} },
            { "id": "d", "type": "declare", "position": { "x": 0, "y": 100 },
              "data": { "values": { "x": 0.001, "y": 0.001, "z": 0.001, "w": 0.001 }, "types": { "declare": "f32" } } },
            compare_node("r")
        ]),
        json!([
            { "id": "e1", "source": "t", "target": "m", "sourceHandle": "delta", "targetHandle": "operands" },
            { "id": "e2", "source": "d", "target": "m", "sourceHandle": "value", "targetHandle": "operands" },
            { "id": "e3", "source": "m", "target": "r", "sourceHandle": "result", "targetHandle": "a" }
        ]),
    );
    let changes = changes_on_round_trip(&model);
    assert!(changes.is_empty(), "{changes:?}");
}
