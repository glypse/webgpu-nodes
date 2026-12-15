//! Building blocks for motion estimation. Flow textures hold a motion vector
//! in rg, in UV units with y up: what is at uv now was at uv - v before.

mod flow;
mod optical_flow;

use shader_graph::types::WgslType;

use crate::builder::{GroupBuilder, GroupSpec, Operand, Ref};

/// Sample Texture's Clamp extension.
const CLAMP: i32 = 0;

/// `node` of `a` and `b`, the first of its outputs.
fn op2(g: &GroupBuilder<'_>, node: &str, a: impl Into<Operand>, b: impl Into<Operand>) -> Ref {
    g.op(node, (a, b)).first()
}

/// `node` of `a`, the first of its outputs.
fn op1(g: &GroupBuilder<'_>, node: &str, a: impl Into<Operand>) -> Ref {
    g.op(node, a).first()
}

/// `node` of `a`, `b` and `c`, the first of its outputs.
fn op3(
    g: &GroupBuilder<'_>,
    node: &str,
    a: impl Into<Operand>,
    b: impl Into<Operand>,
    c: impl Into<Operand>,
) -> Ref {
    g.op(node, (a, b, c)).first()
}

/// A `ty` vector (or scalar) made of `components`.
fn vec_of(g: &GroupBuilder<'_>, ty: WgslType, components: impl crate::builder::Operands) -> Ref {
    g.vec(ty, components).first()
}

/// The colour of `texture` at `at`, clamped to its edges, at mip `level`.
fn sample_clamped(
    g: &GroupBuilder<'_>,
    texture: Ref,
    at: impl Into<Operand>,
    level: impl Into<Operand>,
) -> Ref {
    g.op("sample-texture", (texture, at, 0, CLAMP, level))
        .out("color")
}

pub fn all() -> Vec<GroupSpec> {
    let mut groups = flow::all();
    groups.extend(optical_flow::all());
    groups
}
