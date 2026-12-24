//! Variable Blur: a blur whose radius varies per pixel. A pixel whose radius is under `DISC`
//! pixels is blurred in two dimensions, as Gaussian Blur with Separable off blurs it, and a radius
//! under half a pixel copies the canvas. Every other pixel reads the level its radius is in, linearly:
//! the canvas itself serves `DISC` to `REACH`, in two levels split at `REACH / 2`, and each level
//! above serves a copy reduced by `2^k` from `REACH 2^(k-1)` to `REACH 2^k` pixels. Every texel of a
//! level runs a horizontal, then a vertical, one-dimensional pass with its own radius: the largest
//! over the canvas texels it covers, clamped to the level's range. No level blends into another.
//!
//! The 2D blur is what keeps small radii right: a 1D pass blurs its rows at their own radii, so
//! beside a sharp pixel it would blur rows it hasn't blurred across, which shows as streaks. The
//! levels' ranges start above `DISC`, so their texels always blur in both passes.
//!
//! The reduced copies are padded by `MARGIN` texels a side, so the passes of every texel the picture
//! reads are right at its edges: the padding holds what the canvas gives beyond the picture,
//! through the blur's edge mode. The blur takes away the variance the reduction and the upscale
//! add, `(9f^2 - 3) / 4` in the radius squared, as the reduced Gaussian blur does.
//!
//! Radii are kept in one red channel of r16float textures: a radius is a whole number of pixels
//! up to 512, and in half pixels above, which is the precision an 11-bit mantissa gives there.
//! A radius that is NaN counts as 0; one above the largest is clamped to it. An infinite radius
//! changes only its own pixel and doesn't spread.
//!
//! Every size is a frame value, from the canvas' size. The number of levels is fixed when
//! compiling: a radius above the largest level is clamped to it.

use shader_graph::passes::TextureFormat;
use shader_graph::types::WgslType;

use super::kernel::{GAUSSIAN_BLUR_1D, edges, normalised, premultiplied_tap, stored_tap};
use super::reduced::pass;
use crate::builder::{
    Frame, GroupBuilder, Input, Operand, Output, Ref, RenderItem, RenderOptions, RepeatItem,
};
use crate::groups::helpers::{compare, uv};

/// The radius, in pixels, up to which a pixel is blurred in two dimensions.
pub const DISC: f64 = 8.0;
/// The radius, in pixels, that the canvas serves up to; each level above it doubles from it.
pub const REACH: f64 = 32.0;
/// The number of reduction factors: the largest radius is `REACH 2^(LEVELS - 1)` pixels.
pub const LEVELS: u32 = 6;
/// The levels serving radii: the two full-size ones, then one per doubling of the copies.
const SERVING: u32 = LEVELS + 1;
/// The padding of a copy on each side, in its texels: a texel's blur reaches its largest radius,
/// `REACH`, and the copy's texel past it.
pub const MARGIN: f64 = REACH + 1.0;

/// The largest radius in pixels: larger ones are clamped to it.
fn largest() -> f64 {
    REACH * (1u64 << (LEVELS - 1)) as f64
}

/// The two components of a vector, split.
fn axes(g: &GroupBuilder<'_>, vector: Ref) -> (Ref, Ref) {
    let split = g.op("separate-vector", vector);
    (split.out("x"), split.out("y"))
}

fn vec2(g: &GroupBuilder<'_>, x: impl Into<Operand>, y: impl Into<Operand>) -> Ref {
    g.vec(WgslType::Vec2f, (x, y)).first()
}

/// A level's constants: its reduction factor, its margin, its radius range in pixels and the
/// variance the reduction and the upscale add to a texel's radius, in pixels squared.
#[derive(Clone, Copy)]
struct Level {
    factor: f64,
    margin: f64,
    low: f64,
    high: f64,
    variance: f64,
}

/// Level 0 serves `DISC` to `REACH / 2` and level 1 `REACH / 2` to `REACH`, both from the canvas;
/// level `k` above 1 serves `REACH 2^(k-2)` to `REACH 2^(k-1)` from a copy reduced by `2^(k-1)`.
fn level(index: u32) -> Level {
    match index {
        0 => Level {
            factor: 1.0,
            margin: 0.0,
            low: DISC,
            high: REACH / 2.0,
            variance: 0.0,
        },
        1 => Level {
            factor: 1.0,
            margin: 0.0,
            low: REACH / 2.0,
            high: REACH,
            variance: 0.0,
        },
        _ => {
            let factor = (1u64 << (index - 1)) as f64;
            Level {
                factor,
                margin: MARGIN,
                low: REACH * factor / 2.0,
                high: REACH * factor,
                variance: (factor * factor - 1.0) / 12.0 + factor * factor / 6.0,
            }
        }
    }
}

/// The radius map a level's pass reads: the reduction's, which the canvas and copies share by
/// `log2` of their factor.
fn pyramid_index(index: u32) -> usize {
    index.saturating_sub(1) as usize
}

/// The texel a fragment is in, as a vec2 of whole numbers, for a texture of `size`.
fn cell(g: &GroupBuilder<'_>, size: Ref) -> Ref {
    let (x, y) = axes(g, g.op("mul", (uv(g), size)).first());
    vec2(g, g.op("floor", x).first(), g.op("floor", y).first())
}

/// The canvas' radius in pixels: the radius times the canvas' height, with NaN as 0 and the
/// largest radius as its limit, in the red channel.
fn pixel_radius(g: &GroupBuilder<'_>, radius: Ref, canvas_size: Ref) -> Ref {
    let (_, height) = axes(g, canvas_size);
    let pixels = g.op("mul", (radius, height)).first();
    // A NaN is the one value not equal to itself.
    let is_number = compare(g, pixels, pixels, "==");
    let number = g
        .node("switch")
        .input("condition", is_number)
        .input("false", 0.0)
        .input("true", pixels)
        .add()
        .first();
    let clamped = g.op("clamp", (number, 0.0, largest())).first();
    g.vec(WgslType::Vec4f, (clamped, clamped, clamped, 1.0))
        .first()
}

/// A radius map as an r16float texture.
fn radius_target(g: &GroupBuilder<'_>, label: &str, value: Ref, size: Ref) -> Ref {
    g.render_texture(
        vec![RenderItem::new(label, value).format(TextureFormat::R16Float)],
        RenderOptions {
            pixels: Some(size.into()),
            ..Default::default()
        },
    )
    .get(label)
}

/// The radius maps by halving: map `k` holds, in each texel, the largest radius of the
/// `2^k` x `2^k` canvas texels under it, its edges clamped. Index 0 is the canvas' own map.
fn radius_pyramid(g: &GroupBuilder<'_>, base: Ref, canvas_size: Ref) -> Vec<(Ref, Ref)> {
    let (canvas_x, canvas_y) = axes(g, canvas_size);
    let mut maps = vec![(base, canvas_size)];
    for index in 1..LEVELS {
        let (previous, previous_size) = *maps.last().expect("the base map");
        let factor = (1u64 << index) as f64;
        let size = vec2(
            g,
            g.op("ceil", g.op("div", (canvas_x, factor))).first(),
            g.op("ceil", g.op("div", (canvas_y, factor))).first(),
        );
        let (previous_x, previous_y) = axes(g, previous_size);
        let value = {
            let here = cell(g, size);
            let (cell_x, cell_y) = axes(g, here);
            let mut best: Option<Ref> = None;
            for dy in 0..2 {
                for dx in 0..2 {
                    let x = g
                        .op("add", (g.op("mul", (cell_x, 2.0)), dx as f64 + 0.5))
                        .first();
                    let y = g
                        .op("add", (g.op("mul", (cell_y, 2.0)), dy as f64 + 0.5))
                        .first();
                    let at = vec2(
                        g,
                        g.op("div", (x, previous_x)).first(),
                        g.op("div", (y, previous_y)).first(),
                    );
                    let sample = stored_tap(g, previous, at, 0.0);
                    best = Some(match best {
                        None => sample,
                        Some(so_far) => g.op("max", (so_far, sample)).first(),
                    });
                }
            }
            best.expect("a block has four texels")
        };
        maps.push((radius_target(g, "max", value, size), size));
    }
    maps
}

/// The box mean of the canvas's `factor` x `factor` texels from `start`, premultiplied, each read
/// with the blur's edge mode.
fn block_mean(
    g: &GroupBuilder<'_>,
    canvas: Ref,
    canvas_size: Ref,
    start: Ref,
    factor: f64,
    edges: Ref,
) -> Ref {
    let (start_x, start_y) = axes(g, start);
    let (size_x, size_y) = axes(g, canvas_size);
    let total = g.repeat(
        factor,
        vec![RepeatItem::new(
            "sum",
            WgslType::Vec4f,
            g.constant(WgslType::Vec4f, 0.0),
        )],
        |rows| {
            let row = g.repeat(
                factor,
                vec![RepeatItem::new("sum", WgslType::Vec4f, rows.state("sum"))],
                |cols| {
                    let dx = g.op("to-float", cols.iteration()).first();
                    let dy = g.op("to-float", rows.iteration()).first();
                    let texel_x = g.op("add", (start_x, dx)).first();
                    let texel_y = g.op("add", (start_y, dy)).first();
                    let at = vec2(
                        g,
                        g.op("div", (g.op("add", (texel_x, 0.5)), size_x)).first(),
                        g.op("div", (g.op("add", (texel_y, 0.5)), size_y)).first(),
                    );
                    let tap = stored_tap(g, canvas, at, edges);
                    cols.set("sum", g.op("add", (cols.state("sum"), tap)));
                },
            );
            rows.set("sum", row.get("sum"));
        },
    );
    g.op("div", (total.get("sum"), factor * factor)).first()
}

/// The radius a texel of a level blurs with, from the pyramid's map `map` of size `map_size`:
/// the fragment's texel in a texture of `size`, its block's largest radius, clamped to the
/// level's range, less the variance, over the factor. Evaluated where the pass that uses it runs.
fn texel_radius(g: &GroupBuilder<'_>, map: Ref, map_size: Ref, size: Ref, level: Level) -> Ref {
    let (map_x, map_y) = axes(g, map_size);
    let (cell_x, cell_y) = axes(g, cell(g, size));
    let at = vec2(
        g,
        g.op(
            "div",
            (
                g.op("add", (g.op("sub", (cell_x, level.margin)), 0.5)),
                map_x,
            ),
        )
        .first(),
        g.op(
            "div",
            (
                g.op("add", (g.op("sub", (cell_y, level.margin)), 0.5)),
                map_y,
            ),
        )
        .first(),
    );
    let largest_radius = g
        .op("separate-vector", stored_tap(g, map, at, 0.0))
        .out("x");
    let s = g
        .op(
            "div",
            (g.op("clamp", (largest_radius, level.low, level.high)), 3.0),
        )
        .first();
    let sc = g
        .op(
            "sqrt",
            g.op(
                "max",
                (g.op("sub", (g.op("mul", (s, s)), level.variance)), 0.0),
            ),
        )
        .first();
    g.op("div", (g.op("mul", (sc, 3.0)), level.factor)).first()
}

/// One level: its texture, premultiplied and blurred, and its size. The first two levels blur the
/// canvas, with its edge mode; the others blur their padded copy, which the padding makes clamp.
fn build_level(
    g: &GroupBuilder<'_>,
    index: u32,
    canvas: Ref,
    canvas_size: Ref,
    pyramid: &[(Ref, Ref)],
    edges: Ref,
) -> (Ref, Ref) {
    let lvl = level(index);
    let (canvas_x, canvas_y) = axes(g, canvas_size);
    let (size, source, edge): (Ref, Ref, Operand) = if index < 2 {
        (canvas_size, canvas, edges.into())
    } else {
        let copy_size = g.frame(
            Frame::new("Copy").note(
                "The copy's size: the picture's size over the factor, plus the margin on each side.",
            ),
            || {
                vec2(
                    g,
                    g.op("add", (g.op("ceil", g.op("div", (canvas_x, lvl.factor))), 2.0 * MARGIN))
                        .first(),
                    g.op("add", (g.op("ceil", g.op("div", (canvas_y, lvl.factor))), 2.0 * MARGIN))
                        .first(),
                )
            },
        );
        let copy = g
            .render_texture(
                vec![RenderItem::new("copy", {
                    let (cell_x, cell_y) = axes(g, cell(g, copy_size));
                    let start = vec2(
                        g,
                        g.op("mul", (g.op("sub", (cell_x, MARGIN)), lvl.factor))
                            .first(),
                        g.op("mul", (g.op("sub", (cell_y, MARGIN)), lvl.factor))
                            .first(),
                    );
                    block_mean(g, canvas, canvas_size, start, lvl.factor, edges)
                })],
                RenderOptions {
                    pixels: Some(copy_size.into()),
                    ..Default::default()
                },
            )
            .get("copy");
        (copy_size, copy, 0.0.into())
    };
    let (size_x, size_y) = axes(g, size);
    let (map, map_size) = pyramid[pyramid_index(index)];
    let horizontal = pass(
        g,
        GAUSSIAN_BLUR_1D,
        source,
        vec2(g, g.op("div", (1.0, size_x)).first(), 0.0),
        texel_radius(g, map, map_size, size, lvl),
        size,
        edge,
    );
    let vertical = pass(
        g,
        GAUSSIAN_BLUR_1D,
        horizontal,
        vec2(g, 0.0, g.op("div", (1.0, size_y)).first()),
        texel_radius(g, map, map_size, size, lvl),
        size,
        edge,
    );
    (vertical, size)
}

/// Gaussian Blur's weight `index` taps away along one axis, as its Separable off weights them:
/// `exp(index^2 / falloff)` less the weight one tap past the radius, never below 0.
fn axis_weight(g: &GroupBuilder<'_>, index: Ref, falloff: Ref, edge: Ref) -> Ref {
    let squared = g.op("mul", (index, index)).first();
    let weight = g.op("exp", g.op("div", (squared, falloff)).first()).first();
    g.op("max", (g.op("sub", (weight, edge)), 0.0)).first()
}

/// The premultiplied colour of the canvas around `uv` for a pixel's radius `own`, in pixels, as
/// Gaussian Blur with Separable off blurs it: sigma `radius / 3`, taps the square of `ceil(radius)`
/// each way, each axis weighted by `axis_weight`. Runs only while `active` is 1: the loops are
/// empty otherwise, so the other pixels pay nothing, and a pixel's loops span its own radius.
fn disc_blur(
    g: &GroupBuilder<'_>,
    canvas: Ref,
    canvas_size: Ref,
    uv: Ref,
    own: Ref,
    active: Ref,
    edges: Operand,
) -> Ref {
    let (size_x, size_y) = axes(g, canvas_size);
    // A radius under half a pixel is the centre tap alone; the floor keeps the falloff finite.
    let radius = g.op("max", (own, 0.5)).first();
    let reach = g.op("ceil", radius).first();
    let side = g.op("add", (g.op("mul", (reach, 2.0)), 1.0)).first();
    let sigma = g.op("max", (g.op("div", (radius, 3.0)), 0.0001)).first();
    // -2 sigma^2, and the weight one tap past the radius, as Gaussian Blur has them.
    let falloff = g
        .op("negate", g.op("mul", (g.op("mul", (sigma, sigma)), 2.0)))
        .first();
    let past = g.op("add", (radius, 1.0)).first();
    let edge = g
        .op("exp", g.op("div", (g.op("mul", (past, past)), falloff)))
        .first();
    let count = g.op("mul", (active, side)).first();
    let totals = g.repeat(
        count,
        vec![
            RepeatItem::new("sum", WgslType::Vec4f, g.constant(WgslType::Vec4f, 0.0)),
            RepeatItem::new("total", WgslType::F32, 0.0),
        ],
        |rows| {
            let dy = g
                .op("sub", (g.op("to-float", rows.iteration()), reach))
                .first();
            let y_weight = axis_weight(g, dy, falloff, edge);
            let row = g.repeat(
                count,
                vec![
                    RepeatItem::new("sum", WgslType::Vec4f, rows.state("sum")),
                    RepeatItem::new("total", WgslType::F32, rows.state("total")),
                ],
                |cols| {
                    let dx = g
                        .op("sub", (g.op("to-float", cols.iteration()), reach))
                        .first();
                    let x_weight = axis_weight(g, dx, falloff, edge);
                    let weight = g.op("mul", (x_weight, y_weight)).first();
                    let offset = vec2(
                        g,
                        g.op("div", (dx, size_x)).first(),
                        g.op("div", (dy, size_y)).first(),
                    );
                    let at = g.op("add", (uv, offset)).first();
                    let tap = g.op("mul", (stored_tap(g, canvas, at, edges), weight));
                    cols.set("sum", g.op("add", (cols.state("sum"), tap)));
                    cols.set("total", g.op("add", (cols.state("total"), weight)));
                },
            );
            rows.set("sum", row.get("sum"));
            rows.set("total", row.get("total"));
        },
    );
    let total = g.op("max", (totals.get("total"), 1e-30)).first();
    g.op("div", (totals.get("sum"), total)).first()
}

pub(super) fn variable_body(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let radius = g.input(
        "radius",
        Input::new(WgslType::F32)
            .label("Radius")
            .default(0.01)
            .min(0.0),
    );
    let edge_mode = edges(g);
    let edge_value = edge_mode.value();
    let canvas = g
        .render_texture(
            vec![RenderItem::new(
                "plain",
                premultiplied_tap(g, texture, uv(g), 0.0),
            )],
            RenderOptions::default(),
        )
        .get("plain");
    let canvas_size = g
        .node("texture-size")
        .input("texture", canvas)
        .input("level", 0.0)
        .add()
        .out("size");
    // The radius is a fraction of the canvas' height, as in Gaussian Blur, drawn per pixel.
    let base = g.frame(
        Frame::new("Radius").note(
            "The radius is a fraction of the canvas' height, as in Gaussian Blur, and may differ in each pixel: up to 1,024 pixels count, and a larger one is clamped to that.\nFor one small radius everywhere, Gaussian Blur is faster.",
        ),
        || {
            g.render_texture(
                vec![
                    RenderItem::new("radius", pixel_radius(g, radius, canvas_size))
                        .format(TextureFormat::R16Float),
                ],
                RenderOptions::default(),
            )
            .get("radius")
        },
    );
    let pyramid = radius_pyramid(g, base, canvas_size);
    let levels: Vec<(Ref, Ref)> = (0..SERVING)
        .map(|index| build_level(g, index, canvas, canvas_size, &pyramid, edge_value))
        .collect();
    let color = g.frame(
        Frame::new("Upscale").note(
            "A picture pixel reads the level its own radius is in, linearly. Each level's weight is 1 inside its range and 0 outside it. A radius from DISC to REACH reads the canvas' levels, and one under DISC is blurred in two dimensions, or copied under half a pixel.",
        ),
        || {
            let own_radius = g
                .op(
                    "separate-vector",
                    stored_tap(g, base, uv(g), 0.0),
                )
                .out("x");
            let (canvas_x, canvas_y) = axes(g, canvas_size);
            let pixel = g
                .op("mul", (uv(g), g.vec(WgslType::Vec2f, (canvas_x, canvas_y)).first()))
                .first();
            let (pixel_x, pixel_y) = axes(g, pixel);
            let is_copy = g
                .op("sub", (1.0, g.op("step", (0.5, own_radius)).first()))
                .first();
            let is_disc = g
                .op(
                    "mul",
                    (
                        g.op("step", (0.5, own_radius)).first(),
                        g.op("sub", (1.0, g.op("step", (DISC, own_radius)).first())).first(),
                    ),
                )
                .first();
            let copied = g
                .op("mul", (stored_tap(g, canvas, uv(g), 0.0), is_copy))
                .first();
            let disc = g.frame(
                Frame::new("Disc").note(
                    "The canvas over the square of the pixel's radius, weighted as Gaussian Blur with Separable off weights it, for a radius from half a pixel to DISC.",
                ),
                || disc_blur(g, canvas, canvas_size, uv(g), own_radius, is_disc, edge_value.into()),
            );
            let disc = g.op("mul", (disc, is_disc)).first();
            let mut sum = g.op("add", (copied, disc)).first();
            for (index, (texture, size)) in levels.iter().enumerate() {
                let lvl = level(index as u32);
                let (size_x, size_y) = axes(g, *size);
                // The pixel's place in the level: (pixel / factor + margin) texels, at its centre.
                let place = |coordinate: Ref, length: Ref| {
                    g.op(
                        "div",
                        (
                            g.op("add", (g.op("div", (coordinate, lvl.factor)), lvl.margin)),
                            length,
                        ),
                    )
                    .first()
                };
                let at = vec2(g, place(pixel_x, size_x), place(pixel_y, size_y));
                let sample = stored_tap(g, *texture, at, 0.0);
                let rising = g.op("step", (lvl.low, own_radius)).first();
                let weight = if index == SERVING as usize - 1 {
                    rising
                } else {
                    g.op(
                        "mul",
                        (
                            rising,
                            g.op("sub", (1.0, g.op("step", (lvl.high, own_radius)).first()))
                                .first(),
                        ),
                    )
                    .first()
                };
                sum = g.op("add", (sum, g.op("mul", (sample, weight)))).first();
            }
            normalised(g, sum, g.constant(WgslType::F32, 1.0).first())
        },
    );
    g.output(
        "texture",
        color,
        Output::new(WgslType::Texture).label("Texture"),
    );
}
