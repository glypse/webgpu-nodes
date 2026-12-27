//! Edits against the `connect-keeps-every-operand` scenario's document: the
//! round trip of its printed text, and each statement's effect on the model.

use std::fs;
use std::path::Path;

use group_text::edit::{Edit, compile};
use serde_json::{Value, json};
use shader_graph::graph::group_text::node_handles;
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Command, GraphDocument, GraphModel, GraphProject, IdSource};
use shader_graph::types::{InputValue, ScalarValue};

fn scenario() -> GraphModel {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text = fs::read_to_string(root.join("fixtures/scenarios/connect-keeps-every-operand.json"))
        .expect("the scenario");
    let scenario: Value = serde_json::from_str(&text).expect("JSON");
    GraphModel::with_ids(
        GraphProject::from_json(&scenario["project"].to_string()).expect("loads"),
        IdSource::sequential(),
    )
}

fn printed(model: &GraphModel) -> String {
    let query: Query =
        serde_json::from_value(json!({ "kind": "documentAsText", "args": {} })).expect("parses");
    model.query(&query).expect("answers")["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

fn root(model: &GraphModel) -> &GraphDocument {
    model.project().root()
}

/// The id of the node a name (or handle) names in the root document.
fn id_of(model: &GraphModel, text: &str) -> String {
    let doc = root(model);
    let handles = node_handles(doc).expect("handles");
    doc.nodes()
        .iter()
        .find(|n| {
            n.data.name.as_deref() == Some(text)
                || handles.get(&n.id).map(String::as_str) == Some(text)
        })
        .unwrap_or_else(|| panic!("no node {text}"))
        .id
        .clone()
}

fn compiled(model: &GraphModel, text: &str) -> Edit {
    compile(text, model, &[]).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{}", lines.join("\n"))
    })
}

fn apply(model: &mut GraphModel, edit: &Edit, dry_run: bool) {
    let command: Command = serde_json::from_value(json!({
        "kind": "batch",
        "args": { "ops": edit.commands, "dryRun": dry_run }
    }))
    .expect("a batch");
    model.apply(&command).expect("applies");
}

fn errors_of(model: &GraphModel, text: &str) -> Vec<String> {
    match compile(text, model, &[]) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

#[test]
fn printed_document_round_trips_without_change() {
    let mut model = scenario();
    let text = printed(&model);
    let before: Vec<String> = root(&model).nodes().iter().map(|n| n.id.clone()).collect();
    let edit = compiled(&model, &text);
    assert_eq!(
        edit.commands.len(),
        1,
        "only the path command: {:?}",
        edit.commands
    );
    apply(&mut model, &edit, false);
    assert_eq!(printed(&model), text);
    let after: Vec<String> = root(&model).nodes().iter().map(|n| n.id.clone()).collect();
    assert_eq!(before, after);
}

#[test]
fn a_changed_literal_keeps_the_node_id() {
    let mut model = scenario();
    let first = compiled(
        &model,
        "let k = mul(time().seconds, 2.0)\nfrag_output(color = k)",
    );
    assert!(
        first.report.added.contains(&"k".to_owned()),
        "{:?}",
        first.report
    );
    apply(&mut model, &first, false);
    let id = id_of(&model, "k");

    let second = compiled(
        &model,
        "let k = mul(time().seconds, 3.0)\nfrag_output(color = k)",
    );
    assert!(second.report.added.is_empty(), "{:?}", second.report);
    apply(&mut model, &second, false);
    assert_eq!(id_of(&model, "k"), id);
    let values: Vec<InputValue> = root(&model)
        .nodes()
        .iter()
        .flat_map(|n| n.data.values.values().copied())
        .collect();
    assert!(
        values.contains(&InputValue::Scalar(ScalarValue::Num(3.0))),
        "{values:?}"
    );
}

#[test]
fn replacing_a_binding_keeps_its_readers() {
    let mut model = scenario();
    let first = compiled(
        &model,
        "let k = mul(time().seconds, 2.0)\nlet c = vec4f(k)\nfrag_output(color = c)",
    );
    apply(&mut model, &first, false);
    let second = compiled(&model, "let k = cos(time().seconds)");
    apply(&mut model, &second, false);
    let source = id_of(&model, "k");
    let reader = id_of(&model, "c");
    let linked = root(&model)
        .edges_into(&reader)
        .any(|e| e.source == source && e.source_handle == "result");
    assert!(linked, "the reader still takes the replacing node's output");
}

#[test]
fn delete_removes_the_node_and_its_links() {
    let mut model = scenario();
    let first = compiled(
        &model,
        "let k = mul(time().seconds, 2.0)\nfrag_output(color = k)",
    );
    apply(&mut model, &first, false);
    let id = id_of(&model, "k");
    let edit = compiled(&model, "delete k");
    assert_eq!(edit.report.removed, vec!["k".to_owned()]);
    apply(&mut model, &edit, false);
    assert!(root(&model).node(&id).is_none());
}

#[test]
fn rename_names_the_node() {
    let mut model = scenario();
    let first = compiled(
        &model,
        "let k = mul(time().seconds, 2.0)\nfrag_output(color = k)",
    );
    apply(&mut model, &first, false);
    let id = id_of(&model, "k");
    let edit = compiled(&model, "rename k to scaled");
    apply(&mut model, &edit, false);
    assert_eq!(
        root(&model).node(&id).expect("node").data.name.as_deref(),
        Some("scaled")
    );
}

#[test]
fn a_dry_run_reports_without_keeping_the_change() {
    let mut model = scenario();
    let text = printed(&model);
    let edit = compiled(
        &model,
        "let k = mul(time().seconds, 2.0)\nfrag_output(color = k)",
    );
    assert!(!edit.commands.is_empty());
    apply(&mut model, &edit, true);
    assert_eq!(printed(&model), text);
}

#[test]
fn errors_name_handles_and_names() {
    let model = scenario();
    let errors = errors_of(&model, "delete nothing_here\nrename also_missing to other");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("no node \"nothing_here\"")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("no node \"also_missing\"")),
        "{errors:?}"
    );
}

fn scenario_named(name: &str) -> GraphModel {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let text = fs::read_to_string(root.join(format!("fixtures/scenarios/{name}.json")))
        .expect("the scenario");
    let scenario: Value = serde_json::from_str(&text).expect("JSON");
    let mut model = GraphModel::with_ids(
        GraphProject::from_json(&scenario["project"].to_string()).expect("loads"),
        IdSource::sequential(),
    );
    for command in scenario["commands"].as_array().expect("commands") {
        let command: Command = serde_json::from_value(command.clone()).expect("a command");
        model.apply(&command).expect("applies");
    }
    model
}

#[test]
fn a_changed_socket_sets_the_link_or_the_value() {
    let mut model = scenario();
    let first = compiled(
        &model,
        "let k = mul(time().seconds, 2.0)\nlet c = vec4f(k)\nfrag_output(color = c)",
    );
    apply(&mut model, &first, false);
    let edit = compiled(&model, "c.y = 0.5");
    assert_eq!(edit.report.changed, vec!["c".to_owned()]);
    apply(&mut model, &edit, false);
    let reader = id_of(&model, "c");
    let values: Vec<InputValue> = root(&model)
        .node(&reader)
        .expect("c")
        .data
        .values
        .values()
        .copied()
        .collect();
    assert!(
        values.contains(&InputValue::Scalar(ScalarValue::Num(0.5))),
        "{values:?}"
    );
    let unknown = errors_of(&model, "c.nope = 1.0");
    assert!(
        unknown.iter().any(|e| e.contains("no input \"nope\"")),
        "{unknown:?}"
    );
}

#[test]
fn a_group_block_replaces_the_definition_and_reports_dropped_links() {
    let mut model = scenario_named("group-handle-default");
    let instance = Command::Batch {
        ops: serde_json::from_value(json!([
            { "ref": "g", "kind": "addFromLibrary", "args": { "definitionRef": "def", "position": { "x": 0, "y": 0 } } },
            { "kind": "addNode", "ref": "t", "args": { "nodeType": "time", "position": { "x": -300, "y": 0 } } },
            { "kind": "connect", "args": { "connection": { "source": { "ref": "t" }, "sourceHandle": "seconds", "target": { "ref": "g" }, "targetHandle": "a" } } }
        ]))
        .expect("ops"),
        dry_run: None,
    };
    model.apply(&instance).expect("adds the instance");
    let edit = compile(
        "group def {\n  in b: f32 = 1\n  out r: f32 = b\n}",
        &model,
        &[],
    )
    .unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{}", lines.join("\n"))
    });
    assert!(
        edit.report.dropped.iter().any(|d| d.contains("input a")),
        "{:?}",
        edit.report
    );
    assert_eq!(edit.report.groups, vec!["def".to_owned()]);
    apply(&mut model, &edit, false);
}

#[test]
fn names_survive_a_save_and_load() {
    let mut model = scenario();
    let edit = compiled(
        &model,
        "let k = mul(time().seconds, 2.0)\nfrag_output(color = k)",
    );
    apply(&mut model, &edit, false);
    let saved = shader_graph::graph::queries::project_json_text(&model).expect("saves");
    let loaded = GraphProject::from_json(&saved).expect("loads");
    assert!(
        loaded
            .root()
            .nodes()
            .iter()
            .any(|n| n.data.name.as_deref() == Some("k"))
    );
}

#[test]
fn a_custom_wgsl_module_and_texture_input_print_and_apply_back() {
    let mut model = scenario();
    let source = "let img = render { out color = vec4f(0.5) }\nlet lit = wgsl(tex = img.color) -> (color: vec4f) module \"\"\"fn half(x: f32) -> f32 {\n  return 0.5 * x;\n}\"\"\" \"\"\"color = textureSampleLevel(tex, linear_clamp, vec2f(0.5), 0.0) * half(1.0);\"\"\"\nfrag_output(color = lit.color)";
    let first = compiled(&model, source);
    apply(&mut model, &first, false);
    let text = printed(&model);
    assert!(text.contains("wgsl(tex = "), "{text}");
    assert!(text.contains(" module \"\"\"fn half"), "{text}");
    let again = compiled(&model, &text);
    apply(&mut model, &again, false);
    assert_eq!(printed(&model), text);
}

const KERNEL: &str = r#"let img = render @size(px(16, 16)) { out color = vec4f(uv(), 0, 1) }
let k = compute @texels(1, 1) @domain(mean) wgsl(tex = img.color, amount = time().seconds) -> (@format(rgba32float) @size(scale(0.125, like = img.color)) mean: vec4f, count: u32) module """var<workgroup> tile: array<vec4f, 64>;""" """tile[lindex] = textureLoad(tex, texel * 8u + lid.xy, 0);
workgroupBarrier();
mean = tile[0] * amount;
count = 1u;"""
frag_output(color = sample_texture(k.mean).color)"#;

#[test]
fn a_kernel_prints_and_applies_back() {
    let mut model = scenario();
    let first = compiled(&model, KERNEL);
    apply(&mut model, &first, false);
    let kernel = root(&model)
        .nodes()
        .iter()
        .find(|n| n.is("custom-compute"))
        .expect("the kernel")
        .clone();
    let items = kernel.data.items.as_deref().expect("its outputs");
    assert_eq!(items[0].format.as_deref(), Some("rgba32float"));
    assert_eq!(items[0].size.as_deref(), Some("scale"));
    assert_eq!(items[1].size, None);

    let text = printed(&model);
    assert!(
        text.contains("compute @texels(1, 1) @domain(mean) wgsl(tex = "),
        "{text}"
    );
    assert!(
        text.contains("@format(rgba32float) @size(scale(0.125, like = "),
        "{text}"
    );
    let again = compiled(&model, &text);
    // An edit always opens the graph it is made in first.
    assert_eq!(again.commands.len(), 1, "{:?}", again.commands);
    apply(&mut model, &again, false);
    assert_eq!(printed(&model), text);
}

const BUFFERS: &str = r#"let img = render @size(px(8, 8)) { out color = vec4f(uv(), 0, 1) }
let bins = compute @domain(px(8, 8)) wgsl(tex = img.color) -> (@length(4) @mode(add) counts: buffer<u32>) """if (all(texel < size)) { atomicAdd(&counts[texel.x % 4u], 1u); }"""
let packed = compute wgsl(counts = bins) -> (@length(8) slots: buffer<u32>, @format(r32float) @size(px(2, 2)) seen: f32) """let at = atomicAdd(&tally, 1u);
slots[at % arrayLength(&slots)] = counts[0];
seen = f32(arrayLength(&counts));""" 
frag_output(color = vec4f(f32(read_buffer(packed.slots, 0u)) + sample_texture(packed.seen).color.r))"#;

#[test]
fn a_kernels_buffers_print_and_apply_back() {
    let source = BUFFERS.replace("\nlet at = atomicAdd(&tally, 1u);", "").replace(
        "\"\"\"let at = atomicAdd(&tally, 1u);",
        "module \"\"\"var<workgroup> tally: atomic<u32>;\"\"\" \"\"\"let at = atomicAdd(&tally, 1u);",
    );
    let mut model = scenario();
    let first = compiled(&model, &source);
    apply(&mut model, &first, false);
    let text = printed(&model);
    for part in [
        "compute @domain(px(8, 8)) wgsl(tex = ",
        "@length(4) @mode(add) counts: buffer<u32>",
        "@length(8) slots: buffer<u32>",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let again = compiled(&model, &text);
    assert_eq!(again.commands.len(), 1, "{:?}", again.commands);
    apply(&mut model, &again, false);
    assert_eq!(printed(&model), text);
    for (from, to) in [
        ("@length(4)", "@length(16)"),
        ("@mode(add) ", "@mode(max) "),
        ("@domain(px(8, 8))", "@domain(px(16, 4))"),
        ("slots: buffer<u32>", "slots: buffer<i32>"),
    ] {
        let edited = text.replace(from, to);
        assert_ne!(text, edited, "{from} is in {text}");
        let mut model = scenario();
        let first = compiled(&model, &source);
        apply(&mut model, &first, false);
        let plan = compiled(&model, &edited);
        apply(&mut model, &plan, false);
        assert_eq!(printed(&model), edited, "{from} to {to}");
    }
}

#[test]
fn editing_custom_wgsls_text_changes_its_node() {
    let source = "let lit = wgsl(a = uv(), b = 2) -> (color: vec4f, extra: f32) module \"\"\"const HALF = 0.5;\"\"\" \"\"\"color = vec4f(a * HALF, b, 1.0);\"\"\"\nfrag_output(color = lit.color)";
    for (from, to) in [
        ("HALF, b, 1.0", "HALF, b, 0.0"),
        ("HALF = 0.5", "HALF = 0.25"),
        ("extra: f32", "extra: vec2f"),
        ("extra", "other"),
        ("b = ", "c = "),
    ] {
        let mut model = scenario();
        let first = compiled(&model, source);
        apply(&mut model, &first, false);
        let text = printed(&model);
        let edited = text.replace(from, to);
        assert_ne!(text, edited, "{from} is in {text}");
        let plan = compiled(&model, &edited);
        apply(&mut model, &plan, false);
        assert_eq!(printed(&model), edited, "{from} to {to}");
    }
}

#[test]
fn editing_a_kernels_text_changes_its_node() {
    for (from, to) in [
        ("tile[0] * amount", "tile[1] * amount"),
        ("array<vec4f, 64>", "array<vec4f, 65>"),
        ("@texels(1, 1)", "@texels(2, 2)"),
        ("@domain(mean) ", ""),
        ("@domain(mean)", "@domain(count)"),
        ("@format(rgba32float)", "@format(rgba8unorm)"),
        ("scale(0.125", "scale(0.25"),
        ("count: u32", "count: i32"),
        ("count", "total"),
    ] {
        let mut model = scenario();
        let first = compiled(&model, KERNEL);
        apply(&mut model, &first, false);
        let text = printed(&model);
        let edited = text.replace(from, to);
        assert_ne!(text, edited, "{from} is in the text");
        let plan = compiled(&model, &edited);
        apply(&mut model, &plan, false);
        assert_eq!(printed(&model), edited, "{from} to {to}");
    }
}

#[test]
fn editing_a_compute_zones_text_changes_its_dispatch_and_items() {
    let source = "compute @workgroup(16, 16) @texels(1, 1) @domain(a) as cell {\n  @format(r32float) @size(px(4, 4)) state a: f32\n  state b: vec2f\n  a = cell.uv.x\n  b = cell.uv * 2\n}\nfrag_output(color = sample_texture(a).color + sample_texture(b).color)";
    for (from, to) in [
        ("@workgroup(16, 16) @texels(1, 1)", "@texels(4, 4)"),
        ("@domain(a) ", ""),
        ("@domain(a)", "@domain(b)"),
        ("r32float", "rgba32float"),
    ] {
        let mut model = scenario();
        let first = compiled(&model, source);
        apply(&mut model, &first, false);
        let text = printed(&model);
        let edited = text.replace(from, to);
        assert_ne!(text, edited, "{from} is in {text}");
        let plan = compiled(&model, &edited);
        apply(&mut model, &plan, false);
        assert_eq!(printed(&model), edited, "{from} to {to}");
    }
}

#[test]
fn removing_an_output_drops_its_links() {
    let mut model = scenario();
    let first = compiled(
        &model,
        "let lit = wgsl(a = uv()) -> (color: vec4f, extra: f32) \"\"\"color = vec4f(a, 0.0, 1.0);\"\"\"\nlet twice = lit.extra * 2",
    );
    apply(&mut model, &first, false);
    let lit = id_of(&model, "lit");
    assert_eq!(root(&model).edges_from(&lit).count(), 1);
    let second = compiled(
        &model,
        "let lit = wgsl(a = uv()) -> (color: vec4f) \"\"\"color = vec4f(a, 0.0, 1.0);\"\"\"",
    );
    apply(&mut model, &second, false);
    assert_eq!(id_of(&model, "lit"), lit);
    assert_eq!(root(&model).edges_from(&lit).count(), 0);
}

#[test]
fn an_edit_adds_a_zone() {
    let mut model = scenario();
    let first = compiled(
        &model,
        "repeat 3 as i {\n  state sum: f32 = 1\n  sum += f32(i)\n}\nfrag_output(color = vec4f(sum))",
    );
    apply(&mut model, &first, false);
    let text = printed(&model);
    assert!(text.contains("repeat 3 as i {"), "{text}");
    let again = compiled(&model, &text);
    assert_eq!(again.commands.len(), 1, "{:?}", again.commands);
}
