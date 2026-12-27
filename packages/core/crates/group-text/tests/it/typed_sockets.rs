//! A value stored on a socket is printed so that the text reads it back as the
//! type the socket has: every node, at every type it takes.

use group_text::build;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

use shader_graph::evaluate::{EvalOptions, evaluate_with};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::nodes::registered_nodes;
use shader_graph::types::{ScalarKind, TypeResolver, WgslType, input_family_key};

fn model_of(definition: &Value) -> GraphModel {
    let project = json!({
        "definitions": {
            "__root__": {
                "nodes": [{ "id": "grp", "type": "node-group", "data": {}, "position": { "x": 0, "y": 0 },
                            "group": { "definitionRef": "g", "locked": false } }],
                "edges": []
            },
            "g": definition
        }
    });
    let project = GraphProject::from_json(&project.to_string()).expect("a project");
    GraphModel::with_ids(project, IdSource::sequential())
}

/// The type and value of each output, as the group computes them.
fn computed(definition: &Value) -> Vec<(WgslType, Option<Vec<f64>>)> {
    let model = model_of(definition);
    definition["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .map(|output| {
            let id = output["id"].as_str().expect("an id");
            let ty = model.resolve_output_handle_type_at("grp", id, &[]);
            let value = evaluate_with(&model, "grp", id, &EvalOptions::default(), [0.5, 0.5]).ok();
            (ty, value)
        })
        .collect()
}

fn text_of(definition: &Value) -> Result<String, String> {
    let model = model_of(definition);
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": "g" } }))
            .expect("parses");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).map_err(|e| format!("{e:?}"))?)
            .expect("JSON");
    answer["source"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| answer.to_string())
}

/// What's wrong with printing `definition` and building the text, if anything.
fn round_trip(definition: &Value) -> Option<String> {
    let text = match text_of(definition) {
        Ok(text) => text,
        Err(message) => return Some(format!("doesn't print: {message}")),
    };
    let again = match build(&text) {
        Ok(mut built) => built.entries.pop().expect("a group").definition,
        Err(errors) => return Some(format!("doesn't build: {errors:?}\n{text}")),
    };
    let again = serde_json::to_value(&again).expect("serialises");
    let (before, after) = (computed(definition), computed(&again));
    // As text, so that a NaN equals itself.
    (format!("{before:?}") != format!("{after:?}"))
        .then(|| format!("{before:?} became {after:?}\n{text}"))
}

/// A value of `ty` whose components differ, as a node stores it.
fn stored(ty: WgslType, first: i64) -> Value {
    let component = |k: i64| match ty.kind() {
        ScalarKind::Bool => json!((first + k) % 2 == 1),
        ScalarKind::F32 => json!((first + k) as f64 + 0.5),
        ScalarKind::I32 => json!(-(first + k)),
        ScalarKind::U32 => json!(first + k),
    };
    if ty.components() == 1 {
        return component(0);
    }
    let mut vector = Map::new();
    for (k, name) in ["x", "y", "z", "w"]
        .iter()
        .take(ty.components())
        .enumerate()
    {
        vector.insert((*name).to_owned(), component(k as i64));
    }
    Value::Object(vector)
}

/// A group of one node, linked to from the group inputs `links` name by socket.
fn group(node: Value, output: &str, links: &[(&str, WgslType)]) -> Value {
    let mut nodes = vec![node];
    let mut edges = vec![
        json!({ "id": "e-out", "source": "n", "sourceHandle": output, "target": "out", "targetHandle": "o" }),
    ];
    let mut inputs = Vec::new();
    for (k, (socket, ty)) in links.iter().enumerate() {
        edges.push(json!({ "id": format!("e{k}"), "source": "in", "sourceHandle": format!("i{k}"), "target": "n", "targetHandle": socket }));
        inputs.push(json!({ "id": format!("i{k}"), "key": format!("p{k}"), "label": format!("p{k}"), "type": ty }));
    }
    if !links.is_empty() {
        nodes.push(json!({ "id": "in", "type": "group-input", "data": { "hideUnlinked": true }, "position": { "x": 0, "y": 0 } }));
    }
    nodes.push(json!({ "id": "out", "type": "group-output", "data": { "hideUnlinked": true }, "position": { "x": 0, "y": 0 } }));
    json!({
        "nodes": nodes, "edges": edges, "label": "G", "locked": true,
        "inputs": inputs, "outputs": [{ "id": "o", "key": "r", "label": "r" }]
    })
}

fn node(kind: &str, data: Value) -> Value {
    json!({ "id": "n", "type": kind, "data": data, "position": { "x": 0, "y": 0 } })
}

/// The types the sockets of the node `n` resolve to.
fn socket_types(definition: &Value) -> BTreeMap<String, WgslType> {
    let model = model_of(definition);
    let project = model.project();
    let found = project.resolve_node("n").expect("the node");
    TypeResolver::new()
        .resolve(project, found, &Default::default())
        .input_types
        .clone()
}

#[test]
fn every_node_keeps_the_types_of_its_stored_values() {
    let mut failures = Vec::new();
    let mut checked = 0;
    // A workgroup share can't be a group's output.
    for descriptor in registered_nodes()
        .iter()
        .filter(|d| !d.dev && d.type_id != "workgroup-share")
    {
        let kind = descriptor.type_id.as_str();
        let Some(output) = descriptor.outputs.first().map(|o| o.id.clone()) else {
            continue;
        };
        let mut families: BTreeMap<String, Vec<WgslType>> = BTreeMap::new();
        for input in &descriptor.inputs {
            let key = input_family_key(input, &descriptor.inputs);
            families.entry(key).or_insert_with(|| input.types.clone());
        }
        if let Some(family) = &descriptor.type_family {
            families.insert(family.key.clone(), family.types.clone());
        }
        families.retain(|_, types| {
            types
                .iter()
                .filter(|t| t.is_value() && !t.is_array())
                .count()
                > 1
        });
        for (family, ty) in families.iter().flat_map(|(f, types)| {
            types
                .iter()
                .filter(|t| t.is_value() && !t.is_array())
                .map(move |&ty| (f, ty))
        }) {
            let in_family: Vec<&str> = descriptor
                .inputs
                .iter()
                .filter(|i| input_family_key(i, &descriptor.inputs) == *family)
                .map(|i| i.id.as_str())
                .collect();
            // Each way the node can have this type: picked, or taken from one link.
            let ways = std::iter::once(None).chain(in_family.iter().take(1).map(Some));
            for linked in ways {
                let mut data = serde_json::to_value(&descriptor.default_data).expect("data");
                let links: Vec<(&str, WgslType)> =
                    linked.map(|socket| (*socket, ty)).into_iter().collect();
                if linked.is_none() {
                    data["types"] = json!({ family.clone(): ty });
                }
                let probe = group(node(kind, data.clone()), &output, &links);
                let types = socket_types(&probe);
                let mut values = Map::new();
                for (k, input) in descriptor.inputs.iter().enumerate() {
                    if links.iter().any(|(s, _)| *s == input.id) || input.frame {
                        continue;
                    }
                    let Some(&socket) = types
                        .get(&input.id)
                        .filter(|t| t.is_value() && !t.is_array())
                    else {
                        continue;
                    };
                    if input.control.is_some()
                        && socket.components() == 1
                        && !in_family.contains(&input.id.as_str())
                    {
                        continue;
                    }
                    values.insert(input.id.clone(), stored(socket, k as i64 * 4 + 1));
                }
                data["values"] = Value::Object(values);
                let definition = group(node(kind, data), &output, &links);
                // What the text has no syntax for is refused, which changes nothing.
                if text_of(&definition).is_err() {
                    continue;
                }
                checked += 1;
                if let Some(wrong) = round_trip(&definition) {
                    let way = if linked.is_some() { "linked" } else { "picked" };
                    failures.push(format!("{kind}<{ty}> {way}: {wrong}"));
                }
            }
        }
    }
    assert!(checked > 300, "only {checked} cases print");
    assert!(
        failures.is_empty(),
        "{} fail\n\n{}",
        failures.len(),
        failures.join("\n")
    );
}
