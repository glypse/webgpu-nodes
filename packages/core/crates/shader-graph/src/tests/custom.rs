use crate::codegen::ShaderOptions;
use crate::graph::{GraphProject, LoadError, ROOT_ID};
use crate::nodes::{custom_sockets, is_socket_name};
use crate::testing::{TestGraph, validate_compute, validate_wgsl};
use crate::types::{CustomSockets, HandleDef, NodeData, WgslType};
use crate::zones::ZoneKind;

fn sockets(inputs: &[(&str, &str, WgslType)], outputs: &[(&str, &str, WgslType)]) -> CustomSockets {
    let handles = |list: &[(&str, &str, WgslType)]| {
        list.iter()
            .map(|(id, label, ty)| HandleDef::new(*id, *label, *ty))
            .collect()
    };
    CustomSockets {
        inputs: handles(inputs),
        outputs: handles(outputs),
    }
}

fn two_outputs() -> (String, CustomSockets) {
    (
        "sum = a + b;\ndiff = vec2f(a - b);".to_owned(),
        sockets(
            &[("a", "a", WgslType::F32), ("b", "b", WgslType::F32)],
            &[
                ("sum", "sum", WgslType::F32),
                ("diff", "diff", WgslType::Vec2f),
            ],
        ),
    )
}

fn custom(g: &mut TestGraph, code: Option<String>, sockets: Option<CustomSockets>) -> String {
    let id = g.add("custom-wgsl");
    g.model.update_node_data(&id, |d: &mut NodeData| {
        if code.is_some() {
            d.code = code;
        }
        if sockets.is_some() {
            d.sockets = sockets;
        }
    });
    id
}

#[test]
fn compiles_its_code_into_a_function_returning_its_outputs() {
    let mut g = TestGraph::new();
    let (code, s) = two_outputs();
    let c = custom(&mut g, Some(code), Some(s));
    let out = g.output();
    g.link((&c, "sum"), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(
        wgsl.contains("var sum: f32;") && wgsl.contains("var diff: vec2f;"),
        "{wgsl}"
    );
    assert!(wgsl.contains("(a: f32, b: f32) -> custom_"), "{wgsl}");
}

#[test]
fn validates_with_the_default_code_and_sockets() {
    let mut g = TestGraph::new();
    let c = g.add("custom-wgsl");
    let out = g.output();
    g.link((&c, "color"), (&out, "color"));
    g.wgsl();
}

#[test]
fn leaves_invalid_code_to_the_shader_compiler() {
    let mut g = TestGraph::new();
    let (_, s) = two_outputs();
    let c = custom(&mut g, Some("sum = undefined_name;".to_owned()), Some(s));
    let out = g.output();
    g.link((&c, "sum"), (&out, "color"));
    let code = g.program().program.code;
    assert!(std::panic::catch_unwind(|| validate_wgsl(&code)).is_err());
}

#[test]
fn keeps_its_code_and_sockets_through_save_and_load() {
    let mut g = TestGraph::new();
    let (code, s) = two_outputs();
    let c = custom(&mut g, Some(code.clone()), Some(s.clone()));
    let loaded = GraphProject::from_json(&g.model.project().to_json()).expect("loads");
    let node = loaded.root().node(&c).expect("kept");
    assert_eq!(node.data.code.as_deref(), Some(code.as_str()));
    assert_eq!(custom_sockets(&node.data), s);
}

fn load_with_label(label: &str) -> Result<GraphProject, LoadError> {
    let mut g = TestGraph::new();
    let s = sockets(
        &[("a", "taken", WgslType::F32)],
        &[("b", label, WgslType::F32)],
    );
    custom(&mut g, None, Some(s));
    GraphProject::from_json(&g.model.project().to_json())
}

#[test]
fn refuses_socket_names_from_a_file_that_arent_wgsl_names_of_their_own() {
    assert!(load_with_label("free").is_ok());
    assert!(load_with_label("taken").is_err());
    assert!(load_with_label("x: f32) { evil(); } fn y(").is_err());
}

#[test]
fn keeps_socket_ids_out_of_its_shaders_syntax() {
    let hostile = "b; evil(); let c";
    let mut g = TestGraph::new();
    let s = sockets(
        &[],
        &[
            (hostile, "one", WgslType::F32),
            ("other", "two", WgslType::F32),
        ],
    );
    let c = custom(&mut g, Some("one = 1.0;\ntwo = 2.0;".to_owned()), Some(s));
    let out = g.output();
    g.link((&c, hostile), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(!wgsl.contains("evil();"), "{wgsl}");
}

#[test]
fn takes_only_wgsl_identifiers_as_socket_names() {
    assert!(is_socket_name("color") && is_socket_name("_tmp2"));
    for name in [
        "2x", "a b", "let", "vec3f", "mat4x4", "__x", "_", "", "vec2", "mat2x3h",
    ] {
        assert!(!is_socket_name(name), "{name}");
    }
    assert!(is_socket_name("vec5") && is_socket_name("matrix"));
}

#[test]
fn renames_sockets_to_free_valid_names_only() {
    let mut g = TestGraph::new();
    let (code, s) = two_outputs();
    let c = custom(&mut g, Some(code), Some(s));
    assert!(!g.model.rename_custom_socket(&c, true, "a", "b"));
    assert!(!g.model.rename_custom_socket(&c, true, "a", "fn"));
    assert!(g.model.rename_custom_socket(&c, true, "a", " x "));
    let node = g.model.node(&c).expect("node");
    assert_eq!(custom_sockets(&node.data).inputs[0].label, "x");
}

#[test]
fn drops_links_to_removed_sockets_and_to_sockets_that_no_longer_fit() {
    let mut g = TestGraph::new();
    let (code, s) = two_outputs();
    let c = custom(&mut g, Some(code), Some(s));
    let v = g.add("declare");
    g.force_type(&v, WgslType::Vec4f);
    g.model
        .set_custom_socket_type(&c, true, "a", WgslType::Vec4f);
    let out = g.output();
    g.link((&v, "value"), (&c, "a"));
    g.link((&c, "diff"), (&out, "color"));
    assert_eq!(g.model.root().edges().len(), 2);
    g.model.remove_custom_socket(&c, false, "diff");
    let targets: Vec<&str> = g
        .model
        .root()
        .edges()
        .iter()
        .map(|e| e.target_handle.as_str())
        .collect();
    assert_eq!(targets, ["a"]);
    g.model
        .set_custom_socket_type(&c, true, "a", WgslType::Bool);
    assert!(g.model.root().edges().is_empty());
}

#[test]
fn moves_sockets_within_their_side() {
    let mut g = TestGraph::new();
    let (code, s) = two_outputs();
    let c = custom(&mut g, Some(code), Some(s));
    g.model.move_custom_socket(&c, true, "a", 1);
    let node = g.model.node(&c).expect("node");
    let labels: Vec<String> = custom_sockets(&node.data)
        .inputs
        .into_iter()
        .map(|h| h.label)
        .collect();
    assert_eq!(labels, ["b", "a"]);
}

#[test]
fn adds_sockets_with_free_names() {
    let mut g = TestGraph::new();
    let c = g.add("custom-wgsl");
    let first = g
        .model
        .add_custom_socket(&c, true, WgslType::F32)
        .expect("added");
    let second = g
        .model
        .add_custom_socket(&c, true, WgslType::F32)
        .expect("added");
    assert_eq!(
        (first.label.as_str(), second.label.as_str()),
        ("input", "input2")
    );
}

fn with_module(g: &mut TestGraph, module: &str, code: &str, sockets: CustomSockets) -> String {
    let id = custom(g, Some(code.to_owned()), Some(sockets));
    g.model.set_custom_module(&id, module);
    id
}

fn scalar_in_vec4_out() -> CustomSockets {
    sockets(&[("a", "a", WgslType::F32)], &[("v", "v", WgslType::Vec4f)])
}

fn messages(g: &TestGraph, code: &str) -> Vec<String> {
    g.model
        .diagnostics(&[], None)
        .into_iter()
        .filter(|d| d.code == code)
        .map(|d| d.message)
        .collect()
}

const DOUBLE: &str = "fn scale_by_two(x: f32) -> f32 {\n  return 2.0 * x;\n}";

#[test]
fn emits_module_code_once_for_nodes_that_share_it() {
    let mut g = TestGraph::new();
    let first = with_module(
        &mut g,
        DOUBLE,
        "v = vec4f(scale_by_two(a));",
        scalar_in_vec4_out(),
    );
    let second = with_module(
        &mut g,
        DOUBLE,
        "v = vec4f(scale_by_two(a));",
        scalar_in_vec4_out(),
    );
    let v = g.add("declare");
    g.force_type(&v, WgslType::F32);
    let sum = g.add("add");
    g.force_type(&sum, WgslType::Vec4f);
    g.link((&v, "value"), (&first, "a"));
    g.link((&v, "value"), (&second, "a"));
    g.link((&first, "v"), (&sum, "operands"));
    g.link((&second, "v"), (&sum, "operands"));
    let out = g.output();
    g.link((&sum, "result"), (&out, "color"));
    let wgsl = g.wgsl();
    assert_eq!(wgsl.matches("fn scale_by_two").count(), 1, "{wgsl}");
    assert!(messages(&g, "custom-wgsl-refused").is_empty());
}

#[test]
fn refuses_a_module_whose_name_another_module_declares() {
    let mut g = TestGraph::new();
    let other = "fn scale_by_two(x: f32) -> f32 {\n  return x;\n}";
    let first = with_module(
        &mut g,
        DOUBLE,
        "v = vec4f(scale_by_two(a));",
        scalar_in_vec4_out(),
    );
    let second = with_module(
        &mut g,
        other,
        "v = vec4f(scale_by_two(a));",
        scalar_in_vec4_out(),
    );
    let v = g.add("declare");
    g.force_type(&v, WgslType::F32);
    g.link((&v, "value"), (&first, "a"));
    g.link((&v, "value"), (&second, "a"));
    let sum = g.add("add");
    g.force_type(&sum, WgslType::Vec4f);
    g.link((&first, "v"), (&sum, "operands"));
    g.link((&second, "v"), (&sum, "operands"));
    let out = g.output();
    g.link((&sum, "result"), (&out, "color"));
    let reasons = messages(&g, "custom-wgsl-refused");
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].contains("scale_by_two"), "{reasons:?}");
    let wgsl = g.wgsl();
    assert_eq!(wgsl.matches("fn scale_by_two").count(), 1, "{wgsl}");
}

#[test]
fn refuses_module_names_generated_code_uses() {
    let mut g = TestGraph::new();
    let c = with_module(
        &mut g,
        "fn custom_helper() -> f32 {\n  return 1.0;\n}",
        "v = vec4f(custom_helper());",
        scalar_in_vec4_out(),
    );
    let out = g.output();
    g.link((&c, "v"), (&out, "color"));
    assert_eq!(messages(&g, "custom-wgsl-refused").len(), 1);
    g.wgsl();
}

#[test]
fn refuses_workgroup_memory_outside_a_compute_zone() {
    let mut g = TestGraph::new();
    let c = with_module(
        &mut g,
        "var<workgroup> tile: f32;",
        "tile = a;\nv = vec4f(tile);",
        scalar_in_vec4_out(),
    );
    let out = g.output();
    g.link((&c, "v"), (&out, "color"));
    let reasons = messages(&g, "custom-wgsl-refused");
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].contains("compute zone"), "{reasons:?}");
    g.wgsl();
}

#[test]
fn accepts_workgroup_memory_in_a_compute_zone() {
    let mut g = TestGraph::new();
    let zone = g
        .model
        .create_zone(ZoneKind::Compute, Default::default())
        .expect("a compute zone");
    let output = g.model.zone_nodes(&zone).expect("paired").output.id;
    let item = g.model.zone_items_of(&zone)[0].id.clone();
    let texel_sockets = sockets(
        &[("a", "a", WgslType::Vec2f)],
        &[("v", "v", WgslType::Vec4f)],
    );
    let c = with_module(
        &mut g,
        "var<workgroup> tile: vec2f;",
        "tile = a;\nv = vec4f(tile, 0.0, 1.0);",
        texel_sockets,
    );
    g.link((&zone, "texel"), (&c, "a"));
    g.link((&c, "v"), (&output, &item));
    let out = g.output();
    let read = g.add("sample-texture");
    let uv = g.add("uv");
    g.link((&output, &item), (&read, "texture"));
    g.link((&uv, "uv"), (&read, "uv"));
    g.link((&read, "color"), (&out, "color"));
    assert!(messages(&g, "custom-wgsl-refused").is_empty());
    for pass in g.program().plan.flat_passes() {
        if pass.program.compute().is_some() {
            validate_compute(pass.program.code(), "runtime_compute_main");
        } else {
            validate_wgsl(pass.program.code());
        }
    }
}

fn texture_sockets() -> CustomSockets {
    sockets(
        &[
            ("uv", "uv", WgslType::Vec2f),
            ("image", "image", WgslType::Texture),
        ],
        &[("color", "color", WgslType::Vec4f)],
    )
}

const SAMPLE: &str = "color = textureSampleLevel(image, linear_clamp, uv, 0.0);";

#[test]
fn reads_a_linked_texture_input_by_its_label() {
    let mut g = TestGraph::new();
    let c = custom(&mut g, Some(SAMPLE.to_owned()), Some(texture_sockets()));
    let uv = g.add("uv");
    let texture = g.add("render-texture");
    let item = g.model.render_items_of(&texture)[0].id.clone();
    g.link((&uv, "uv"), (&texture, &item));
    g.link((&uv, "uv"), (&c, "uv"));
    g.link((&texture, &item), (&c, "image"));
    let out = g.output();
    g.link((&c, "color"), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(wgsl.contains("image: texture_2d<f32>"), "{wgsl}");
    assert!(wgsl.contains("linear_clamp: sampler"), "{wgsl}");
    assert!(wgsl.contains("runtime_sampler_linear_clamp"), "{wgsl}");
    let options = ShaderOptions {
        glsl: true,
        uniform_scopes: vec![ROOT_ID.to_owned()],
        interface_only: false,
        no_folding: false,
        no_hoisting: false,
    };
    let translated: Vec<bool> = g
        .model
        .generate_with(&options)
        .expect("generates")
        .plan
        .flat_passes()
        .into_iter()
        .filter_map(|pass| pass.program.render().map(|p| matches!(p.glsl, Some(Ok(_)))))
        .collect();
    assert!(
        !translated.is_empty() && translated.iter().all(|t| *t),
        "{translated:?}"
    );
}

#[test]
fn an_unlinked_texture_input_still_compiles() {
    let mut g = TestGraph::new();
    let c = custom(&mut g, Some(SAMPLE.to_owned()), Some(texture_sockets()));
    let uv = g.add("uv");
    g.link((&uv, "uv"), (&c, "uv"));
    let out = g.output();
    g.link((&c, "color"), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(wgsl.contains("image: texture_2d<f32>"), "{wgsl}");
}

#[test]
fn takes_no_sampler_parameter_the_body_does_not_name() {
    let mut g = TestGraph::new();
    let c = custom(
        &mut g,
        Some(SAMPLE.replace("linear_clamp", "nearest_clamp")),
        Some(texture_sockets()),
    );
    let uv = g.add("uv");
    g.link((&uv, "uv"), (&c, "uv"));
    let out = g.output();
    g.link((&c, "color"), (&out, "color"));
    let wgsl = g.wgsl();
    assert!(wgsl.contains("nearest_clamp: sampler"), "{wgsl}");
    assert!(!wgsl.contains("linear_clamp: sampler"), "{wgsl}");
}

#[test]
fn refuses_socket_names_generated_code_or_samplers_use() {
    for name in [
        "runtime_x",
        "v_x",
        "h_x",
        "u_x",
        "custom_x",
        "linear_clamp",
        "nearest_clamp",
    ] {
        assert!(!is_socket_name(name), "{name}");
    }
    assert!(is_socket_name("image") && is_socket_name("runtime"));
}

#[test]
fn keeps_its_module_through_save_and_load() {
    let mut g = TestGraph::new();
    let c = with_module(
        &mut g,
        DOUBLE,
        "v = vec4f(scale_by_two(a));",
        scalar_in_vec4_out(),
    );
    let loaded = GraphProject::from_json(&g.model.project().to_json()).expect("loads");
    let node = loaded.root().node(&c).expect("kept");
    assert_eq!(node.data.module.as_deref(), Some(DOUBLE));
}

#[test]
fn a_texture_read_with_both_samplers_is_a_webgl2_requirement() {
    use crate::compatibility::{Requirement, Target, of_plan};
    let mut g = TestGraph::new();
    let code = "color = mix(textureSampleLevel(image, linear_clamp, uv, 0.0), textureSampleLevel(image, nearest_clamp, uv, 0.0), 0.5);";
    let c = custom(&mut g, Some(code.to_owned()), Some(texture_sockets()));
    let uv = g.add("uv");
    let texture = g.add("render-texture");
    let item = g.model.render_items_of(&texture)[0].id.clone();
    g.link((&uv, "uv"), (&texture, &item));
    g.link((&uv, "uv"), (&c, "uv"));
    g.link((&texture, &item), (&c, "image"));
    let out = g.output();
    g.link((&c, "color"), (&out, "color"));
    g.wgsl();
    let plan = g.program().plan;
    let found = of_plan(&plan);
    assert!(
        found.iter().any(|i| i.target == Target::WebGl2
            && i.requirement == Requirement::TextureSamplers
            && i.nodes.iter().any(|n| n.node == c)),
        "{found:?}"
    );
}
