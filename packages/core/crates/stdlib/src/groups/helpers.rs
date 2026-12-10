//! Builders several families share: comparisons, boolean logic, single-socket
//! group calls and vec3 interfaces.

use shader_graph::types::WgslType;

use shader_graph::nodes::extensions;

use crate::builder::{EnumRef, GroupBuilder, Input, Operand, Output, Ref, Variant};
use crate::groups::vector::COMPONENT_SUM;

/// `a` compared to `b` by `op` (a compare node's setting), as a bool.
pub fn compare(
    g: &GroupBuilder<'_>,
    a: impl Into<Operand>,
    b: impl Into<Operand>,
    op: &str,
) -> Ref {
    g.node("compare")
        .args((a, b))
        .setting("op", op)
        .add()
        .first()
}

/// `a` and `b` joined by a boolean operator (a boolean math node's setting).
pub fn boolean(
    g: &GroupBuilder<'_>,
    a: impl Into<Operand>,
    b: impl Into<Operand>,
    op: &str,
) -> Ref {
    g.node("boolean-math")
        .args((a, b))
        .setting("op", op)
        .add()
        .first()
}

/// The output `output` of the group `target`, fed `value` on its input `input`.
pub fn call_one(
    g: &GroupBuilder<'_>,
    target: &str,
    input: &str,
    value: impl Into<Operand>,
    output: &str,
) -> Ref {
    g.call(target).input(input, value).add().out(output)
}

pub fn vec3_in(g: &GroupBuilder<'_>, key: &str, label: &str) -> Ref {
    g.input(key, Input::new(WgslType::Vec3f).label(label))
}

pub fn vec3_out(g: &GroupBuilder<'_>, key: &str, source: impl Into<Operand>, label: &str) {
    g.output(key, source, Output::new(WgslType::Vec3f).label(label));
}

/// A float input in `0..=1`.
pub fn unit(input: Input) -> Input {
    input.min(0.0).max(1.0)
}

/// The canvas' size in pixels, as a vec2f.
pub fn resolution(g: &GroupBuilder<'_>) -> Ref {
    g.node("resolution").add().first()
}

/// The texture coordinates of the fragment, as a vec2f.
pub fn uv(g: &GroupBuilder<'_>) -> Ref {
    g.node("uv").add().first()
}

/// The sum of a vector's components, as a float.
pub fn component_sum(g: &GroupBuilder<'_>, vector: impl Into<Operand>) -> Ref {
    g.call(COMPONENT_SUM)
        .input("vector", vector)
        .add()
        .out("sum")
}

/// `x` clamped to `lo..=hi`.
pub fn clamp_range(g: &GroupBuilder<'_>, x: impl Into<Operand>, lo: f64, hi: f64) -> Ref {
    g.op("clamp", (x, lo, hi)).first()
}

/// The Edges input of a texture read: what a sample outside the texture takes, clamped by default.
pub fn edge_mode(g: &GroupBuilder<'_>) -> EnumRef {
    g.enum_input(
        "edges",
        Input::enumeration(
            extensions()
                .into_iter()
                .map(|mode| Variant::new(mode.value, mode.label)),
            0,
        )
        .label("Edges"),
    )
}
