//! The reduced Gaussian blur, `quality` `auto`: a radius over `REACH` pixels blurs a copy of
//! the picture reduced by a factor `f` per axis, then scales the blurred copy back up.
//!
//! The input is first drawn at the canvas' size, premultiplied, so that every size and the
//! radius in pixels come from that texture and not from the pass or the input. `f` is the
//! smallest power of two that leaves the radius at most `REACH` texels, so the blur is exact up
//! to that many pixels and the reduced radius stays in `REACH / 2 .. REACH`. The reduction takes
//! each reduced texel's `f` x `f` canvas texels as their mean, each read with the blur's edge
//! mode, over a copy padded by the reduced radius's reach plus one texel a side: the padding
//! holds what the canvas gives beyond the picture, so the two one-dimensional passes on the copy
//! are right everywhere the picture is. The blur takes away the variance the reduction and the
//! upscale add, `(9f^2 - 3) / 4` in the radius squared, from the radius squared. Both passes are
//! paired and premultiplied; the upscale is the copy's linear sample, clamped, divided by its
//! alpha.
//!
//! Every size is a frame value: a reduced copy is a render texture of the size its frame gives.

use shader_graph::types::WgslType;

use super::BlurInputs;
use super::kernel::{normalised, premultiplied_tap, stored_tap};
use crate::builder::{Frame, GroupBuilder, Operand, Ref, RenderItem, RenderOptions, RepeatItem};
use crate::groups::helpers::uv;

/// The most texels a reduced radius reaches: the radius a blur keeps exact up to, in pixels.
pub const REACH: f64 = 64.0;

/// One axis of a reduction, all of them frame values.
#[derive(Clone, Copy)]
struct Axis {
    /// The reduction factor: source texels per reduced texel.
    factor: Ref,
    /// The reduced radius, in reduced texels.
    radius: Ref,
    /// The copy's margin past the picture on each side, in reduced texels.
    margin: Ref,
    /// The copy's length in reduced texels, margins included.
    length: Ref,
    /// The source's length in texels.
    source: Ref,
}

/// The axis of a blur whose radius is `radius` pixels over a source `source` texels long.
fn axis(g: &GroupBuilder<'_>, radius: Ref, source: Ref) -> Axis {
    let ratio = g.op("div", (g.op("max", (radius, 1e-30)), REACH)).first();
    // The base-two logarithm of the ratio, less a hair so that an exact power of two stays
    // put; the power of two is rounded, so that a factor is exactly whole.
    let log2 = g
        .op("div", (g.op("log", ratio), std::f64::consts::LN_2))
        .first();
    let steps = g
        .op("max", (g.op("ceil", g.op("sub", (log2, 1e-5))), 0.0))
        .first();
    let factor = g.op("round", g.op("pow", (2.0, steps))).first();
    // The variance the reduction and the upscale add, (3f^2 - 1) / 12 source texels squared,
    // is nine times that in the radius squared: (9f^2 - 3) / 4 comes off it, none for a
    // factor of one.
    let nine_squared = g.op("mul", (g.op("mul", (factor, factor)), 9.0)).first();
    let spread = g.op("div", (g.op("sub", (nine_squared, 3.0)), 4.0)).first();
    let correction = g.op("mul", (g.op("step", (2.0, factor)), spread)).first();
    let squared = g
        .op(
            "max",
            (
                g.op("sub", (g.op("mul", (radius, radius)), correction)),
                0.0,
            ),
        )
        .first();
    let reduced = g.op("div", (g.op("sqrt", squared), factor)).first();
    let margin = g.op("add", (g.op("ceil", reduced), 1.0)).first();
    let length = g
        .op(
            "add",
            (
                g.op("ceil", g.op("div", (source, factor))),
                g.op("mul", (margin, 2.0)),
            ),
        )
        .first();
    Axis {
        factor,
        radius: reduced,
        margin,
        length,
        source,
    }
}

/// The mean of the source texels under the reduced texel the fragment is, premultiplied, read
/// with the blur's edges. Runs in the reduction's pass, whose uv is the copy's.
fn box_mean(g: &GroupBuilder<'_>, canvas: Ref, edges: Ref, x: Axis, y: Axis) -> Ref {
    let here = g.op("separate-vector", uv(g));
    // The reduced texel's index on each axis, from its uv: its centre is at (index + 0.5) texels.
    let cell_x = g
        .op("floor", g.op("mul", (here.out("x"), x.length)))
        .first();
    let cell_y = g
        .op("floor", g.op("mul", (here.out("y"), y.length)))
        .first();
    let start_x = g
        .op("mul", (g.op("sub", (cell_x, x.margin)), x.factor))
        .first();
    let start_y = g
        .op("mul", (g.op("sub", (cell_y, y.margin)), y.factor))
        .first();
    let area = g.op("mul", (x.factor, y.factor)).first();
    let total = g.repeat(
        y.factor,
        vec![RepeatItem::new(
            "sum",
            WgslType::Vec4f,
            g.constant(WgslType::Vec4f, 0.0),
        )],
        |rows| {
            let row = g.repeat(
                x.factor,
                vec![RepeatItem::new("sum", WgslType::Vec4f, rows.state("sum"))],
                |cols| {
                    let dx = g.op("to-float", cols.iteration()).first();
                    let dy = g.op("to-float", rows.iteration()).first();
                    let texel_x = g.op("add", (start_x, dx)).first();
                    let texel_y = g.op("add", (start_y, dy)).first();
                    let centre_x = g.op("div", (g.op("add", (texel_x, 0.5)), x.source)).first();
                    let centre_y = g.op("div", (g.op("add", (texel_y, 0.5)), y.source)).first();
                    let at = g.vec(WgslType::Vec2f, (centre_x, centre_y)).first();
                    let tap = stored_tap(g, canvas, at, edges);
                    cols.set("sum", g.op("add", (cols.state("sum"), tap)));
                },
            );
            rows.set("sum", row.get("sum"));
        },
    );
    g.op("div", (total.get("sum"), area)).first()
}

/// One of the two one-dimensional passes: the blur `along` along `direction`, paired and
/// premultiplied, over the copy of `size` texels in `pixels`.
pub(super) fn pass(
    g: &GroupBuilder<'_>,
    along: &str,
    input: Ref,
    direction: Ref,
    radius: Ref,
    pixels: Ref,
    edges: impl Into<Operand>,
) -> Ref {
    g.render_texture(
        vec![RenderItem::new(
            "color",
            g.call(along)
                .input("texture", input)
                .input("direction", direction)
                .input("radius", radius)
                .input("edges", edges)
                .input("premultiplied", 1.0)
                .input("paired", 1.0)
                .add()
                .out("color"),
        )],
        RenderOptions {
            pixels: Some(pixels.into()),
            ..Default::default()
        },
    )
    .get("color")
}

/// The direction of one copy texel along `axis` (`"x"` or `"y"`), from the copy's length on it.
fn texel_step(g: &GroupBuilder<'_>, length: Ref, axis: &str) -> Ref {
    let texel = g.op("div", (1.0, length)).first();
    if axis == "x" {
        g.vec(WgslType::Vec2f, (texel, 0.0)).first()
    } else {
        g.vec(WgslType::Vec2f, (0.0, texel)).first()
    }
}

/// The blur of `inputs`' texture along `along` with the reduced copy, as a colour.
pub(super) fn reduced_blur(g: &GroupBuilder<'_>, along: &str, inputs: &BlurInputs) -> Ref {
    // The input at canvas size, premultiplied: every size below is the canvas', not the input's
    // or the pass's.
    let canvas = g
        .render_texture(
            vec![RenderItem::new(
                "plain",
                premultiplied_tap(
                    g,
                    inputs.texture,
                    uv(g),
                    g.constant(WgslType::F32, 0.0).first(),
                ),
            )],
            RenderOptions::default(),
        )
        .get("plain");
    let (x, y, length_pixels) = g.frame(
        Frame::new("Reduction").note(
            "Auto blurs a copy of the picture reduced to at most 64 pixels of radius: the factor of each axis, its reduced radius and margin, and the copy's size in texels.\nChoose Auto for a large radius on a large canvas, where Exact is slow: it costs more passes at a small radius.",
        ),
        || {
            let source = g
                .node("texture-size")
                .input("texture", canvas)
                .input("level", 0.0)
                .add()
                .out("size");
            let source = g.op("separate-vector", source);
            // The radius is a fraction of the canvas' height, as in the blur's other paths.
            let scaled = g.op("mul", (inputs.radius, g.constant(WgslType::Vec2f, 1.0)));
            let pixels = g
                .op("mul", (scaled, source.out("y")))
                .first();
            let split = g.op("separate-vector", pixels);
            let x = axis(g, split.out("x"), source.out("x"));
            let y = axis(g, split.out("y"), source.out("y"));
            let length = g
                .vec(
                    WgslType::Vec2u,
                    (g.op("to-uint", x.length), g.op("to-uint", y.length)),
                )
                .first();
            (x, y, length)
        },
    );
    let copy = RenderOptions {
        pixels: Some(length_pixels.into()),
        ..Default::default()
    };
    let reduced = g
        .render_texture(
            vec![RenderItem::new(
                "reduced",
                box_mean(g, canvas, inputs.edges, x, y),
            )],
            copy,
        )
        .get("reduced");
    let horizontal = pass(
        g,
        along,
        reduced,
        texel_step(g, x.length, "x"),
        x.radius,
        length_pixels,
        0.0,
    );
    let vertical = pass(
        g,
        along,
        horizontal,
        texel_step(g, y.length, "y"),
        y.radius,
        length_pixels,
        0.0,
    );
    g.frame(
        Frame::new("Upscale").note(
            "A picture pixel's place in the copy, its linear sample, and its colour from that sample's alpha.",
        ),
        || {
            let here = g.op("separate-vector", uv(g));
            // The copy's texel centres sit at (index + 0.5) texels; a picture pixel at uv maps to
            // (uv * source / factor + margin) texels.
            let place = |axis: &Axis, coordinate: Ref| {
                let texels = g
                    .op("div", (g.op("mul", (coordinate, axis.source)), axis.factor))
                    .first();
                g.op("div", (g.op("add", (texels, axis.margin)), axis.length)).first()
            };
            let at = g
                .vec(
                    WgslType::Vec2f,
                    (place(&x, here.out("x")), place(&y, here.out("y"))),
                )
                .first();
            // The copy's edges are clamped: the upscale lies within the copy.
            let sample = stored_tap(g, vertical, at, g.constant(WgslType::F32, 0.0).first());
            normalised(g, sample, g.constant(WgslType::F32, 1.0).first())
        },
    )
}
