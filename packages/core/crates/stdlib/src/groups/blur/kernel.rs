//! Blur kernels: a weighted sum of a texture's pixels, along a direction for
//! the one-dimensional ones a separable blur runs once per axis, or over a
//! rectangle for the two-dimensional ones.

use shader_graph::types::{InputValue, WgslType};
use shader_graph::zones::DEFAULT_MAX_ITERATIONS;

use crate::builder::{
    EnumRef, Frame, GroupBuilder, GroupSpec, Input, Operand, Output, Ref, RepeatItem,
};
use crate::groups::helpers::{edge_mode, uv};

pub const GAUSSIAN_BLUR_1D: &str = "std-gaussian-blur-1d";
pub const BOX_BLUR_1D: &str = "std-box-blur-1d";
pub const GAUSSIAN_BLUR_2D: &str = "std-gaussian-blur-2d";
pub const BOX_BLUR_2D: &str = "std-box-blur-2d";

/// The most taps on either side of the centre a repeat zone's iterations can run.
pub(super) const MAX_REACH: f64 = ((DEFAULT_MAX_ITERATIONS - 1) / 2) as f64;

/// The edge modes a blur reads its taps with.
pub fn edges(g: &GroupBuilder<'_>) -> EnumRef {
    edge_mode(g)
}

#[derive(Clone, Copy)]
pub enum Profile {
    Gaussian,
    Box,
}

/// The weight of each tap of a kernel, its constants computed once per kernel.
#[derive(Clone, Copy)]
pub(super) enum Weights {
    Gaussian {
        negative_two_variance: Ref,
        floor: Ref,
    },
    Box {
        reach: Ref,
    },
}

impl Weights {
    /// Three standard deviations reach the radius, where weights fall to about
    /// 1%. The floor lowers them to reach 0 one tap past it, or each tap the
    /// kernel gains would show as a step where the radius varies.
    pub(super) fn new(g: &GroupBuilder<'_>, profile: Profile, taps: Ref) -> Self {
        match profile {
            Profile::Gaussian => g.frame(
                Frame::new("Spread")
                    .note("σ = radius / 3, as 2σ², and the weight one tap past the radius."),
                || {
                    let sigma = g.op("max", (g.op("div", (taps, 3.0)), 0.0001)).first();
                    let variance = g.op("mul", (sigma, sigma)).first();
                    let two_variance = g.op("mul", (variance, 2.0)).first();
                    // Negated once here rather than per tap: IEEE negation is
                    // exact, so x / -y is -(x / y) to the bit.
                    let negative_two_variance = g.op("negate", two_variance).first();
                    let past = g.op("add", (taps, 1.0)).first();
                    let squared = g.op("mul", (past, past)).first();
                    let falloff = g.op("div", (squared, negative_two_variance)).first();
                    let floor = g.op("exp", falloff).first();
                    Self::Gaussian {
                        negative_two_variance,
                        floor,
                    }
                },
            ),
            // Equal weights out to the radius, the outermost taps weighted by its
            // fraction, so a radius growing smoothly blurs smoothly.
            Profile::Box => Self::Box {
                reach: g.op("add", (taps, 1.0)).first(),
            },
        }
    }

    /// The weight of tap `k`, a signed tap index.
    pub(super) fn at(self, g: &GroupBuilder<'_>, k: Ref) -> Ref {
        match self {
            Self::Gaussian {
                negative_two_variance,
                floor,
            } => {
                let squared = g.op("mul", (k, k)).first();
                let falloff = g.op("div", (squared, negative_two_variance)).first();
                let weight = g.op("exp", falloff).first();
                g.op("max", (g.op("sub", (weight, floor)), 0.0)).first()
            }
            Self::Box { reach } => g
                .op("clamp", (g.op("sub", (reach, g.op("abs", k))), 0.0, 1.0))
                .first(),
        }
    }
}

#[derive(Clone, Copy)]
struct Spacing {
    stride: Ref,
    taps: Ref,
}

/// The spacing of a kernel's taps, in pixels, and its radius counted in taps.
/// Taps are a pixel apart until the radius outgrows `reach`, then spread out
/// evenly, so the kernel stays whole and changes smoothly with the radius.
fn tap_spacing(g: &GroupBuilder<'_>, radius: Ref, reach: f64) -> Spacing {
    g.frame(
        Frame::new("Spacing")
            .note("One pixel apart, or further once the radius needs more taps than it's given."),
        || {
            let stride = g.op("max", (g.op("div", (radius, reach)), 1.0)).first();
            let taps = g.op("div", (g.op("max", (radius, 0.0)), stride)).first();
            Spacing { stride, taps }
        },
    )
}

/// `texture`'s colour at `at`, as stored. A literal edge mode lets the sampler be picked at
/// compile time; a varying one binds all three samplers.
pub(super) fn stored_tap(
    g: &GroupBuilder<'_>,
    texture: Ref,
    at: Ref,
    edges: impl Into<Operand>,
) -> Ref {
    g.op("sample-texture", (texture, at, 0, edges, 0))
        .out("color")
}

/// `texture`'s colour at `at`, premultiplied by its alpha: else transparent
/// pixels would darken their neighbours.
pub(super) fn premultiplied_tap(
    g: &GroupBuilder<'_>,
    texture: Ref,
    at: Ref,
    edges: impl Into<Operand>,
) -> Ref {
    let color = stored_tap(g, texture, at, edges);
    let split = g.op("separate-vector", color);
    let alpha = split.out("w");
    g.vec(
        WgslType::Vec4f,
        (
            g.op("mul", (split.out("x"), alpha)),
            g.op("mul", (split.out("y"), alpha)),
            g.op("mul", (split.out("z"), alpha)),
            alpha,
        ),
    )
    .first()
}

/// The straight colour of a premultiplied sum of taps weighing `total`.
pub(super) fn normalised(g: &GroupBuilder<'_>, sum: Ref, total: Ref) -> Ref {
    g.frame(
        Frame::new("Normalised")
            .note("The sum over the weights' sum, its colour divided by its alpha again."),
        || {
            let split = g.op("separate-vector", g.op("div", (sum, total)));
            let alpha = split.out("w");
            let straight = |c: Ref| g.op("div", (c, alpha)).first();
            g.vec(
                WgslType::Vec4f,
                (
                    straight(split.out("x")),
                    straight(split.out("y")),
                    straight(split.out("z")),
                    alpha,
                ),
            )
            .first()
        },
    )
}

/// The colour of a kernel's sum of taps over `total`: straight, or premultiplied
/// for a pass whose output another pass reads.
fn output_colour(g: &GroupBuilder<'_>, premultiplied: &EnumRef, sum: Ref, total: Ref) -> Ref {
    let stored = g.op("div", (sum, total)).first();
    g.match_on(premultiplied)
        .case(0, normalised(g, sum, total))
        .case(1, stored)
        .add()
        .first()
}

/// Taps `-n..=n` along `direction` (one pixel in UV apart, scaled by the
/// stride), `n` the taps' reach rounded up.
///
/// `premultiplied` makes the output premultiplied, which a `paired`
/// pass reads as it is. A paired pass pairs the taps outwards from the centre, one sample
/// between each pair, while they are a pixel apart and the edges aren't
/// transparent: a sample at the border would blend in the clamped edge texel,
/// so the transparent taps stay single. Without pairing, a pass reads
/// straight colour and premultiplies each tap.
fn build_1d(g: &GroupBuilder<'_>, profile: Profile) {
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
    let spacing = tap_spacing(g, radius, MAX_REACH);
    let weight = Weights::new(g, profile, spacing.taps);
    let reach = g.op("ceil", spacing.taps).first();
    let zero = g.constant(WgslType::F32, 0.0).first();
    // 1 while the taps are a pixel apart, 0 otherwise, and always 0 for transparent edges.
    let apart = g.op("step", (spacing.stride, 1.0)).first();
    let pairing = g
        .match_on(&edge_mode)
        .case(0, apart)
        .case(1, apart)
        .case(2, apart)
        .case(3, zero)
        .add()
        .first();
    let plain_taps = g.frame(
        Frame::new("Taps")
            .note("One sample per tap along the direction, weighted,\nits colour premultiplied by its alpha."),
        || {
            let taps = g.repeat(
                g.op("add", (g.op("mul", (reach, 2.0)), 1.0)).first(),
                vec![
                    RepeatItem::new("sum", WgslType::Vec4f, g.constant(WgslType::Vec4f, 0.0)),
                    RepeatItem::new("total", WgslType::F32, 0.0),
                ],
                |body| {
                    let k = g.op("sub", (g.op("to-float", body.iteration()), reach)).first();
                    let step = g.op("mul", (k, spacing.stride));
                    let at = g.op("add", (uv(g), g.op("mul", (direction, step)))).first();
                    let w = weight.at(g, k);
                    let tap = g.op("mul", (premultiplied_tap(g, texture, at, edges), w));
                    body.set("sum", g.op("add", (body.state("sum"), tap)));
                    body.set("total", g.op("add", (body.state("total"), w)));
                },
            );
            (taps.get("sum"), taps.get("total"))
        },
    );
    let paired_taps = g.frame(
        Frame::new("Taps").note(
            "One sample per tap along the direction, weighted, from premultiplied colour.\nWhile taps are a pixel apart, each pair of neighbours takes one sample between them.",
        ),
        || {
            let single = g.repeat(
                g.op(
                    "mul",
                    (
                        g.op("add", (g.op("mul", (reach, 2.0)), 1.0)),
                        g.op("sub", (1.0, pairing)),
                    ),
                )
                .first(),
                vec![
                    RepeatItem::new("sum", WgslType::Vec4f, g.constant(WgslType::Vec4f, 0.0)),
                    RepeatItem::new("total", WgslType::F32, 0.0),
                ],
                |body| {
                    let k = g.op("sub", (g.op("to-float", body.iteration()), reach)).first();
                    let step = g.op("mul", (k, spacing.stride));
                    let at = g.op("add", (uv(g), g.op("mul", (direction, step)))).first();
                    let w = weight.at(g, k);
                    let tap = g.op("mul", (stored_tap(g, texture, at, edges), w));
                    body.set("sum", g.op("add", (body.state("sum"), tap)));
                    body.set("total", g.op("add", (body.state("total"), w)));
                },
            );
            // Taps 2j+1 and 2j+2 on each side of the centre. A pair's weights are its taps' own,
            // and the taps on the far side are the same weights, so one sample serves both sides.
            let pairs = g.repeat(
                g.op("mul", (g.op("ceil", g.op("mul", (reach, 0.5))), pairing)).first(),
                vec![
                    RepeatItem::new("sum", WgslType::Vec4f, single.get("sum")),
                    RepeatItem::new("total", WgslType::F32, single.get("total")),
                ],
                |body| {
                    let j = g.op("to-float", body.iteration()).first();
                    let near = g.op("add", (g.op("mul", (j, 2.0)), 1.0)).first();
                    let far = g.op("add", (near, 1.0)).first();
                    let a = weight.at(g, near);
                    let b = weight.at(g, far);
                    let both = g.op("add", (a, b)).first();
                    // The offset at which a linear sample weights the two taps by a and b.
                    // A pair of no weight gets offset 0, with nothing to divide by.
                    let mixed = g.op("add", (g.op("mul", (near, a)), g.op("mul", (far, b))));
                    let offset = g.op("div", (mixed, g.op("max", (both, 1e-30)))).first();
                    let step = g.op("mul", (direction, offset));
                    let forward = g.op("add", (uv(g), step)).first();
                    let backward = g.op("sub", (uv(g), step)).first();
                    let pair = g.op(
                        "add",
                        (
                            stored_tap(g, texture, forward, edges),
                            stored_tap(g, texture, backward, edges),
                        ),
                    );
                    body.set(
                        "sum",
                        g.op("add", (body.state("sum"), g.op("mul", (pair, both)))),
                    );
                    body.set(
                        "total",
                        g.op("add", (body.state("total"), g.op("mul", (both, 2.0)))),
                    );
                },
            );
            // The centre tap, which pairs leave alone, weighted only while they're in use.
            let centre_weight = g.op("mul", (pairing, weight.at(g, zero))).first();
            let centre = g.op("mul", (stored_tap(g, texture, uv(g), edges), centre_weight));
            (
                g.op("add", (pairs.get("sum"), centre)).first(),
                g.op("add", (pairs.get("total"), centre_weight)).first(),
            )
        },
    );
    let sum = g
        .match_on(&paired)
        .case(0, plain_taps.0)
        .case(1, paired_taps.0)
        .add()
        .first();
    let total = g
        .match_on(&paired)
        .case(0, plain_taps.1)
        .case(1, paired_taps.1)
        .add()
        .first();
    g.output(
        "color",
        output_colour(g, &premultiplied, sum, total),
        Output::new(WgslType::Vec4f).label("Color"),
    );
}

pub fn all() -> Vec<GroupSpec> {
    vec![
        GroupSpec::new(
            GAUSSIAN_BLUR_1D,
            "Gaussian Blur 1D",
            "texture",
            &[
                "texture",
                "direction",
                "radius",
                "edges",
                "premultiplied",
                "paired",
            ],
            &["color"],
            |g| build_1d(g, Profile::Gaussian),
        )
        .aliases(&["Gaussian Kernel", "Directional Gaussian Blur"])
        .helper(&["Blur"]),
        GroupSpec::new(
            BOX_BLUR_1D,
            "Box Blur 1D",
            "texture",
            &[
                "texture",
                "direction",
                "radius",
                "edges",
                "premultiplied",
                "paired",
                "runs",
                "run",
            ],
            &["color"],
            super::runs::build_box_1d,
        )
        .aliases(&["Box Kernel", "Mean Filter"])
        .helper(&["Blur"]),
        GroupSpec::new(
            super::runs::BOX_RUNS,
            "Box Runs",
            "texture",
            &["texture", "direction", "run", "edges", "paired"],
            &["color"],
            super::runs::build_runs,
        )
        .aliases(&["Box Mean Runs"])
        .helper(&["Blur"]),
        GroupSpec::new(
            super::runs::BOX_BLUR_AXES,
            "Box Blur Axes",
            "texture",
            &["texture", "radius", "edges", "runs"],
            &["color"],
            super::runs::build_axes,
        )
        .aliases(&["Separable Box Blur"])
        .helper(&["Blur"]),
    ]
}
