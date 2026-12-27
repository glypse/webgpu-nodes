//! The signatures of the node types and library groups the group text can call.

use shader_graph::graph::group_text::signatures;

fn line_of(name: &str) -> String {
    let prefix = |line: &&String| {
        line.starts_with(&format!("{name}(")) || line.starts_with(&format!("{name}<"))
    };
    let all = signatures();
    let found: Vec<&String> = all.iter().filter(prefix).collect();
    assert_eq!(found.len(), 1, "{name}: {found:?}");
    found[0].clone()
}

#[test]
fn a_registry_node_with_an_enum_socket_names_its_variants() {
    assert_eq!(
        line_of("sample_texture"),
        "sample_texture(texture: texture, uv: vec2f, interpolation: linear | closest = linear, \
         extension: clamp | repeat | mirror | transparent = clamp, level: f32 = 0) \
         -> (color: vec4f, alpha: f32)"
    );
}

#[test]
fn a_node_whose_inputs_share_a_type_takes_it_as_a_type_variable() {
    assert_eq!(
        line_of("mix"),
        "mix<T: f32 | vec2f | vec3f | vec4f>(e1: T = 0, e2: T = 0, e3: T = 0) -> T"
    );
}

#[test]
fn a_node_whose_output_is_fixed_keeps_its_type() {
    assert_eq!(
        line_of("length"),
        "length<T: vec2f | vec3f | vec4f | f32>(e1: T = 0) -> f32"
    );
}

#[test]
fn a_type_family_is_its_header_and_a_constructor_is_its_inputs() {
    assert_eq!(
        line_of("declare"),
        "declare<T: f32 | vec2f | vec3f | vec4f | i32 | vec2i | vec3i | vec4i | u32 | vec2u \
         | vec3u | vec4u | bool | vec2b | vec3b | vec4b>(x: T = 0, y: T = 0, z: T = 0, w: T = 0) -> T"
    );
}

#[test]
fn a_node_with_a_single_output_is_its_type() {
    assert_eq!(line_of("resolution"), "resolution() -> vec2f");
    assert_eq!(line_of("uv"), "uv() -> vec2f");
}

#[test]
fn a_library_group_is_named_without_its_prefix_with_its_types() {
    assert_eq!(line_of("luma"), "luma(rgb: vec3f) -> (luma: f32)");
    assert_eq!(
        line_of("flow_wheel"),
        "flow_wheel(vector: vec2f, max: f32 = 0.1) -> (color: vec3f)"
    );
}

#[test]
fn a_group_type_variable_is_its_union_and_its_outputs_are_named() {
    assert_eq!(
        line_of("remap"),
        "remap<T: f32 | vec2f | vec3f | vec4f>(value: T = 0, from_min: T = 0, from_max: T = 1, \
         to_min: T = 0, to_max: T = 1) -> (result: T)"
    );
}

#[test]
fn a_group_enum_input_names_its_variants_and_default() {
    assert_eq!(
        line_of("aspect_uv"),
        "aspect_uv(coordinates: vec2f, mode: contain_fit | cover_fill | stretch = contain_fit) \
         -> (coordinates: vec2f)"
    );
    assert_eq!(
        line_of("warp"),
        "warp(texture: texture, flow: texture, amount: f32 = 1, \
         edges: clamp | repeat | mirror | transparent = clamp) -> (color: vec4f)"
    );
}

#[test]
fn every_signature_is_listed_once_and_sorted_by_name() {
    let all = signatures();
    let names: Vec<&str> = all
        .iter()
        .map(|s| s.split(['(', '<']).next().unwrap_or_default())
        .collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
    assert!(names.iter().all(|n| !n.starts_with("std")), "{names:?}");
    let mut unique = names.clone();
    unique.dedup();
    assert_eq!(unique.len(), names.len(), "{names:?}");
}
