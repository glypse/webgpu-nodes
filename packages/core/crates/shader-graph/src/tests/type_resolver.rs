//! The type resolver on projects built from JSON: chains, invalidation,
//! cloning, group frame inputs, and what a saved file may say about types.

use serde_json::{Value, json};
use std::rc::Rc;

use crate::graph::{GraphProject, ROOT_ID};
use crate::nodes::resolve_descriptor;
use crate::passes::{ItemSizeMode, TextureFormat};
use crate::types::{
    CustomSockets, EnumVariant, HandleDef, InputValue, NodeData, ResolvedNodeTypes, TypeBindings,
    TypeResolver, WgslType, ZoneItem, enum_value,
};

fn node(id: &str, node_type: &str, data: Value) -> Value {
    json!({ "id": id, "type": node_type, "data": data, "position": { "x": 0, "y": 0 } })
}

fn edge(source: &str, source_handle: &str, target: &str, target_handle: &str) -> Value {
    json!({
        "id": format!("{source}.{source_handle}->{target}.{target_handle}"),
        "source": source,
        "sourceHandle": source_handle,
        "target": target,
        "targetHandle": target_handle,
    })
}

fn project(definitions: Value) -> GraphProject {
    let mut project: GraphProject =
        serde_json::from_value(json!({ "definitions": definitions })).expect("the project parses");
    project.reindex();
    project
}

fn root_of(nodes: Vec<Value>, edges: Vec<Value>) -> GraphProject {
    project(json!({ ROOT_ID: { "nodes": nodes, "edges": edges } }))
}

fn resolved(resolver: &TypeResolver, project: &GraphProject, id: &str) -> Rc<ResolvedNodeTypes> {
    let node = project.resolve_node(id).expect("the node exists");
    resolver.resolve(project, node, &TypeBindings::new())
}

fn handle_of(resolver: &TypeResolver, project: &GraphProject, id: &str, handle: &str) -> WgslType {
    resolved(resolver, project, id).output_handle_type(handle)
}

fn output_of(resolver: &TypeResolver, project: &GraphProject, id: &str) -> WgslType {
    resolved(resolver, project, id).output_type
}

/// `declare` of `ty` feeding an `add`, which feeds another: a three-node line.
fn line(ty: &str) -> GraphProject {
    root_of(
        vec![
            node("a", "declare", json!({ "types": { "declare": ty } })),
            node("b", "add", json!({})),
            node("c", "add", json!({})),
            node("d", "time", json!({})),
        ],
        vec![
            edge("a", "value", "b", "operands"),
            edge("b", "result", "c", "operands"),
        ],
    )
}

#[test]
fn a_chain_resolves_on_a_thread_with_a_small_stack() {
    const LINKS: usize = 3000;
    let mut nodes = vec![node(
        "n0",
        "declare",
        json!({ "types": { "declare": "vec3f" } }),
    )];
    let mut edges = Vec::new();
    for i in 1..=LINKS {
        nodes.push(node(&format!("n{i}"), "add", json!({})));
        let source_handle = if i == 1 { "value" } else { "result" };
        edges.push(edge(
            &format!("n{}", i - 1),
            source_handle,
            &format!("n{i}"),
            "operands",
        ));
    }
    let last = format!("n{LINKS}");
    let ty = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let project = root_of(nodes, edges);
            let resolver = TypeResolver::new();
            output_of(&resolver, &project, &last)
        })
        .expect("the thread starts")
        .join()
        .expect("the chain resolves without overflowing the stack");
    assert_eq!(ty, WgslType::Vec3f);
}

#[test]
fn a_cycle_of_links_resolves_without_looping() {
    let project = root_of(
        vec![node("x", "add", json!({})), node("y", "add", json!({}))],
        vec![
            edge("x", "result", "y", "operands"),
            edge("y", "result", "x", "operands"),
        ],
    );
    let resolver = TypeResolver::new();
    assert_eq!(output_of(&resolver, &project, "x"), WgslType::F32);
}

#[test]
fn invalidating_a_node_drops_what_is_downstream_only() {
    let mut project = line("f32");
    let resolver = TypeResolver::new();
    assert_eq!(output_of(&resolver, &project, "c"), WgslType::F32);
    let unrelated = resolved(&resolver, &project, "d");

    let a = project.resolve_node("a").expect("a").clone();
    project.root_mut().edit_node("a", |n| {
        n.data.types.insert("declare".to_owned(), WgslType::Vec3f);
    });
    assert_eq!(a.data.types.get("declare"), Some(&WgslType::F32));

    let dropped = resolver.invalidate(&project, &["a"]);
    assert_eq!(
        dropped.into_iter().collect::<Vec<_>>(),
        ["a", "b", "c"].map(str::to_owned).to_vec()
    );
    assert!(Rc::ptr_eq(&unrelated, &resolved(&resolver, &project, "d")));
    assert_eq!(output_of(&resolver, &project, "c"), WgslType::Vec3f);
}

#[test]
fn invalidating_a_repeat_zone_reaches_its_partner() {
    let project = root_of(
        vec![
            node("in", "repeat-input", json!({ "pairedOutput": "out" })),
            node("out", "repeat-output", json!({})),
            node("other", "time", json!({})),
        ],
        vec![],
    );
    let resolver = TypeResolver::new();
    let dropped: Vec<String> = resolver.invalidate(&project, &["in"]).into_iter().collect();
    assert_eq!(dropped, ["in", "out"]);
    let dropped: Vec<String> = resolver
        .invalidate(&project, &["out"])
        .into_iter()
        .collect();
    assert_eq!(dropped, ["in", "out"]);
}

#[test]
fn invalidating_a_definition_reaches_the_group_nodes_instancing_it() {
    let mut project = project(json!({
        ROOT_ID: {
            "nodes": [
                node("g", "node-group", json!({})),
            ],
            "edges": [],
        },
        "G": {
            "nodes": [
                node("gi", "group-input", json!({})),
                node("go", "group-output", json!({})),
            ],
            "edges": [edge("gi", "x", "go", "y")],
            "inputs": [{ "id": "x", "label": "X", "type": "f32" }],
            "outputs": [{ "id": "y", "label": "Y", "type": "f32" }],
        },
    }));
    project.root_mut().edit_node("g", |n| {
        n.group = Some(
            serde_json::from_value(json!({ "definitionRef": "G", "locked": false }))
                .expect("group"),
        );
    });
    project.reindex();

    let resolver = TypeResolver::new();
    assert_eq!(handle_of(&resolver, &project, "g", "y"), WgslType::F32);

    project.definitions.get_mut("G").expect("G").outputs[0].ty =
        crate::types::HandleType::Fixed(WgslType::Vec2f);
    let dropped = resolver.invalidate(&project, &["gi"]);
    assert!(dropped.contains("g"));
    assert_eq!(handle_of(&resolver, &project, "g", "y"), WgslType::Vec2f);
}

#[test]
fn a_clone_keeps_its_own_cache() {
    let project = line("f32");
    let original = TypeResolver::new();
    let before = resolved(&original, &project, "c");

    let copy = original.clone();
    copy.invalidate(&project, &["a"]);
    assert!(Rc::ptr_eq(&before, &resolved(&original, &project, "c")));

    let mut changed = line("f32");
    changed.root_mut().edit_node("a", |n| {
        n.data.types.insert("declare".to_owned(), WgslType::Vec2f);
    });
    assert_eq!(output_of(&copy, &changed, "c"), WgslType::Vec2f);
    assert!(Rc::ptr_eq(&before, &resolved(&original, &project, "c")));
}

#[test]
fn a_group_node_takes_its_definitions_frame_inputs_from_the_links_into_frame_values() {
    let project = project(json!({
        ROOT_ID: { "nodes": [node("g", "node-group", json!({}))], "edges": [] },
        "G": {
            "nodes": [
                node("gi", "group-input", json!({})),
                node("vid", "video", json!({})),
                node("gj", "group-input", json!({})),
                node("add", "add", json!({})),
            ],
            "edges": [
                edge("gi", "t", "vid", "time"),
                edge("gj", "u", "add", "operands"),
            ],
            "inputs": [
                { "id": "t", "label": "T", "type": "f32" },
                { "id": "u", "label": "U", "type": "f32" },
            ],
        },
    }));
    let mut project = project;
    project.root_mut().edit_node("g", |n| {
        n.group = Some(
            serde_json::from_value(json!({ "definitionRef": "G", "locked": false }))
                .expect("group"),
        );
    });
    project.reindex();

    let group = project.resolve_node("g").expect("g");
    let descriptor = resolve_descriptor(group, &project);
    let frame = |id: &str| {
        descriptor
            .inputs
            .iter()
            .find(|i| i.id == id)
            .unwrap_or_else(|| panic!("the input {id}"))
            .frame
    };
    assert!(frame("t"));
    assert!(!frame("u"));
}

#[test]
fn a_clone_resolves_the_project_it_is_given() {
    let mut project = line("f32");
    let resolver = TypeResolver::new();
    assert_eq!(output_of(&resolver, &project, "b"), WgslType::F32);
    project.root_mut().edit_node("a", |n| {
        n.data.types.insert("declare".to_owned(), WgslType::Vec4f);
    });
    let copy = resolver.clone();
    copy.invalidate(&project, &["a"]);
    assert_eq!(output_of(&copy, &project, "b"), WgslType::Vec4f);
    assert_eq!(output_of(&resolver, &line("f32"), "b"), WgslType::F32);
}

#[test]
fn a_custom_output_cannot_be_a_texture() {
    let texture =
        json!({ "inputs": [], "outputs": [{ "id": "t", "label": "t", "type": "texture" }] });
    assert!(serde_json::from_value::<CustomSockets>(texture).is_err());
    let input =
        json!({ "inputs": [{ "id": "t", "label": "t", "type": "texture" }], "outputs": [] });
    assert!(serde_json::from_value::<CustomSockets>(input).is_ok());
    let vector = json!({ "inputs": [{ "id": "v", "label": "v", "type": "vec2f" }], "outputs": [] });
    let sockets: CustomSockets = serde_json::from_value(vector).expect("a value type loads");
    assert_eq!(sockets.inputs[0].ty, WgslType::Vec2f);
}

#[test]
fn a_type_variable_or_variant_cannot_take_a_texture() {
    let variable = json!({ "id": "v", "name": "V", "types": ["f32", "texture"] });
    assert!(serde_json::from_value::<crate::types::TypeVariable>(variable).is_err());
    let variant = json!({ "value": 0, "label": "A", "types": ["texture"] });
    assert!(serde_json::from_value::<EnumVariant>(variant).is_err());
    let owner = json!({ "variable": "v", "types": ["texture"] });
    assert!(serde_json::from_value::<crate::types::TypeOwner>(owner).is_err());
}

#[test]
fn a_zone_item_names_a_texture_format_and_a_size_mode() {
    let good = json!({
        "id": "t",
        "label": "T",
        "type": "vec4f",
        "format": TextureFormat::Rgba8Unorm.id(),
        "size": ItemSizeMode::Pixels.id(),
    });
    let item: ZoneItem = serde_json::from_value(good).expect("a valid item loads");
    assert_eq!(item.format.as_deref(), Some("rgba8unorm"));

    let bad_format = json!({ "id": "t", "label": "T", "type": "vec4f", "format": "rgb9" });
    assert!(serde_json::from_value::<ZoneItem>(bad_format).is_err());
    let bad_size = json!({ "id": "t", "label": "T", "type": "vec4f", "size": "half" });
    assert!(serde_json::from_value::<ZoneItem>(bad_size).is_err());
}

#[test]
fn a_repeat_input_and_an_index_switch_have_bounded_counts() {
    let cases = |n: u64| serde_json::from_value::<NodeData>(json!({ "cases": n }));
    assert!(cases(0).is_err());
    assert!(cases(1025).is_err());
    assert_eq!(cases(1024).expect("the most cases").cases, Some(1024));
    assert_eq!(cases(1).expect("one case").cases, Some(1));

    let iterations = |n: u64| serde_json::from_value::<NodeData>(json!({ "maxIterations": n }));
    assert!(iterations(u64::from(u32::MAX)).is_err());
    assert!(iterations(u64::from(i32::MAX as u32) + 1).is_err());
    assert_eq!(
        iterations(u64::from(i32::MAX as u32))
            .expect("the most")
            .max_iterations,
        Some(i32::MAX as u32)
    );
}

#[test]
fn an_enum_with_nothing_stored_picks_its_first_variant() {
    let variants = vec![EnumVariant::new(2, "Two"), EnumVariant::new(0, "Zero")];
    assert_eq!(enum_value(None, &variants), Some(2));
    assert_eq!(enum_value(Some(&InputValue::from(0.0)), &variants), Some(0));
    assert_eq!(enum_value(Some(&InputValue::from(7.0)), &variants), Some(2));
    assert_eq!(enum_value(None, &[]), None);
}

#[test]
fn defaults_keep_their_label_and_a_stored_type_map_replaces_theirs() {
    let defaults = NodeData {
        label: Some("Default".to_owned()),
        types: [("a".to_owned(), WgslType::F32)].into(),
        ..NodeData::default()
    };
    let unlabelled = NodeData::default().with_defaults(&defaults);
    assert_eq!(unlabelled.label.as_deref(), Some("Default"));
    assert_eq!(unlabelled.types.get("a"), Some(&WgslType::F32));

    let typed = NodeData {
        label: Some("Mine".to_owned()),
        types: [("b".to_owned(), WgslType::Vec2f)].into(),
        ..NodeData::default()
    }
    .with_defaults(&defaults);
    assert_eq!(typed.label.as_deref(), Some("Mine"));
    assert_eq!(typed.types.len(), 1);
    assert_eq!(typed.types.get("b"), Some(&WgslType::Vec2f));
}

#[test]
fn a_custom_socket_names_a_value_type_in_a_handle() {
    let handle: HandleDef = serde_json::from_value(json!({
        "id": "a",
        "label": "A",
        "type": "i32",
    }))
    .expect("a handle loads");
    assert_eq!(handle.ty, WgslType::I32);
}
