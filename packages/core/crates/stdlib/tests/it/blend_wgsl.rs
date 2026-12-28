//! `std-blend`'s WGSL for a few modes, with its base driven by the pixel's UV
//! (the library goldens use unlinked inputs, which fold to a frame value and
//! show none of the mode's code). Each mode's program may only contain the code
//! that mode uses.

use serde_json::json;
use shader_graph::codegen::plan_passes;
use shader_graph::graph::{GraphModel, GraphProject, GroupSide, IdSource};
use shader_graph::library;

fn reference(group: &str) -> String {
    library::entries()
        .iter()
        .find(|e| e.id == group)
        .unwrap_or_else(|| panic!("{group} is in the library"))
        .reference
        .clone()
}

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

/// The program of `std-blend` with `space`, `model` and `mode` as enum values.
fn blend_program(space: i64, model: i64, mode: i64) -> String {
    let blend = reference("std-blend");
    let pad = reference("std-pad-vector");
    let input = |label: &str| socket("std-blend", GroupSide::Input, label);
    let root = json!({
        "definitions": { "__root__": {
            "nodes": [
                { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
                { "id": "uv", "type": "uv", "data": {}, "position": { "x": 0, "y": 0 } },
                { "id": "pad", "type": "node-group", "data": { "values": {} },
                  "position": { "x": 0, "y": 0 }, "group": { "definitionRef": pad, "locked": true } },
                { "id": "other", "type": "declare", "data": { "types": { "declare": "vec4f" },
                  "values": { "x": 0.9, "y": 0.1, "z": 0.5, "w": 1 } }, "position": { "x": 0, "y": 0 } },
                { "id": "blend-node", "type": "node-group",
                  "data": { "values": { input("Mode"): mode, input("Space"): space, input("Model"): model } },
                  "position": { "x": 0, "y": 0 }, "group": { "definitionRef": blend, "locked": true } }
            ],
            "edges": [
                { "id": "e0", "source": "uv", "target": "pad", "sourceHandle": "uv",
                  "targetHandle": socket("std-pad-vector", GroupSide::Input, "Vector") },
                { "id": "e1", "source": "pad", "target": "blend-node",
                  "sourceHandle": socket("std-pad-vector", GroupSide::Output, "Padded"),
                  "targetHandle": input("Base") },
                { "id": "e2", "source": "other", "target": "blend-node", "sourceHandle": "value",
                  "targetHandle": input("Blend") },
                { "id": "e3", "source": "blend-node", "target": "out",
                  "sourceHandle": socket("std-blend", GroupSide::Output, "Color"), "targetHandle": "color" }
            ]
        }},
        "settings": { "canvas": { "width": 16, "height": 16, "followPreview": false },
            "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "assets": []
    });
    let mut project = GraphProject::from_json(&root.to_string()).expect("the project loads");
    library::register(&mut project);
    let model_graph = GraphModel::with_ids(project, IdSource::sequential());
    let program = model_graph
        .generate()
        .unwrap_or_else(|e| panic!("mode {mode}: {e}"));
    plan_passes(&program.plan.passes)
        .iter()
        .map(|pass| pass.program.code().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

const PERCEPTUAL: i64 = 0;
const LINEAR: i64 = 1;
const PHOTOSHOP: i64 = 0;
const OKLCH: i64 = 1;
const MULTIPLY: i64 = 3;
const SOFT_LIGHT: i64 = 13;
const SATURATION: i64 = 24;

#[test]
fn normal_has_none_of_the_hue_or_blend_helpers() {
    let code = blend_program(PERCEPTUAL, PHOTOSHOP, 0);
    assert!(!code.contains("group_h_std_blend_set_lum"));
    assert!(!code.contains("group_h_std_blend_set_sat"));
    assert!(!code.contains("group_h_std_blend_clip_color"));
    assert!(!code.contains("sqrt("));
}

#[test]
fn multiply_has_no_helpers_and_no_curve_beyond_the_transfer() {
    let code = blend_program(LINEAR, PHOTOSHOP, MULTIPLY);
    assert!(!code.contains("group_h_std_blend_set_lum"));
    assert!(!code.contains("group_h_std_srgb"));
    assert!(!code.contains("sqrt("));
}

#[test]
fn soft_light_has_its_square_root_and_no_hue_helpers() {
    let code = blend_program(PERCEPTUAL, PHOTOSHOP, SOFT_LIGHT);
    assert!(code.contains("sqrt("));
    assert!(!code.contains("group_h_std_blend_set_lum"));
}

#[test]
fn saturation_uses_set_lum_and_set_sat_and_the_photoshop_model_only() {
    let code = blend_program(PERCEPTUAL, PHOTOSHOP, SATURATION);
    assert!(code.contains("group_h_std_blend_set_lum"));
    assert!(code.contains("group_h_std_blend_set_sat"));
    assert!(!code.contains("oklch"));
}

#[test]
fn the_oklch_model_has_no_photoshop_helpers() {
    let code = blend_program(PERCEPTUAL, OKLCH, SATURATION);
    assert!(code.contains("oklch"));
    assert!(!code.contains("group_h_std_blend_set_lum"));
    assert!(!code.contains("group_h_std_blend_set_sat"));
}
