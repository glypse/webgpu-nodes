//! An input that falls back is given a value by a link only: the Fallback inside takes it,
//! wherever the group is and however many groups it passes through, and codegen and the CPU
//! evaluator agree. A value stored on the input is never read.

use super::builders::{Link, declare, instance, model_for, node, root_project, with_values};
use crate::codegen::ident_suffix;
use crate::evaluate::{EvalOptions, evaluate_with};
use crate::graph::{GraphDocument, GraphModel};
use crate::library::{LibraryEntry, entries};
use crate::testing::validate_wgsl;
use crate::types::{GroupHandleDef, Handle, HandleType, InputValue, NodeData, WgslType};

fn entry(id: &str) -> &'static LibraryEntry {
    entries()
        .iter()
        .find(|e| e.id == id)
        .expect("in the library")
}

fn handle(side: &[GroupHandleDef], label: &str) -> String {
    side.iter()
        .find(|h| h.label == label)
        .map(|h| h.id.clone())
        .expect("a handle of that label")
}

fn inner_var(entry: &LibraryEntry, node_type: &str) -> String {
    let nodes: Vec<_> = entry
        .definition()
        .nodes()
        .iter()
        .filter(|n| n.node_type == node_type)
        .collect();
    assert_eq!(nodes.len(), 1, "one {node_type}");
    format!("v_{}", ident_suffix(&nodes[0].id))
}

const STORED: [f64; 2] = [0.5, 0.25];
const PIXEL: [f64; 2] = [0.2, 0.8];

/// What the outermost group node is given for its input.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Given {
    Nothing,
    Linked,
}

/// The root of a graph with `depth` groups wrapped round Aspect UV, each passing its input
/// on (through a reroute, or not). Returns the model and the outermost node's output.
fn wrapped(depth: usize, reroute: bool, given: Given) -> (GraphModel, String) {
    let aspect = entry("std-aspect-uv");
    let (input, output) = (
        handle(&aspect.definition().inputs, "Coordinates"),
        handle(&aspect.definition().outputs, "Coordinates"),
    );
    let mut definitions = Vec::new();
    let (mut inner_ref, mut inner_in, mut inner_out) =
        (aspect.reference.clone(), input.clone(), output.clone());
    for level in 1..=depth {
        let mut nodes = vec![
            node("gin", "group-input"),
            node("inner", "node-group"),
            node("gout", "group-output"),
        ];
        nodes[1] = instance(&format!("inner{level}"), &inner_ref, NodeData::default());
        let mut links: Vec<Link> = vec![(
            leak(&format!("inner{level}")),
            leak(&inner_out),
            "gout",
            "o",
        )];
        if reroute {
            nodes.push(node("rr", "reroute"));
            links.push(("gin", "p", "rr", "in"));
            links.push(("rr", "out", leak(&format!("inner{level}")), leak(&inner_in)));
        } else {
            links.push(("gin", "p", leak(&format!("inner{level}")), leak(&inner_in)));
        }
        let mut doc = GraphDocument::from_parts(nodes, super::builders::edges(&links));
        doc.label = Some(format!("Wrap {level}"));
        doc.inputs = vec![Handle::new("p", "P", HandleType::Fixed(WgslType::Vec2f))];
        doc.outputs = vec![Handle::new("o", "O", HandleType::Fixed(WgslType::Vec2f))];
        let name = format!("wrap-{level}");
        definitions.push((name.clone(), doc));
        (inner_ref, inner_in, inner_out) = (name, "p".to_owned(), "o".to_owned());
    }
    let mut nodes = vec![instance("g", &inner_ref, NodeData::default())];
    let mut links: Vec<Link> = vec![("g", leak(&inner_out), "out", "color")];
    if given == Given::Linked {
        nodes.push(declare(
            "d",
            WgslType::Vec2f,
            &[("x", STORED[0]), ("y", STORED[1])],
        ));
        links.push(("d", "value", "g", leak(&inner_in)));
    }
    let mut project = root_project(nodes, &links);
    for (name, doc) in definitions {
        project.definitions.insert(name, doc);
    }
    (GraphModel::new(project), inner_out)
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

fn cpu(model: &GraphModel, out: &str) -> Vec<f64> {
    evaluate_with(model, "g", out, &EvalOptions::default(), PIXEL).expect("evaluates")
}

fn expected(given: Given) -> Vec<f64> {
    match given {
        Given::Nothing => PIXEL.to_vec(),
        _ => STORED.to_vec(),
    }
}

#[test]
fn codegen_and_the_cpu_agree_for_every_depth_and_way_of_giving_the_value() {
    let uv = inner_var(entry("std-aspect-uv"), "uv");
    for depth in 0..=2 {
        for reroute in [false, true] {
            for given in [Given::Nothing, Given::Linked] {
                let (model, out) = wrapped(depth, reroute, given);
                let label = format!("depth {depth}, reroute {reroute}, {given:?}");
                let value = cpu(&model, &out);
                for (a, b) in value.iter().zip(expected(given)) {
                    assert!((a - b).abs() < 1e-6, "{label}: cpu {value:?}");
                }
                let code = super::builders::shader(&model);
                validate_wgsl(&code);
                assert_eq!(
                    code.contains(&uv),
                    given == Given::Nothing,
                    "{label}: codegen reads the pixel's uv only when nothing is given\n{code}"
                );
            }
        }
    }
}

#[test]
fn a_value_stored_where_nothing_is_linked_is_not_read() {
    let (mut model, out) = wrapped(1, false, Given::Nothing);
    model.update_node_data("g", |data| {
        data.values
            .insert("p".to_owned(), InputValue::vector(&[0.9, 0.9]));
    });
    for (a, b) in cpu(&model, &out).iter().zip(PIXEL) {
        assert!((a - b).abs() < 1e-6);
    }
    let uv = inner_var(entry("std-aspect-uv"), "uv");
    assert!(super::builders::shader(&model).contains(&uv));
}

#[test]
fn noise_coordinates_takes_a_linked_value_in_place_of_the_pixels_uv() {
    // Noise Coordinates: its vector input takes the linked value in place of the pixel's uv.
    let noise = entry("std-noise-coordinates");
    let (vector, out) = (
        handle(&noise.definition().inputs, "Vector"),
        handle(&noise.definition().outputs, "Coordinates"),
    );
    let uv = inner_var(noise, "uv");
    let linked = model_for(
        vec![
            instance("g", &noise.reference, NodeData::default()),
            declare("d", WgslType::Vec2f, &[("x", STORED[0]), ("y", STORED[1])]),
        ],
        &[
            ("d", "value", "g", leak(&vector)),
            ("g", leak(&out), "out", "color"),
        ],
    );
    assert!(!super::builders::shader(&linked).contains(&uv));
    let unset = model_for(
        vec![instance("g", &noise.reference, NodeData::default())],
        &[("g", leak(&out), "out", "color")],
    );
    assert!(super::builders::shader(&unset).contains(&uv));
}

/// A Sample Texture inside a group, its `uv` linked from the group's input: the texture is
/// the UV drawn at 4 by 4, read at the closest texel. `given` is what a Declare feeds the
/// group node, if anything.
fn sampled_in_a_group(given: Option<[f64; 2]>) -> (GraphModel, String, String) {
    use crate::passes::TextureFormat;
    use crate::testing::TestGraph;
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let texture = g.add("render-texture");
    let item = g.model.render_items_of(&texture)[0].id.clone();
    g.model
        .set_render_item_format(&texture, &item, TextureFormat::Rgba32Float);
    g.set(&texture, "scale", 1.0);
    g.link((&uv, "uv"), (&texture, &item));
    let sample = g.add("sample-texture");
    g.set(&sample, "interpolation", 1.0);
    g.link((&texture, &item), (&sample, "texture"));
    let declared = g.add("declare");
    g.force_type(&declared, WgslType::Vec2f)
        .set(&declared, "x", 0.5)
        .set(&declared, "y", 0.5);
    g.link((&declared, "value"), (&sample, "uv"));
    let frag_output = g.output();
    g.link((&sample, "color"), (&frag_output, "color"));
    let group = g
        .model
        .group_selection(std::slice::from_ref(&sample))
        .expect("grouped");
    let link = g
        .model
        .root()
        .edges()
        .iter()
        .find(|e| e.source == declared)
        .map(|e| (e.id.clone(), e.target_handle.clone()))
        .expect("linked into the group");
    match given {
        Some([x, y]) => {
            g.set(&declared, "x", x).set(&declared, "y", y);
        }
        None => {
            g.model.delete_nodes(&[], std::slice::from_ref(&link.0));
        }
    }
    let reference = g
        .model
        .node(&group)
        .and_then(|n| n.definition_ref().map(str::to_owned))
        .expect("a group");
    let out = g
        .model
        .project()
        .document(&reference)
        .and_then(|d| d.outputs.first().map(|o| o.id.clone()))
        .expect("the color output");
    (g.model, group, out)
}

#[test]
fn a_sample_in_a_group_reads_the_value_linked_into_the_group_node() {
    let options = EvalOptions {
        resolution: [4.0, 4.0],
        ..EvalOptions::default()
    };
    let at = |(model, group, out): (GraphModel, String, String)| {
        evaluate_with(&model, &group, &out, &options, PIXEL).expect("evaluates")
    };
    // Nothing given: the pixel's, the closest texel's centre.
    let unset = at(sampled_in_a_group(None));
    assert!(
        (unset[0] - 0.125).abs() < 1e-6 && (unset[1] - 0.875).abs() < 1e-6,
        "{unset:?}"
    );
    let linked = at(sampled_in_a_group(Some([0.625, 0.375])));
    assert!(
        (linked[0] - 0.625).abs() < 1e-6 && (linked[1] - 0.375).abs() < 1e-6,
        "{linked:?}"
    );
}

#[test]
fn no_group_holds_a_value_on_a_fallback_input_unless_one_is_given() {
    let mut checked = 0;
    for entry in entries() {
        let mut model = model_for(
            vec![instance("g", &entry.reference, NodeData::default())],
            &[],
        );
        model.reset_nodes(&["g".to_owned()]);
        let node = model.node("g").expect("the node");
        for input in model.resolve_node_inputs("g").iter().filter(|i| i.fallback) {
            checked += 1;
            assert!(
                !node.data.values.contains_key(&input.id),
                "{} stores a value for its fallback input {}",
                entry.id,
                input.id
            );
        }
    }
    assert!(checked > 3, "{checked}");
}

/// A user group whose input `a` has the default 0.5 and feeds a Fallback (default 9) and a
/// Multiply by two at once. Returns the model, with `g` given `given`.
fn shared_input(given: Given) -> GraphModel {
    use super::builders::{edge, root_project};
    let mut doc = GraphDocument::from_parts(
        vec![
            node("gin", "group-input"),
            node("fb", "fallback"),
            with_values(node("nine", "declare"), &[("x", InputValue::from(9.0))]),
            with_values(node("two", "declare"), &[("x", InputValue::from(2.0))]),
            node("times", "mul"),
            node("gout", "group-output"),
        ],
        vec![
            edge(("gin", "a", "fb", "value")),
            edge(("nine", "value", "fb", "default")),
            edge(("gin", "a", "times", "operands")),
            edge(("two", "value", "times", "operands")),
            edge(("fb", "result", "gout", "fell")),
            edge(("times", "result", "gout", "read")),
        ],
    );
    doc.inputs = vec![Handle::new("a", "A", HandleType::Fixed(WgslType::F32))];
    doc.outputs = vec![
        Handle::new("fell", "Fell", HandleType::Fixed(WgslType::F32)),
        Handle::new("read", "Read", HandleType::Fixed(WgslType::F32)),
    ];
    doc.defaults.insert("a".to_owned(), InputValue::from(0.5));
    let mut nodes = vec![
        instance("g", "shared", NodeData::default()),
        node("sum", "add"),
    ];
    let mut links: Vec<Link> = vec![
        ("g", "read", "sum", "operands"),
        ("g", "fell", "sum", "operands"),
        ("sum", "result", "out", "color"),
    ];
    if given == Given::Linked {
        nodes.push(declare("d", WgslType::F32, &[("x", 3.0)]));
        links.push(("d", "value", "g", "a"));
    }
    let mut project = root_project(nodes, &links);
    project.definitions.insert("shared".to_owned(), doc);
    GraphModel::new(project)
}

#[test]
fn an_input_that_feeds_a_fallback_and_another_node_reads_the_groups_default_there() {
    for (given, fell, read) in [(Given::Nothing, 9.0, 1.0), (Given::Linked, 3.0, 6.0)] {
        let model = shared_input(given);
        let at = |out: &str| {
            evaluate_with(&model, "g", out, &EvalOptions::default(), PIXEL).expect("evaluates")[0]
        };
        assert!((at("fell") - fell).abs() < 1e-6, "{given:?}: fell");
        assert!((at("read") - read).abs() < 1e-6, "{given:?}: read");
        let code = super::builders::unfolded_shader(&model);
        validate_wgsl(&code);
        let reads_default = code.contains("f32(0.5)");
        assert_eq!(reads_default, given == Given::Nothing, "{given:?}\n{code}");
        // The Fallback's own default is used only when nothing is given.
        assert_eq!(
            code.contains("f32(9.0)"),
            given == Given::Nothing,
            "{given:?}\n{code}"
        );
    }
}

#[test]
fn commands_refuse_a_value_for_an_input_that_falls_back_and_allow_clearing() {
    use crate::graph::{Command, CommandError, Point};
    let mut model = GraphModel::default();
    let sample = model
        .add_node("sample-texture", Point { x: 0.0, y: 0.0 })
        .expect("added");
    let command =
        |json: serde_json::Value| -> Command { serde_json::from_value(json).expect("a command") };
    for refused in [
        command(serde_json::json!({ "kind": "setInputValue", "args": {
            "nodeId": sample, "input": "uv", "value": { "x": 0.5, "y": 0.5 }
        }})),
        command(serde_json::json!({ "kind": "updateNodeData", "args": {
            "nodeId": sample, "patch": { "values": { "uv": { "x": 0.5, "y": 0.5 } } }
        }})),
    ] {
        let Err(CommandError::Refused(message)) = model.apply(&refused) else {
            panic!("{refused:?} wasn't refused");
        };
        assert!(
            message.contains("\"uv\"") && message.contains("Declare"),
            "{message}"
        );
    }
    assert!(
        !model
            .node(&sample)
            .expect("the node")
            .data
            .values
            .contains_key("uv")
    );
    let clear = command(serde_json::json!({ "kind": "setInputValue", "args": {
        "nodeId": sample, "input": "uv", "value": null
    }}));
    model.apply(&clear).expect("clearing is allowed");
    let other = command(serde_json::json!({ "kind": "setInputValue", "args": {
        "nodeId": sample, "input": "level", "value": 2.0
    }}));
    model
        .apply(&other)
        .expect("an input that doesn't fall back takes a value");
}
