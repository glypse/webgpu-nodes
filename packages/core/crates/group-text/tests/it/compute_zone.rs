//! Compute zones in group text: the settings and items they build, the invocation
//! nodes a zone calls, the errors their attributes and names give, and that what
//! they print builds back the same. The dispatches are checked as WGSL, and a group
//! calling workgroup memory from a compute zone is evaluated on the CPU.

use std::collections::BTreeMap;

use group_text::edit::check;
use group_text::{Code, build};
use serde_json::{Value, json};
use shader_graph::codegen::to_player_plan;
use shader_graph::evaluate::{EvalOptions, evaluate_with};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{Connection, GraphDocument, GraphModel, GraphProject, IdSource};
use shader_graph::types::{BufferElement, WgslType};

const ATTRS: &str = "group attrs \"Attrs\" {\n  compute @workgroup(16, 16) @texels(4, 4) @domain(second) as cell {\n    state first: vec4f\n    state second: vec4f\n    first = vec4f(f32(cell.texel.x))\n    second = first * 0.5\n  }\n  out color = sample_texture(second, uv()).color\n}\n";

const TILE_SUM: &str = "group tile-sum \"Tile Sum\" {\n  in value: f32\n  let w = invocation().workgroup_size\n  let count = i32(ceil(log(f32(w.x * w.y)) / log(2.0)))\n  repeat count as i {\n    state sum: f32 = value\n    let shared = workgroup_share(sum)\n    let index = invocation().local_index + (1u << u32(i))\n    sum += select(0.0, workgroup_read(shared, index), index < w.x * w.y)\n  }\n  out total = sum\n}\n";

fn definition(source: &str) -> Value {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    serde_json::to_value(&built.entries[0].definition).expect("a definition serialises")
}

/// Each error as (line, column, code, message).
fn errors_of(source: &str) -> Vec<(u32, u32, Code, String)> {
    match build(source) {
        Ok(_) => panic!("built without errors"),
        Err(errors) => errors
            .iter()
            .map(|e| (e.line, e.column, e.code, e.message.clone()))
            .collect(),
    }
}

fn node_of<'a>(def: &'a Value, node_type: &str) -> &'a Value {
    def["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|n| n["type"] == node_type)
        .unwrap_or_else(|| panic!("a {node_type} node"))
}

/// The compute output's settings, and the id of the item labelled `label`.
fn compute_settings(def: &Value) -> BTreeMap<String, String> {
    let settings = node_of(def, "compute-output")["data"]["settings"].clone();
    serde_json::from_value(settings).unwrap_or_default()
}

fn item_id(def: &Value, label: &str) -> String {
    node_of(def, "compute-output")["data"]["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["label"] == label)
        .unwrap_or_else(|| panic!("an item {label}"))["id"]
        .as_str()
        .expect("id")
        .to_owned()
}

/// A definition as a project holds it once loaded, with the defaults of its nodes filled in.
/// A text builds definitions without the defaults its printed nodes state, so two that load
/// alike are the same group.
fn hydrated(def: &Value) -> Value {
    let mut document: GraphDocument = serde_json::from_value(def.clone()).expect("a document");
    shader_graph::graph::normalise_document(&mut document);
    serde_json::to_value(&document).expect("a document serialises")
}

/// A project whose root draws `key`'s output `output` as the frame's colour.
fn drawing(key: &str, def: &Value, output: &str) -> GraphModel {
    let output_id = def["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .find(|o| o["key"] == output)
        .unwrap_or_else(|| panic!("an output {output}"))["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let root = json!({
        "nodes": [
            { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
            { "id": "g", "type": "node-group", "data": {}, "position": { "x": 0, "y": 0 },
              "group": { "definitionRef": key, "locked": false } }
        ],
        "edges": [
            { "id": "0", "source": "g", "target": "out", "sourceHandle": output_id, "targetHandle": "color" }
        ],
        "label": "Root", "locked": false, "inputs": [], "outputs": []
    });
    project_of(&[(key, def.clone())], root)
}

/// A project whose root is a 4 by 4 compute zone, one invocation per texel, that calls
/// `def` with each invocation's local index and draws what the zone writes.
fn compute_root(def: &Value) -> GraphModel {
    let input = def["inputs"][0]["id"].as_str().expect("input");
    let output = def["outputs"][0]["id"].as_str().expect("output");
    let root = json!({
        "nodes": [
            { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
            { "id": "zin", "type": "compute-input", "data": { "pairedOutput": "zout" }, "position": { "x": 0, "y": 0 } },
            { "id": "zout", "type": "compute-output", "position": { "x": 0, "y": 0 },
              "data": { "settings": { "workgroupSize": "4x4", "texelsPerWorkgroup": "4x4" },
                        "items": [{ "id": "item", "label": "Item", "type": "f32" }] } },
            { "id": "inv", "type": "invocation", "data": {}, "position": { "x": 0, "y": 0 } },
            { "id": "toF", "type": "to-float", "data": {}, "position": { "x": 0, "y": 0 } },
            { "id": "grp", "type": "node-group", "data": {}, "position": { "x": 0, "y": 0 },
              "group": { "definitionRef": "tile-sum", "locked": false } },
            { "id": "uv", "type": "uv", "data": {}, "position": { "x": 0, "y": 0 } },
            { "id": "sample", "type": "sample-texture", "position": { "x": 0, "y": 0 },
              "data": { "values": { "extension": 0, "interpolation": 0, "level": 0 } } }
        ],
        "edges": [
            { "id": "0", "source": "inv", "target": "toF", "sourceHandle": "local_index", "targetHandle": "e" },
            { "id": "1", "source": "toF", "target": "grp", "sourceHandle": "result", "targetHandle": input },
            { "id": "2", "source": "grp", "target": "zout", "sourceHandle": output, "targetHandle": "item" },
            { "id": "3", "source": "zout", "target": "sample", "sourceHandle": "item", "targetHandle": "texture" },
            { "id": "4", "source": "uv", "target": "sample", "sourceHandle": "uv", "targetHandle": "uv" },
            { "id": "5", "source": "sample", "target": "out", "sourceHandle": "color", "targetHandle": "color" }
        ],
        "label": "Root", "locked": false, "inputs": [], "outputs": []
    });
    project_of(&[("tile-sum", def.clone())], root)
}

fn project_of(groups: &[(&str, Value)], root: Value) -> GraphModel {
    let mut definitions = serde_json::Map::new();
    definitions.insert("__root__".to_owned(), root);
    for (key, def) in groups {
        definitions.insert((*key).to_owned(), def.clone());
    }
    let text = json!({
        "definitions": definitions,
        "settings": { "canvas": { "width": 4, "height": 4, "followPreview": false },
                      "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "layout": {}, "assets": []
    });
    let mut root = text;
    for document in root["definitions"]
        .as_object_mut()
        .expect("definitions")
        .values_mut()
    {
        for node in document["nodes"].as_array_mut().into_iter().flatten() {
            node["position"] = json!({ "x": 0, "y": 0 });
        }
    }
    let project = GraphProject::from_json(&root.to_string()).unwrap_or_else(|e| panic!("{e:?}"));
    GraphModel::with_ids(project, IdSource::sequential())
}

/// Every compute pass's WGSL, each checked by naga.
fn compute_code(model: &GraphModel) -> Vec<String> {
    let program = model
        .generate()
        .unwrap_or_else(|e| panic!("generates: {e:?}"));
    let code: Vec<String> = program
        .plan
        .flat_passes()
        .into_iter()
        .filter_map(|p| p.program.compute().map(|c| c.code.clone()))
        .collect();
    for source in &code {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{}\n{source}", e.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}\n{source}"));
    }
    code
}

fn reads(model: &GraphModel, key: &str) -> Value {
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": key } }))
            .expect("a query");
    serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON")
}

#[test]
fn a_zone_without_attributes_gets_the_model_defaults() {
    let def = definition(
        "group plain \"Plain\" {\n  compute as cell {\n    state a: f32\n    a = cell.texel.x\n  }\n  out r = sample_texture(a, uv()).color\n}\n",
    );
    let settings = compute_settings(&def);
    assert_eq!(
        settings.get("workgroupSize").map(String::as_str),
        Some("8x8")
    );
    assert_eq!(
        settings.get("texelsPerWorkgroup").map(String::as_str),
        Some("8x8")
    );
    assert!(!settings.contains_key("domain"), "{settings:?}");
}

#[test]
fn each_attribute_sets_its_setting_and_the_items_are_its_outputs() {
    let def = definition(ATTRS);
    let settings = compute_settings(&def);
    assert_eq!(
        settings.get("workgroupSize").map(String::as_str),
        Some("16x16")
    );
    assert_eq!(
        settings.get("texelsPerWorkgroup").map(String::as_str),
        Some("4x4")
    );
    assert_eq!(settings.get("domain"), Some(&item_id(&def, "second")));
}

#[test]
fn texels_follow_the_workgroup_when_left_out() {
    let def = definition(
        "group w \"W\" {\n  compute @workgroup(4, 4) as cell {\n    state a: f32\n    a = cell.texel.x\n  }\n  out r = sample_texture(a, uv()).color\n}\n",
    );
    let settings = compute_settings(&def);
    assert_eq!(
        settings.get("workgroupSize").map(String::as_str),
        Some("4x4")
    );
    assert_eq!(
        settings.get("texelsPerWorkgroup").map(String::as_str),
        Some("4x4")
    );
}

#[test]
fn a_size_the_model_doesnt_offer_is_refused_at_its_attribute() {
    let source =
        "group w \"W\" {\n  compute @workgroup(2, 2) {\n    state a: f32\n    a = 1\n  }\n}\n";
    assert_eq!(
        errors_of(source),
        vec![(
            2,
            11,
            Code::UnknownOption,
            "\"2x2\" isn't a workgroup size; workgroup sizes: 8x8, 4x4, 16x16".to_owned()
        )]
    );
}

#[test]
fn texels_more_than_the_workgroup_are_refused_at_their_attribute() {
    let source =
        "group w \"W\" {\n  compute @texels(16, 16) {\n    state a: f32\n    a = 1\n  }\n}\n";
    let errors = errors_of(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        (errors[0].0, errors[0].1, errors[0].2),
        (2, 11, Code::UnknownOption)
    );
    assert!(
        errors[0]
            .3
            .starts_with("Texels per workgroup (16 × 16) can't be more than the workgroup (8 × 8)"),
        "{errors:?}"
    );
}

#[test]
fn a_texel_count_the_model_doesnt_offer_is_refused() {
    let source =
        "group w \"W\" {\n  compute @texels(3, 3) {\n    state a: f32\n    a = 1\n  }\n}\n";
    let errors = errors_of(source);
    assert_eq!(
        errors[0].3,
        "\"3x3\" isn't a texel count; texel counts: 8x8, 1x1, 2x2, 4x4, 16x16".to_owned(),
        "{errors:?}"
    );
}

#[test]
fn a_domain_that_is_no_item_is_refused_listing_the_items() {
    let source =
        "group w \"W\" {\n  compute @domain(other) {\n    state a: f32\n    a = 1\n  }\n}\n";
    let errors = errors_of(source);
    assert_eq!((errors[0].0, errors[0].1), (2, 11), "{errors:?}");
    assert!(
        errors[0]
            .3
            .contains("no item \"other\" in this compute zone"),
        "{errors:?}"
    );
    assert!(errors[0].3.contains("items: a"), "{errors:?}");
}

#[test]
fn attributes_a_compute_zone_doesnt_take_are_refused() {
    let unknown = "group w \"W\" {\n  compute @size(4) {\n    state a: f32\n    a = 1\n  }\n}\n";
    let errors = errors_of(unknown);
    assert_eq!(
        (errors[0].0, errors[0].1, errors[0].2),
        (2, 11, Code::UnknownName)
    );
    assert!(
        errors[0].3.contains("no attribute @size on a compute zone"),
        "{errors:?}"
    );

    let arity = "group w \"W\" {\n  compute @workgroup(8) {\n    state a: f32\n    a = 1\n  }\n}\n";
    let errors = errors_of(arity);
    assert_eq!(
        (errors[0].0, errors[0].1, errors[0].2),
        (2, 11, Code::Syntax)
    );
}

#[test]
fn a_compute_item_has_no_initial_value_and_must_be_assigned() {
    let initial = "group w \"W\" {\n  compute {\n    state a: f32 = 1\n    a = 2\n  }\n}\n";
    let errors = errors_of(initial);
    assert_eq!(
        (errors[0].0, errors[0].1, errors[0].2),
        (3, 20, Code::Syntax),
        "{errors:?}"
    );

    let unassigned = "group w \"W\" {\n  compute {\n    state a: f32\n  }\n}\n";
    let errors = errors_of(unassigned);
    assert_eq!((errors[0].0, errors[0].1), (3, 11), "{errors:?}");
    assert!(
        errors[0].3.contains("\"a\" is never given a value"),
        "{errors:?}"
    );
}

#[test]
fn an_item_read_before_it_is_assigned_is_refused_at_the_read() {
    let source =
        "group w \"W\" {\n  compute {\n    state a: f32\n    let b = a\n    a = 1\n  }\n}\n";
    let errors = errors_of(source);
    assert_eq!((errors[0].0, errors[0].1), (4, 13), "{errors:?}");
    assert!(
        errors[0]
            .3
            .contains("\"a\" is read before its value is given"),
        "{errors:?}"
    );
}

#[test]
fn the_clock_reads_only_inside_its_zone() {
    let source = "group w \"W\" {\n  compute as cell {\n    state a: f32\n    a = cell.texel.x\n  }\n  out r = cell.uv.x\n}\n";
    let errors = errors_of(source);
    assert_eq!((errors[0].0, errors[0].1), (6, 11), "{errors:?}");
    assert!(
        errors[0].3.contains("no name \"cell\" in scope"),
        "{errors:?}"
    );
}

#[test]
fn a_zone_with_no_items_is_refused() {
    let errors = errors_of("group w \"W\" {\n  compute {\n  }\n}\n");
    assert_eq!((errors[0].0, errors[0].1), (2, 3), "{errors:?}");
    assert!(errors[0].3.contains("at least one item"), "{errors:?}");
}

#[test]
fn each_attribute_builds_a_dispatch_naga_accepts() {
    let def = definition(ATTRS);
    let model = drawing("attrs", &def, "color");
    let code = compute_code(&model);
    assert_eq!(code.len(), 1, "one dispatch for the zone");
    assert!(
        code[0].contains("@workgroup_size(16, 16, 1)"),
        "{}",
        code[0]
    );
}

#[test]
fn a_group_sharing_a_value_in_a_repeat_counted_by_the_workgroup_builds_and_validates() {
    let def = definition(TILE_SUM);
    let model = compute_root(&def);
    let zones = model.zone_analysis(model.project().root());
    assert!(zones.invalid_edges.is_empty(), "{:?}", zones.reasons);
    let code = compute_code(&model);
    assert_eq!(code.len(), 1);
    assert!(code[0].contains("workgroupBarrier();"), "{}", code[0]);
}

#[test]
fn the_reduction_gives_each_texel_its_partial_sum_on_the_cpu() {
    let model = compute_root(&definition(TILE_SUM));
    let options = EvalOptions {
        resolution: [4.0, 4.0],
        ..EvalOptions::default()
    };
    // Each invocation's value is its local index; four doubling steps leave each texel
    // with the sum of its neighbours at distance 1, 2, 4 and 8 that are in the workgroup.
    let expected = [
        120.0, 120.0, 119.0, 117.0, 114.0, 110.0, 105.0, 99.0, 92.0, 84.0, 75.0, 65.0, 54.0, 42.0,
        29.0, 15.0,
    ];
    for y in 0..4 {
        for x in 0..4 {
            let uv = [(f64::from(x) + 0.5) / 4.0, 1.0 - (f64::from(y) + 0.5) / 4.0];
            let value = evaluate_with(&model, "sample", "color", &options, uv).expect("evaluates");
            assert_eq!(value[0], expected[(y * 4 + x) as usize], "texel {x},{y}");
        }
    }
}

#[test]
fn a_zone_prints_its_attributes_and_builds_back_the_same() {
    let def = definition(ATTRS);
    let model = drawing("attrs", &def, "color");
    let printed = reads(&model, "attrs")["source"]
        .as_str()
        .expect("source")
        .to_owned();
    assert!(
        printed.contains("compute @workgroup(16, 16) @texels(4, 4) @domain(second) as cell {"),
        "{printed}"
    );
    assert_eq!(hydrated(&definition(&printed)), hydrated(&def), "{printed}");
}

#[test]
fn a_group_with_workgroup_memory_prints_and_builds_back_the_same() {
    let def = definition(TILE_SUM);
    let model = compute_root(&def);
    let printed = reads(&model, "tile-sum")["source"]
        .as_str()
        .expect("source")
        .to_owned();
    assert_eq!(hydrated(&definition(&printed)), hydrated(&def), "{printed}");
}

#[test]
fn a_printed_zone_checks_clean_in_its_project() {
    let def = definition(ATTRS);
    let model = drawing("attrs", &def, "color");
    let printed = reads(&model, "attrs")["source"]
        .as_str()
        .expect("source")
        .to_owned();
    let checked = check(&printed, &model, &["g".to_owned()]);
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
}

#[test]
fn workgroup_memory_read_twice_is_linked_to_both_reads() {
    let def = definition(
        "group twice \"Twice\" {\n  compute as cell {\n    state value: f32\n    let shared = workgroup_share(f32(cell.texel.x))\n    repeat 2 as i {\n      state sum: f32 = 0\n      sum += workgroup_read(shared, u32(i))\n    }\n    value = sum + workgroup_read(shared, 0u)\n  }\n  out color = sample_texture(value, uv()).color\n}\n",
    );
    let nodes = def["nodes"].as_array().expect("nodes");
    assert!(nodes.iter().all(|n| n["type"] != "reroute"), "{nodes:#?}");
}

const HISTOGRAM: &str = "group histogram \"Histogram\" {\n  compute @domain(px(8, 8)) as cell {\n    @length(5) @mode(add) state histogram: buffer<u32>\n    histogram[cell.texel.x % 4u] = 1u\n  }\n  let n = buffer_length(histogram)\n  out color = vec4f(f32(read_buffer(histogram, 1u) + n))\n}\n";

const MIXED: &str = "group mixed \"Mixed\" {\n  compute @domain(px(8, 4)) as cell {\n    state shade: vec4f\n    @mode(max) state peak: buffer<i32>\n    state last: buffer<vec3f>\n    shade = vec4f(f32(cell.texel.x))\n    peak[0u] = i32(cell.texel.x)\n    last[cell.texel.y] = vec3f(cell.uv, 1.0)\n  }\n  out color = sample_texture(shade, uv()).color + vec4f(read_buffer(last, 2u), f32(read_buffer(peak, 0u)))\n}\n";

#[test]
fn buffer_items_print_and_build_back_the_same() {
    for (key, source, line) in [
        ("histogram", HISTOGRAM, "histogram[mod_value] = 1"),
        ("mixed", MIXED, "@mode(max) state peak: buffer<i32>"),
    ] {
        let def = definition(source);
        let model = drawing(key, &def, "color");
        compute_code(&model);
        let printed = reads(&model, key)["source"]
            .as_str()
            .expect("source")
            .to_owned();
        assert!(printed.contains("@domain(px(8, "), "{printed}");
        assert!(printed.contains(line), "{printed}");
        assert_eq!(hydrated(&definition(&printed)), hydrated(&def), "{printed}");
        let checked = check(&printed, &model, &["g".to_owned()]);
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    }
}

#[test]
fn a_built_histogram_counts_its_texels() {
    let def = definition(HISTOGRAM);
    let model = drawing("histogram", &def, "color");
    let color = def["outputs"][0]["id"].as_str().expect("id");
    let value =
        evaluate_with(&model, "g", color, &EvalOptions::default(), [0.5, 0.5]).expect("evaluates");
    assert_eq!(value[0], 21.0);
}

#[test]
fn a_buffer_item_is_written_by_element_once() {
    let zone = |body: &str| {
        format!(
            "group g \"G\" {{\n  compute @domain(px(2, 2)) as cell {{\n    state h: buffer<u32>\n    {body}\n  }}\n  out n = buffer_length(h)\n}}\n"
        )
    };
    for (body, message) in [
        (
            "h = 1u",
            "\"h\" is a buffer: write one element, as `h[i] = …`",
        ),
        (
            "h[0u] += 1u",
            "write an element with `=`: the item's @mode says how \"h\" combines writes",
        ),
        (
            "h[0u] = 1u\n    h[1u] = 1u",
            "\"h\" is written once: each invocation writes one element",
        ),
        ("h[0u] = h", "\"h\" is a buffer this zone writes"),
    ] {
        let errors = errors_of(&zone(body));
        assert!(
            errors.iter().any(|e| e.3.starts_with(message)),
            "{body}: {errors:?}"
        );
    }
    let atomic = errors_of(
        "group g \"G\" {\n  compute @domain(px(2, 2)) as cell {\n    @mode(add) state h: buffer<f32>\n    h[0u] = 1.0\n  }\n  out n = buffer_length(h)\n}\n",
    );
    assert!(!atomic.is_empty(), "{atomic:?}");
}

const SHIFT: &str = "group shift \"Shift\" {\n  in by: vec2i\n  compute as cell {\n    state image: vec4f\n    image[by] = vec4f(1.0)\n  }\n  out color = sample_texture(image, uv()).color\n}\n";

const STORED: &str = "group stored \"Stored\" {\n  compute as cell {\n    state image: vec4f\n    image[vec2i(3, 4)] = vec4f(1.0)\n  }\n  out color = sample_texture(image, uv()).color\n}\n";

#[test]
fn a_texture_item_written_at_a_position_prints_and_builds_back_the_same() {
    for (key, source, line) in [("shift", SHIFT, "[by] ="), ("stored", STORED, "(3, 4)] =")] {
        let def = definition(source);
        let model = drawing(key, &def, "color");
        let printed = reads(&model, key)["source"]
            .as_str()
            .expect("source")
            .to_owned();
        assert!(printed.contains(line), "{printed}");
        assert_eq!(hydrated(&definition(&printed)), hydrated(&def), "{printed}");
        let checked = check(&printed, &model, &["g".to_owned()]);
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    }
}

#[test]
fn a_position_from_a_group_input_left_unlinked_writes_at_the_texel() {
    let def = definition(SHIFT);
    let code = compute_code(&drawing("shift", &def, "color"));
    assert!(
        code[0].contains("vec2i(runtime_texel)"),
        "nothing is given for the position: {}",
        code[0]
    );
    let code = compute_code(&drawing("stored", &definition(STORED), "color"));
    assert!(!code[0].contains("vec2i(runtime_texel)"), "{}", code[0]);
}

#[test]
fn a_texture_item_is_written_at_a_position_as_its_only_assignment() {
    let zone = |body: &str| {
        format!(
            "group g \"G\" {{\n  compute as cell {{\n    state a: f32\n    {body}\n  }}\n  out color = sample_texture(a, uv()).color\n}}\n"
        )
    };
    let only =
        "\"a\" is written at a position, so that's its only assignment: `a[p] = …`".to_owned();
    for (body, message) in [
        ("a = 1.0\n    a[vec2i(0, 0)] = 2.0", only.clone()),
        ("a[vec2i(0, 0)] = 1.0\n    a = 2.0", only),
        (
            "a[vec2i(0, 0)] += 1.0",
            "write \"a\" at a position with `=`".to_owned(),
        ),
    ] {
        let errors = errors_of(&zone(body));
        assert!(errors.iter().any(|e| e.3 == message), "{body}: {errors:?}");
    }
}

const KEPT: &str = "group kept \"Kept\" {\n  compute @domain(px(8, 1)) as cell {\n    @length(8) state made: buffer<u32>\n    made[cell.texel.x] = cell.texel.x + 1u\n  }\n  passes 2 as i {\n    @length(8) state total: buffer<u32> = made\n    compute @domain(px(8, 1)) as step {\n      @length(8) state added: buffer<u32>\n      added[step.texel.x] = read_buffer(total, step.texel.x) * 2u\n    }\n    total = added\n  }\n  simulate as dt {\n    @length(8) state frames: buffer<u32>\n    compute @domain(px(8, 1)) as tick {\n      @length(8) state counted: buffer<u32>\n      counted[tick.texel.x] = read_buffer(frames, tick.texel.x) + 1u\n    }\n    frames = counted\n  }\n  out color = vec4f(f32(read_buffer(total, 2u) + read_buffer(frames, 0u)))\n}\n";

#[test]
fn state_buffer_items_print_and_build_back_the_same() {
    let def = definition(KEPT);
    let model = drawing("kept", &def, "color");
    compute_code(&model);
    let printed = reads(&model, "kept")["source"]
        .as_str()
        .expect("source")
        .to_owned();
    for line in [
        "@length(8) state total: buffer<u32> = made",
        "@length(8) state frames: buffer<u32>\n",
        "total = added",
    ] {
        assert!(printed.contains(line), "{printed}");
    }
    assert_eq!(hydrated(&definition(&printed)), hydrated(&def), "{printed}");
    let checked = check(&printed, &model, &["g".to_owned()]);
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
}

#[test]
fn a_state_buffer_takes_no_mode_and_a_repeat_zone_no_buffer() {
    for (source, message) in [
        (
            "group g \"G\" {\n  passes 2 as i {\n    @mode(add) state h: buffer<u32>\n  }\n  out n = buffer_length(h)\n}\n",
            "@mode is for a compute zone's buffer",
        ),
        (
            "group g \"G\" {\n  repeat 2 as i {\n    state h: buffer<u32>\n  }\n  out n = buffer_length(h)\n}\n",
            "a repeat zone's item can't be a buffer",
        ),
    ] {
        let errors = errors_of(source);
        assert!(
            errors.iter().any(|e| e.3.starts_with(message)),
            "{source}: {errors:?}"
        );
    }
}

/// Two buffers of one zone, each read by a zone of its own, every zone calling `invocation()`.
const CHAINED: &str = "  compute @domain(px(4, 1)) as cell {\n    @length(4) state a: buffer<u32>\n    @length(4) state b: buffer<u32>\n    let i = invocation().local_index\n    a[i] = i\n    b[i] = i + 10u\n  }\n  compute @domain(px(4, 1)) as cell {\n    @length(4) state c: buffer<u32>\n    let i = invocation().local_index\n    c[i] = read_buffer(b, i)\n  }\n  compute @domain(px(4, 1)) as cell {\n    @length(4) state d: buffer<u32>\n    let i = invocation().local_index\n    d[i] = read_buffer(a, i)\n  }\n";

/// The same, sharing the value through workgroup memory.
const SHARING: &str = "  compute @domain(px(4, 1)) as cell {\n    @length(4) state a: buffer<u32>\n    @length(4) state b: buffer<u32>\n    let shared = workgroup_share(cell.texel.x)\n    a[cell.texel.x] = workgroup_read(shared, 0u)\n    b[cell.texel.x] = workgroup_read(shared, 1u) + 9u\n  }\n  compute @domain(px(4, 1)) as cell {\n    @length(4) state c: buffer<u32>\n    let shared = workgroup_share(read_buffer(b, cell.texel.x))\n    c[cell.texel.x] = workgroup_read(shared, 1u)\n  }\n  compute @domain(px(4, 1)) as cell {\n    @length(4) state d: buffer<u32>\n    let shared = workgroup_share(read_buffer(a, cell.texel.x))\n    d[cell.texel.x] = workgroup_read(shared, 1u)\n  }\n";

#[test]
fn zones_reading_each_others_buffers_stay_apart() {
    for (body, expected) in [(CHAINED, 11.0 + 1.0), (SHARING, 10.0 + 0.0)] {
        for (open, close) in [
            ("", ""),
            ("  passes 2 as p {\n", "  }\n"),
            ("  simulate as dt {\n", "  }\n"),
        ] {
            let kept = if open.is_empty() {
                format!("{body}  out color = vec4f(f32(read_buffer(c, 1u) + read_buffer(d, 1u)))\n")
            } else {
                format!(
                    "  compute @domain(px(1, 1)) as seed {{\n    @length(1) state zero: buffer<u32>\n    zero[0u] = 0u\n  }}\n{open}    @length(1) state total: buffer<u32> = zero\n{body}    compute @domain(px(1, 1)) as sum {{\n      @length(1) state made: buffer<u32>\n      made[0u] = read_buffer(c, 1u) + read_buffer(d, 1u)\n    }}\n    total = made\n{close}  out color = vec4f(f32(read_buffer(total, 0u)))\n"
                )
            };
            let def = definition(&format!("group chained \"Chained\" {{\n{kept}}}\n"));
            let model = drawing("chained", &def, "color");
            compute_code(&model);
            if open != "  simulate as dt {\n" {
                let color = def["outputs"][0]["id"].as_str().expect("id");
                let value = evaluate_with(&model, "g", color, &EvalOptions::default(), [0.5, 0.5])
                    .expect("evaluates");
                assert_eq!(value[0], expected, "{kept}");
            }
        }
    }
}

/// A zone's body with `value` computed from a texture and a buffer that earlier
/// zones write, by nodes nothing of the zone's clock reaches.
fn reading_outside(value: &str) -> String {
    format!(
        "group reads \"Reads\" {{\n  compute @domain(px(2, 1)) as seed {{\n    state a: vec4f\n    a = vec4f(f32(seed.texel.x))\n  }}\n  compute @domain(px(1, 1)) as count {{\n    @length(1) state b: buffer<u32>\n    b[0u] = 2u\n  }}\n  compute @domain(px(1, 1)) as cell {{\n    state fit: vec4f\n    let value = {value}\n    fit = value + vec4f(0, 0, 0, 1)\n  }}\n  out color = load_texel(fit, vec2i(0), 0)\n}}\n"
    )
}

#[test]
fn a_read_outside_a_zone_of_what_every_pixel_reads_alike_is_made_by_its_dispatch() {
    for (value, read) in [
        ("load_texel(a, vec2i(1), 0)", "textureLoad(runtime_texture"),
        (
            "sample_texture(a, vec2f(0.75, 0.5)).color",
            "vec2f(f32(0.75), f32(0.5))",
        ),
        ("vec4f(f32(read_buffer(b, 0u)))", "runtime_buffer"),
        (
            "vec4f(texture_size(a, 0).size.x)",
            "textureDimensions(runtime_texture",
        ),
        (
            "load_texel(a, vec2i(read_buffer(b, 0u)), 0) * 0.5",
            "textureLoad(runtime_texture",
        ),
    ] {
        let model = drawing("reads", &definition(&reading_outside(value)), "color");
        let code = compute_code(&model);
        assert!(code.len() > 1, "{value}: the writer and the reader");
        assert!(
            code.iter().any(|c| c.contains(read)),
            "{value}:\n{}",
            code.join("\n")
        );
    }
}

#[test]
fn a_value_per_pixel_outside_a_zone_is_refused_where_it_enters() {
    for value in [
        "vec4f(uv(), 0, 0)",
        "sample_texture(a).color",
        "load_texel(a, vec2i(uv()), 0)",
    ] {
        let errors = errors_of(&reading_outside(value));
        assert!(
            errors
                .iter()
                .any(|(.., message)| message == shader_graph::frame::COMPUTE_PIXEL_REASON),
            "{value}: {errors:?}"
        );
    }
}

/// A group calling `inner`, whose compute zone, Repeat Passes zone and simulation nothing reads,
/// each sizing a texture whose own size is read.
const UNREAD: &str = "group inner \"Inner\" {\n  compute @domain(px(1, 1)) as cell {\n    state a: vec4f\n    a = vec4f(1)\n  }\n  passes 2 as i {\n    @format(rgba32float) @size(px(2, 2)) state s: texture = render @size(px(2, 2)) { out color = vec4f(0) }\n    s = render @size(px(2, 2)) { out color = vec4f(1) }\n  }\n  simulate as dt {\n    @format(rgba32float) @size(scale(1, like = a)) state k: texture = render @size(px(1, 1)) { out color = vec4f(0) }\n    k = k\n  }\n  let of_compute = render @size(scale(1, like = a)) { out color = vec4f(1) }\n  let of_passes = render @size(scale(1, like = s)) { out color = vec4f(1) }\n  let of_simulation = render @size(scale(1, like = k)) { out color = vec4f(1) }\n  out result = vec4f(texture_size(of_compute.color, 0).size.x + texture_size(of_passes.color, 0).size.x + texture_size(of_simulation.color, 0).size.x)\n}\ngroup outer \"Outer\" {\n  let unread = inner()\n  out color = vec4f(0.5)\n}\n";

#[test]
fn a_group_nothing_reads_runs_nothing_and_leaves_a_whole_plan() {
    let built = build(UNREAD).unwrap_or_else(|errors| panic!("{errors:?}"));
    let definitions: Vec<(&str, Value)> = built
        .entries
        .iter()
        .map(|e| {
            let definition = serde_json::to_value(&e.definition).expect("serialises");
            (e.id.as_str(), definition)
        })
        .collect();
    let output = definitions[1].1["outputs"][0]["id"].clone();
    let root = json!({
        "nodes": [
            { "id": "out", "type": "frag-output", "data": {} },
            { "id": "g", "type": "node-group", "data": {},
              "group": { "definitionRef": definitions[1].0, "locked": false } }
        ],
        "edges": [
            { "id": "0", "source": "g", "target": "out", "sourceHandle": output, "targetHandle": "color" }
        ],
        "label": "Root", "locked": false, "inputs": [], "outputs": []
    });
    let model = project_of(&definitions, root);
    let plan = model.generate().expect("generates").plan;
    assert_eq!(plan.flat_passes().len(), 1);
    to_player_plan(&plan).expect("everything the plan refers to is declared");
}

#[test]
fn an_output_without_a_type_that_carries_a_buffer_links_only_where_a_buffer_can() {
    let def = definition(
        "group g \"G\" {\n  compute @domain(px(4, 4)) as cell {\n    @length(16) @mode(add) state h: buffer<u32>\n    h[cell.texel.x] = 1u\n  }\n  out h = h\n}\n",
    );
    let output = def["outputs"][0]["id"].as_str().expect("id").to_owned();
    let mut model = drawing("g", &def, "h");
    // A link made before the output carried a buffer is an error, not invalid WGSL.
    let error = model
        .generate()
        .expect_err("a buffer drawn as a colour")
        .to_string();
    assert!(error.contains("buffer<u32>"), "{error}");
    let link = Connection::new("g", output.clone(), "out", "color");
    assert_eq!(
        model.resolve_output_handle_type_at("g", &output, &[]),
        WgslType::Buffer(BufferElement::U32)
    );
    assert!(!model.is_valid_connection(&link));
    model.delete_nodes(&[], &["0".to_owned()]);
    assert!(!model.is_valid_connection(&link));
}
