//! Developer-tool nodes: some whose shader fails on purpose, to exercise the
//! error reporting, and one that runs as a compute pass, to exercise that path.
//! They are registered always but listed only with developer tools.

use crate::types::{
    FLOAT_TYPES, NodeCategory, NodeData, NodeInputDef, NodeOutputDef, NodeSetting, WgslType,
};

use super::builders::*;

type D = crate::types::NodeDescriptor;

pub const ARRAY_RAMP: &str = "test-array-ramp";
pub const ARRAY_SUM: &str = "test-array-sum";
pub const COMPUTE_INVERT: &str = "test-compute-invert";
/// The texture socket Compute Invert reads and gives: its output is drawn by a compute pass.
pub const COMPUTE_INVERT_TEXTURE: &str = "texture";

/// The lengths the array test nodes offer; the first is the default.
const ARRAY_LENGTHS: [(&str, &str); 3] = [("8", "8"), ("64", "64"), ("512", "512")];

fn length_setting() -> NodeSetting {
    NodeSetting::new("length", "Length", &ARRAY_LENGTHS)
}

/// The length the node's setting picks, which fixes its array type.
fn array_length(data: &NodeData) -> u32 {
    let setting = length_setting();
    setting.value(data).parse().unwrap_or(8)
}

/// Produces an array of the chosen length. It has no CPU or shader behaviour.
pub fn array_ramp_descriptor(data: &NodeData) -> D {
    let length = array_length(data);
    D::new(ARRAY_RAMP, "⚠ Test: Array Ramp", NodeCategory::Misc)
        .dev()
        .settings(vec![length_setting()])
        .outputs(vec![NodeOutputDef::new(
            "array",
            "array",
            WgslType::Array(length),
        )])
        .static_outputs()
}

/// Sums an array of the chosen length. It has no shader behaviour, so a shader
/// reading its result is refused by codegen.
pub fn array_sum_descriptor(data: &NodeData) -> D {
    let length = array_length(data);
    D::new(ARRAY_SUM, "⚠ Test: Array Sum", NodeCategory::Misc)
        .dev()
        .settings(vec![length_setting()])
        .inputs(vec![NodeInputDef::new(
            "array",
            "array",
            &[WgslType::Array(length)],
        )])
        .outputs(vec![NodeOutputDef::new("sum", "sum", WgslType::F32)])
        .static_outputs()
}

/// Inverts its texture in a compute pass (see `ComputeTarget`), the compute path's test node.
pub fn compute_invert_descriptor() -> D {
    D::new(COMPUTE_INVERT, "⚠ Test: Compute Invert", NodeCategory::Misc)
        .dev()
        .inputs(vec![NodeInputDef::new(
            COMPUTE_INVERT_TEXTURE,
            "texture",
            &[WgslType::Texture],
        )])
        .outputs(vec![NodeOutputDef::new(
            COMPUTE_INVERT_TEXTURE,
            "texture",
            WgslType::Texture,
        )])
        .static_outputs()
}

pub(super) fn dev_nodes() -> Vec<D> {
    let invalid = D::new("test-invalid-wgsl", "⚠ Test: Bad WGSL", NodeCategory::Misc)
        .dev()
        .outputs(vec![NodeOutputDef::new("result", "result", WgslType::F32)])
        .wgsl(|ctx| vec![format!("let {} = this_is_not_valid_wgsl;", ctx.var_name)]);
    let runtime_error = D::new(
        "test-runtime-error",
        "⚠ Test: Runtime Error",
        NodeCategory::Misc,
    )
    .dev()
    .inputs(vec![NodeInputDef::new("e", "e", FLOAT_TYPES)])
    .outputs(vec![NodeOutputDef::new("result", "result", WgslType::F32)])
    .defaults(float_values([("e", 0.0)]))
    .wgsl(|ctx| {
        let e = ctx.promote_input("e");
        vec![format!("let {} = {e} / f32(0.0);", ctx.var_name)]
    });
    vec![
        invalid,
        runtime_error,
        array_ramp_descriptor(&NodeData::default()),
        array_sum_descriptor(&NodeData::default()),
        compute_invert_descriptor(),
    ]
}

#[cfg(test)]
mod tests {
    use crate::testing::{TestGraph, validate_wgsl};
    use crate::types::WgslType;

    /// The program of a graph whose output takes `node`'s result.
    fn program_using(node_type: &str) -> String {
        let mut g = TestGraph::new();
        let node = g.add(node_type);
        let to_color = g.add("declare");
        g.force_type(&to_color, WgslType::Vec4f);
        g.link((&node, "result"), (&to_color, "x"));
        let out = g.output();
        g.link((&to_color, "value"), (&out, "color"));
        g.program().program.code
    }

    #[test]
    fn the_invalid_node_makes_a_shader_naga_rejects() {
        let code = program_using("test-invalid-wgsl");
        assert!(code.contains("this_is_not_valid_wgsl"));
        assert!(std::panic::catch_unwind(|| validate_wgsl(&code)).is_err());
    }

    #[test]
    fn the_runtime_error_node_makes_a_valid_shader_that_divides_by_zero() {
        let code = program_using("test-runtime-error");
        assert!(code.contains("/ f32(0.0)"));
        validate_wgsl(&code);
    }
}
