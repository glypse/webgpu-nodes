//! The Box Blur in two steps. A box is a plain mean, so it splits without loss: a first pass
//! stores, for every pixel, the mean of the `run` pixels from it along the axis, and the second
//! takes `m` of those runs, `run` pixels apart, and reads the pixels left at the two ends of the
//! box (and the two it covers only in part) from the picture itself. A box of `2r + 1` pixels
//! costs about `run + m + run` reads instead of `2r + 1`, `run` near the square root of it.
//!
//! The runs start where the box does less the pixels left over, which are shared between its two
//! ends. A run is stored at the pixel it starts at, in a copy that is `run` pixels longer than the
//! picture, at its start: a run that starts left of the picture, and reaches into it, is there,
//! made with the edge mode. A run that starts further out is the edge mode's again: clamped, it
//! is the copy's first texel (the picture's first pixel all `run` times), or its last one at the
//! right; repeated, mirrored (the run read the other way round, which starts elsewhere) or
//! transparent, it is worked out from where it starts.
//!
//! Every size is a frame value, and the passes the radius doesn't need cost little: with a
//! `run` of 1 the copy is one texel and the second pass reads the picture only, as before.

use shader_graph::types::{InputValue, WgslType};

use super::kernel::{Profile, Weights, edges, normalised, premultiplied_tap, stored_tap};
use crate::builder::{
    EnumRef, Frame, GroupBuilder, Input, Output, Ref, RenderItem, RenderOptions, RepeatItem,
    Variant,
};
use crate::groups::helpers::{component_sum, resolution, uv};

pub const BOX_RUNS: &str = "std-box-runs";
const BOX_BLUR_1D: &str = super::kernel::BOX_BLUR_1D;

/// The radius in pixels from which runs, over reading the picture's pixels one by one (each
/// premultiplied), save more than the copy's pass costs.
pub const START_SINGLE: f64 = 16.0;
/// The same for a pass that reads two pixels with one sample (measured at 1080p).
pub const START_PAIRED: f64 = 48.0;
/// The most iterations of a repeat zone: no run is longer, and no box has more runs.
const MOST: f64 = 1000.0;

fn f(g: &GroupBuilder<'_>, op: &str, operands: impl crate::builder::Operands) -> Ref {
    g.op(op, operands).first()
}

fn zero_rgba(g: &GroupBuilder<'_>) -> Ref {
    g.constant(WgslType::Vec4f, 0.0).first()
}

/// 1 for the edge modes a linear sample is right at the border for (a sample between a texel
/// outside and one inside takes the edge mode's value for the one outside), 0 for transparent.
pub(super) fn pairing_of(g: &GroupBuilder<'_>, edge_mode: &EnumRef) -> Ref {
    let one = g.constant(WgslType::F32, 1.0).first();
    let zero = g.constant(WgslType::F32, 0.0).first();
    g.match_on(edge_mode)
        .case(0, one)
        .case(1, one)
        .case(2, one)
        .case(3, zero)
        .add()
        .first()
}

/// The first pass: for each texel of the copy, the mean of the `run` pixels of the picture
/// from the pixel it stands for, along the axis `direction` gives, premultiplied. The copy is
/// `run` texels longer than the picture, so its size says where its texels start.
pub fn build_runs(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let direction = g.input(
        "direction",
        Input::new(WgslType::Vec2f)
            .label("Direction")
            .default(InputValue::vector(&[0.0, 0.0])),
    );
    let run = g.input(
        "run",
        Input::new(WgslType::F32).label("Run").default(1.0).min(1.0),
    );
    let edge_mode = edges(g);
    let edges = edge_mode.value();
    let paired = g.enum_input("paired", Input::toggle(false).label("Paired"));
    let (axis, source, step) = g.frame(
        Frame::new("Runs").note(
            "The axis, the picture's size, and a pixel's step along the axis in UV.\nThe copy is one run longer than the picture along it.",
        ),
        || {
            let size = resolution(g);
            let axis = f(g, "abs", f(g, "sign", direction));
            let source = f(
                g,
                "max",
                (f(g, "sub", (size, f(g, "mul", (axis, run)))), 1.0),
            );
            let step = f(g, "div", (axis, source));
            (axis, source, step)
        },
    );
    let size = resolution(g);
    // The first pixel of the run: the texel's own, run pixels back.
    let first = f(
        g,
        "div",
        (
            f(
                g,
                "sub",
                (f(g, "mul", (uv(g), size)), f(g, "mul", (axis, run))),
            ),
            source,
        ),
    );
    let at = |i: Ref| f(g, "add", (first, f(g, "mul", (step, i))));
    let plain = g
        .repeat(
            run,
            vec![RepeatItem::new("sum", WgslType::Vec4f, zero_rgba(g))],
            |body| {
                let i = f(g, "to-float", body.iteration());
                let tap = premultiplied_tap(g, texture, at(i), edges);
                body.set("sum", g.op("add", (body.state("sum"), tap)));
            },
        )
        .get("sum");
    let pairing = pairing_of(g, &edge_mode);
    let odd = f(
        g,
        "sub",
        (
            run,
            f(g, "mul", (f(g, "floor", f(g, "div", (run, 2.0))), 2.0)),
        ),
    );
    let singles = g.repeat(
        f(
            g,
            "add",
            (
                f(g, "mul", (run, f(g, "sub", (1.0, pairing)))),
                f(g, "mul", (odd, pairing)),
            ),
        ),
        vec![RepeatItem::new("sum", WgslType::Vec4f, zero_rgba(g))],
        |body| {
            let i = f(g, "to-float", body.iteration());
            // With pairs, the one pixel left over is the run's last.
            let index = f(
                g,
                "add",
                (i, f(g, "mul", (pairing, f(g, "sub", (run, 1.0))))),
            );
            let tap = stored_tap(g, texture, at(index), edges);
            body.set("sum", g.op("add", (body.state("sum"), tap)));
        },
    );
    let pairs = g
        .repeat(
            f(g, "mul", (f(g, "floor", f(g, "div", (run, 2.0))), pairing)),
            vec![RepeatItem::new("sum", WgslType::Vec4f, singles.get("sum"))],
            |body| {
                let q = f(g, "to-float", body.iteration());
                // One sample between the two pixels is their mean.
                let middle = f(g, "add", (f(g, "mul", (q, 2.0)), 0.5));
                let pair = g.op("mul", (stored_tap(g, texture, at(middle), edges), 2.0));
                body.set("sum", g.op("add", (body.state("sum"), pair)));
            },
        )
        .get("sum");
    let sum = g
        .match_on(&paired)
        .case(0, plain)
        .case(1, pairs)
        .add()
        .first();
    g.output(
        "color",
        f(g, "div", (sum, run)),
        Output::new(WgslType::Vec4f).label("Color"),
    );
}

/// The second pass: the box's runs from the copy, and its ends from the picture.
pub fn build_box_1d(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let direction = g.input(
        "direction",
        Input::new(WgslType::Vec2f)
            .label("Direction")
            .default(InputValue::vector(&[0.0, 0.0])),
    );
    let radius = g.input(
        "radius",
        Input::new(WgslType::F32)
            .label("Radius")
            .default(0.0)
            .min(0.0),
    );
    let edge_mode = edges(g);
    let edges = edge_mode.value();
    let premultiplied = g.enum_input("premultiplied", Input::toggle(false).label("Premultiplied"));
    let paired = g.enum_input("paired", Input::toggle(false).label("Paired"));
    let runs = g.input("runs", Input::new(WgslType::Texture).label("Runs"));
    let run = g.input(
        "run",
        Input::new(WgslType::F32).label("Run").default(1.0).min(1.0),
    );
    // Taps are a pixel apart until the radius needs more than a repeat zone's iterations, but a
    // box made of runs is always whole.
    let (stride, taps) = g.frame(
        Frame::new("Spacing")
            .note("One pixel apart, or further once the radius needs more taps than it's given."),
        || {
            let reach = f(
                g,
                "add",
                (
                    super::kernel::MAX_REACH,
                    f(g, "mul", (f(g, "step", (1.5, run)), 1e9)),
                ),
            );
            let stride = f(g, "max", (f(g, "div", (radius, reach)), 1.0));
            let taps = f(g, "div", (f(g, "max", (radius, 0.0)), stride));
            (stride, taps)
        },
    );
    let weight = Weights::new(g, Profile::Box, taps);
    let zero = g.constant(WgslType::F32, 0.0).first();
    let apart = f(g, "step", (stride, 1.0));
    let pairing = g
        .match_on(&edge_mode)
        .case(0, apart)
        .case(1, apart)
        .case(2, apart)
        .case(3, zero)
        .add()
        .first();
    // The box is the whole taps `-n..=n` and the part of the next ones: `m` runs of `run`
    // taps from `first`, the taps left over before and after them, and the part taps.
    let (count, first, after, left, right) = g.frame(
        Frame::new("Runs").note(
            "The runs the box is made of, where the first starts, and the taps left before and after them,\nwith the part tap at each end.",
        ),
        || {
            let whole = f(g, "floor", taps);
            let width = f(g, "add", (f(g, "mul", (whole, 2.0)), 1.0));
            let count = f(
                g,
                "mul",
                (
                    f(g, "step", (1.5, run)),
                    f(g, "floor", f(g, "div", (width, run))),
                ),
            );
            let covered = f(g, "mul", (count, run));
            let spare = f(g, "sub", (width, covered));
            let before = f(g, "floor", f(g, "div", (spare, 2.0)));
            let first = f(g, "sub", (before, whole));
            let after = f(g, "add", (first, covered));
            let part = f(g, "ceil", f(g, "sub", (taps, whole)));
            (
                count,
                first,
                after,
                f(g, "add", (before, part)),
                f(g, "add", (f(g, "sub", (spare, before)), part)),
            )
        },
    );
    let size = resolution(g);
    let (axis, extent) = g.frame(
        Frame::new("Axis").note("The axis the box runs along, and the picture's length on it."),
        || {
            let axis = f(g, "abs", f(g, "sign", direction));
            (axis, component_sum(g, f(g, "mul", (size, axis))))
        },
    );
    // The pixel's index along the axis, a whole number: the edge modes fold it.
    let pixel = f(
        g,
        "floor",
        component_sum(g, f(g, "mul", (f(g, "mul", (uv(g), size)), axis))),
    );
    // The runs: each one's mean, from the copy at the pixel it starts at.
    let mean_runs = {
        let negative = f(g, "negate", run);
        let last = f(g, "sub", (extent, 1.0));
        let doubled = f(g, "mul", (extent, 2.0));
        let length = f(g, "add", (extent, run));
        let outside = f(g, "sub", (1.0, axis));
        g.repeat(
            count,
            vec![RepeatItem::new("sum", WgslType::Vec4f, zero_rgba(g))],
            |body| {
                let i = f(g, "to-float", body.iteration());
                let start = f(
                    g,
                    "add",
                    (pixel, f(g, "add", (first, f(g, "mul", (i, run))))),
                );
                let clamped = f(g, "clamp", (start, negative, last));
                let wrapped = f(
                    g,
                    "sub",
                    (
                        start,
                        f(
                            g,
                            "mul",
                            (extent, f(g, "floor", f(g, "div", (start, extent)))),
                        ),
                    ),
                );
                // The run read the other way round starts at the far end of its reflection.
                let reflected = {
                    let turn = f(
                        g,
                        "sub",
                        (
                            start,
                            f(
                                g,
                                "mul",
                                (doubled, f(g, "floor", f(g, "div", (start, doubled)))),
                            ),
                        ),
                    );
                    let beyond = f(g, "step", (extent, turn));
                    let across = f(
                        g,
                        "step",
                        (f(g, "add", (f(g, "sub", (doubled, run)), 1.0)), turn),
                    );
                    let folded = f(
                        g,
                        "mix",
                        (
                            f(g, "sub", (f(g, "sub", (doubled, turn)), run)),
                            f(g, "sub", (turn, doubled)),
                            across,
                        ),
                    );
                    f(g, "mix", (turn, folded, beyond))
                };
                let texel = g
                    .match_on(&edge_mode)
                    .case(0, clamped)
                    .case(1, wrapped)
                    .case(2, reflected)
                    .case(3, clamped)
                    .add()
                    .first();
                let one = g.constant(WgslType::F32, 1.0).first();
                let inside = f(
                    g,
                    "mul",
                    (f(g, "step", (negative, start)), f(g, "step", (start, last))),
                );
                let present = g
                    .match_on(&edge_mode)
                    .case(0, one)
                    .case(1, one)
                    .case(2, one)
                    .case(3, inside)
                    .add()
                    .first();
                let along = f(
                    g,
                    "div",
                    (f(g, "add", (f(g, "add", (texel, run)), 0.5)), length),
                );
                let at = f(
                    g,
                    "add",
                    (f(g, "mul", (uv(g), outside)), f(g, "mul", (axis, along))),
                );
                // The copy's texels are read as they are: the closest one, which a linear
                // sample at its centre is as well.
                let mean = g.op("sample-texture", (runs, at, 1, 0, 0)).out("color");
                let share = f(g, "mul", (run, present));
                body.set(
                    "sum",
                    g.op("add", (body.state("sum"), g.op("mul", (mean, share)))),
                );
            },
        )
        .get("sum")
    };
    let covered_total = f(g, "mul", (count, run));
    // The taps at an end: `start` and the ones beyond it, a pixel (a stride) apart, `direction`
    // away from the picture's pixel, as many as `taps`; singles, or two to a sample.
    let end = |tap: &dyn Fn(Ref) -> Ref,
               pairing: Option<Ref>,
               start: Ref,
               sign: f64,
               taps: Ref,
               sum: Ref,
               total: Ref|
     -> (Ref, Ref) {
        let single_count = match pairing {
            Some(pairing) => f(g, "mul", (taps, f(g, "sub", (1.0, pairing)))),
            None => taps,
        };
        let singles = g.repeat(
            single_count,
            vec![
                RepeatItem::new("sum", WgslType::Vec4f, sum),
                RepeatItem::new("total", WgslType::F32, total),
            ],
            |body| {
                let i = f(g, "to-float", body.iteration());
                let j = f(g, "add", (start, f(g, "mul", (i, sign))));
                let at = f(
                    g,
                    "add",
                    (uv(g), f(g, "mul", (direction, f(g, "mul", (j, stride))))),
                );
                let w = weight.at(g, j);
                body.set(
                    "sum",
                    g.op("add", (body.state("sum"), g.op("mul", (tap(at), w)))),
                );
                body.set("total", g.op("add", (body.state("total"), w)));
            },
        );
        let Some(pairing) = pairing else {
            return (singles.get("sum"), singles.get("total"));
        };
        let pairs = g.repeat(
            f(g, "mul", (f(g, "ceil", f(g, "mul", (taps, 0.5))), pairing)),
            vec![
                RepeatItem::new("sum", WgslType::Vec4f, singles.get("sum")),
                RepeatItem::new("total", WgslType::F32, singles.get("total")),
            ],
            |body| {
                let i = f(g, "to-float", body.iteration());
                let near = f(g, "add", (start, f(g, "mul", (i, sign * 2.0))));
                let far = f(g, "add", (near, sign));
                let a = weight.at(g, near);
                let b = weight.at(g, far);
                let both = f(g, "add", (a, b));
                // The offset at which a linear sample weights the two taps by a and b.
                let mixed = f(g, "add", (f(g, "mul", (near, a)), f(g, "mul", (far, b))));
                let offset = f(g, "div", (mixed, f(g, "max", (both, 1e-30))));
                let at = f(g, "add", (uv(g), f(g, "mul", (direction, offset))));
                let pair = g.op("mul", (tap(at), both));
                body.set("sum", g.op("add", (body.state("sum"), pair)));
                body.set("total", g.op("add", (body.state("total"), both)));
            },
        );
        (pairs.get("sum"), pairs.get("total"))
    };
    let stored = |at: Ref| stored_tap(g, texture, at, edges);
    let premultiplying = |at: Ref| premultiplied_tap(g, texture, at, edges);
    let before_start = f(g, "sub", (first, 1.0));
    let plain = {
        let (sum, total) = end(
            &premultiplying,
            None,
            before_start,
            -1.0,
            left,
            mean_runs,
            covered_total,
        );
        end(&premultiplying, None, after, 1.0, right, sum, total)
    };
    let pair = {
        let (sum, total) = end(
            &stored,
            Some(pairing),
            before_start,
            -1.0,
            left,
            mean_runs,
            covered_total,
        );
        end(&stored, Some(pairing), after, 1.0, right, sum, total)
    };
    let sum = g
        .match_on(&paired)
        .case(0, plain.0)
        .case(1, pair.0)
        .add()
        .first();
    let total = g
        .match_on(&paired)
        .case(0, plain.1)
        .case(1, pair.1)
        .add()
        .first();
    let stored_colour = f(g, "div", (sum, total));
    let colour = g
        .match_on(&premultiplied)
        .case(0, normalised(g, sum, total))
        .case(1, stored_colour)
        .add()
        .first();
    g.output("color", colour, Output::new(WgslType::Vec4f).label("Color"));
}

/// The run length for a box `pixels` wide each side, along an axis the picture is `source` pixels
/// long: 1 where the box doesn't pay to be made of runs, else near the square root of its width
/// (of half of it where each tap is a read of its own, which the runs' pass has as much of as the
/// second does).
///
/// A run is no longer than the picture, which a mirrored edge needs, nor than a repeat zone's
/// iterations, and the box has no more runs than those.
fn run_length(g: &GroupBuilder<'_>, pixels: Ref, source: Ref, pairing: Option<Ref>) -> Ref {
    let width = f(g, "add", (f(g, "mul", (f(g, "floor", pixels), 2.0)), 1.0));
    let paired = match pairing {
        Some(pairing) => pairing,
        None => g.constant(WgslType::F32, 0.0).first(),
    };
    let share = f(g, "add", (0.5, f(g, "mul", (paired, 0.5))));
    let start = f(
        g,
        "add",
        (
            START_SINGLE,
            f(g, "mul", (paired, START_PAIRED - START_SINGLE)),
        ),
    );
    let ideal = f(g, "round", f(g, "sqrt", f(g, "mul", (width, share))));
    let longest = f(g, "max", (f(g, "min", (source, MOST)), 2.0));
    let run = f(g, "clamp", (ideal, 2.0, longest));
    let pays = f(
        g,
        "mul",
        (
            f(g, "step", (start, pixels)),
            f(g, "step", (width, f(g, "mul", (run, MOST)))),
        ),
    );
    f(
        g,
        "add",
        (1.0, f(g, "mul", (f(g, "sub", (run, 1.0)), pays))),
    )
}

/// The size of the copy of a picture `canvas` texels big, `run` longer along `axis`: a texel
/// where the run is 1, which the second pass doesn't read.
fn copy_size(g: &GroupBuilder<'_>, canvas: Ref, axis: [f64; 2], run: Ref) -> Ref {
    let split = g.op("separate-vector", canvas);
    let (x, y) = (split.out("x"), split.out("y"));
    let made = f(g, "step", (1.5, run));
    let longer = |side: Ref, along: f64| {
        let size = f(g, "add", (side, f(g, "mul", (run, along))));
        f(
            g,
            "add",
            (1.0, f(g, "mul", (f(g, "sub", (size, 1.0)), made))),
        )
    };
    g.vec(
        WgslType::Vec2u,
        (
            g.op("to-uint", longer(x, axis[0])),
            g.op("to-uint", longer(y, axis[1])),
        ),
    )
    .first()
}

/// A texture's size in pixels, whatever pass reads it.
fn size_of(g: &GroupBuilder<'_>, texture: Ref) -> Ref {
    g.node("texture-size")
        .input("texture", texture)
        .input("level", 0.0)
        .add()
        .out("size")
}

pub const BOX_BLUR_AXES: &str = "std-box-blur-axes";

/// The box blur of a picture along x, then along y, as a colour, premultiplied between the passes.
/// Each axis is made of runs where that pays: a copy of the runs and a pass reading them. A
/// radius that varies per pixel can't size a copy, which `Taps` is for.
///
/// A pass's frame values are made from its own size, and the copy's isn't the canvas': what the
/// passes of an axis share is made from the length they all have, the canvas' height for the
/// first axis and the first pass's texture for the second.
pub fn build_axes(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let radius = g.input(
        "radius",
        Input::new(WgslType::Vec2f)
            .label("Radius")
            .default(InputValue::vector(&[0.01, 0.01]))
            .min(0.0),
    );
    let edge_mode = edges(g);
    let edges = edge_mode.value();
    let runs = g.enum_input(
        "runs",
        Input::enumeration(
            [
                Variant::new(0, "Taps"),
                Variant::new(1, "Runs").falls_back_to(0),
            ],
            1,
        )
        .label("Made of"),
    );
    let (canvas, canvas_height) = g.frame(
        Frame::new("Pixels").note(
            "The radius is a fraction of the canvas' height, like UV,\nso any resolution blurs alike: in pixels, per axis.",
        ),
        || {
            let canvas = resolution(g);
            (canvas, g.op("separate-vector", canvas).out("y"))
        },
    );
    let scaled = g.op("separate-vector", radius);
    let step = g.op("separate-vector", g.op("div", (1.0, canvas)));
    let axis_x = g.vec(WgslType::Vec2f, (step.out("x"), 0.0)).first();
    let axis_y = g.vec(WgslType::Vec2f, (0.0, step.out("y"))).first();
    let pixels_x = f(g, "mul", (scaled.out("x"), canvas_height));
    let pixels_y = f(g, "mul", (scaled.out("y"), canvas_height));
    // The passes with a pixel apart each tap: the first reads straight colour, so no pairs.
    let taps = {
        let horizontal = g
            .call(BOX_BLUR_1D)
            .input("texture", texture)
            .input("direction", axis_x)
            .input("radius", pixels_x)
            .input("edges", edges)
            .input("premultiplied", 1.0)
            .add()
            .out("color");
        g.call(BOX_BLUR_1D)
            .input("texture", horizontal)
            .input("direction", axis_y)
            .input("radius", pixels_y)
            .input("edges", edges)
            .input("paired", 1.0)
            .add()
            .out("color")
    };
    let (pixels_run, run_x, copy_x) = g.frame(
        Frame::new("Runs along x").note(
            "The box's radius in pixels, the length of its runs (1 where the box doesn't pay to be made of them) and the size of their copy.",
        ),
        || {
            let length = g.op("separate-vector", size_of(g, texture)).out("x");
            // The first axis reads the picture's pixels one at a time: they are straight.
            let run = run_length(g, pixels_x, length, None);
            (pixels_x, run, copy_size(g, canvas, [1.0, 0.0], run))
        },
    );
    let runs_x = g
        .render_texture(
            vec![RenderItem::new(
                "runs",
                g.call(BOX_RUNS)
                    .input("texture", texture)
                    .input("direction", axis_x)
                    .input("run", run_x)
                    .input("edges", edges)
                    .add()
                    .out("color"),
            )],
            RenderOptions {
                pixels: Some(copy_x.into()),
                ..Default::default()
            },
        )
        .get("runs");
    let horizontal = g
        .call(BOX_BLUR_1D)
        .input("texture", texture)
        .input("direction", axis_x)
        .input("radius", pixels_run)
        .input("edges", edges)
        .input("premultiplied", 1.0)
        .input("run", run_x)
        .input("runs", runs_x)
        .add()
        .out("color");
    let blurred = g
        .render_texture(
            vec![RenderItem::new("horizontal", horizontal)],
            RenderOptions::default(),
        )
        .get("horizontal");
    let (pixels_run_y, run_y, copy_y) = g.frame(
        Frame::new("Runs along y").note("The same along y, from the first pass's texture."),
        || {
            let height = g.op("separate-vector", size_of(g, blurred)).out("y");
            let pixels = f(g, "mul", (scaled.out("y"), height));
            let run = run_length(g, pixels, height, Some(pairing_of(g, &edge_mode)));
            (pixels, run, copy_size(g, canvas, [0.0, 1.0], run))
        },
    );
    let runs_y = g
        .render_texture(
            vec![RenderItem::new(
                "runs",
                g.call(BOX_RUNS)
                    .input("texture", blurred)
                    .input("direction", axis_y)
                    .input("run", run_y)
                    .input("edges", edges)
                    .input("paired", 1.0)
                    .add()
                    .out("color"),
            )],
            RenderOptions {
                pixels: Some(copy_y.into()),
                ..Default::default()
            },
        )
        .get("runs");
    let vertical = g
        .call(BOX_BLUR_1D)
        .input("texture", blurred)
        .input("direction", axis_y)
        .input("radius", pixels_run_y)
        .input("edges", edges)
        .input("paired", 1.0)
        .input("run", run_y)
        .input("runs", runs_y)
        .add()
        .out("color");
    let color = g
        .match_on(&runs)
        .case(0, taps)
        .case(1, vertical)
        .add()
        .first();
    g.output("color", color, Output::new(WgslType::Vec4f).label("Color"));
}
