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

/// The weight of each tap of a box kernel, its constants computed once per kernel.
#[derive(Clone, Copy)]
pub(super) struct Weights {
    reach: Ref,
}

impl Weights {
    /// Equal weights out to the radius, the outermost taps weighted by its
    /// fraction, so a radius growing smoothly blurs smoothly.
    pub(super) fn new(g: &GroupBuilder<'_>, taps: Ref) -> Self {
        Self {
            reach: g.op("add", (taps, 1.0)).first(),
        }
    }

    /// The weight of tap `k`, a signed tap index.
    pub(super) fn at(self, g: &GroupBuilder<'_>, k: Ref) -> Ref {
        g.op(
            "clamp",
            (g.op("sub", (self.reach, g.op("abs", k))), 0.0, 1.0),
        )
        .first()
    }
}

/// A Gaussian's weights, stepped outwards from the centre by recurrence rather than an `exp` per
/// tap. With `c = 1 / (-2σ²)`, tap `k` weighs `max(exp(c k²) - floor, 0)`, where the floor is the
/// weight one tap past the radius, so the weights reach 0 there. The walk carries `f = exp(c k²)`
/// and `r = exp((2k + 1) c)`: `f` steps by `f r`, `r` by `q = exp(2c)`, from `f = 1` and
/// `r = exp(c)`. A walk from the far edge would start with factors above
/// one and below zero, which overflow or underflow for a radius near zero; from the centre every
/// factor stays at most one.
///
/// The repeat items carry `f` and `a = r - 1`, and `b = q - 1`, so that `a` and `b` keep their
/// digits: a factor rounded to f32 near one would be off by its rounding at every tap, and an
/// error in it grows with the square of the tap count. `f` steps by `f + f a`, `a` by `a + b + a b`.
#[derive(Clone, Copy)]
pub(super) struct Gaussian {
    floor: Ref,
    /// `r - 1` at the centre.
    ratio: Ref,
    /// `q - 1`, the amount `r` steps by.
    step: Ref,
}

impl Gaussian {
    /// Three standard deviations reach the radius. The floor lowers the weights to reach 0 one tap
    /// past it, or each tap the kernel gains would show as a step where the radius varies.
    pub(super) fn new(g: &GroupBuilder<'_>, taps: Ref) -> Self {
        g.frame(
            Frame::new("Spread")
                .note("σ = radius / 3, as 2σ², and the weight one tap past the radius."),
            || {
                let sigma = g.op("max", (g.op("div", (taps, 3.0)), 0.0001)).first();
                let variance = g.op("mul", (sigma, sigma)).first();
                let two_variance = g.op("mul", (variance, 2.0)).first();
                // Negated once here rather than per tap: IEEE negation is
                // exact, so x / -y is -(x / y) to the bit.
                let negative_two_variance = g.op("negate", two_variance).first();
                let c = g.op("div", (1.0, negative_two_variance)).first();
                let past = g.op("add", (taps, 1.0)).first();
                let squared = g.op("mul", (past, past)).first();
                let floor = g.op("exp", g.op("mul", (squared, c))).first();
                let ratio = expm1(g, c);
                // exp(2c) - 1 = e (e + 2) for e = exp(c) - 1: both keep their digits.
                let step = g
                    .op("mul", (ratio, g.op("add", (ratio, 2.0)).first()))
                    .first();
                Self { floor, ratio, step }
            },
        )
    }

    /// `r - 1` at the centre, where the walk starts.
    pub(super) fn start_ratio(self) -> Ref {
        self.ratio
    }

    /// The weight of a tap whose `f` is `f`.
    pub(super) fn weight(self, g: &GroupBuilder<'_>, f: Ref) -> Ref {
        g.op("max", (g.op("sub", (f, self.floor)), 0.0)).first()
    }

    /// `f` and `a = r - 1` one tap further out: `f r` and `r q`, with `r = 1 + a` and `q = 1 + b`.
    pub(super) fn advance(self, g: &GroupBuilder<'_>, f: Ref, a: Ref) -> (Ref, Ref) {
        let next_f = g.op("add", (f, g.op("mul", (f, a)))).first();
        let next_a = g
            .op(
                "add",
                (g.op("add", (a, self.step)), g.op("mul", (a, self.step))),
            )
            .first();
        (next_f, next_a)
    }
}

/// `exp(x) - 1` for `x` at most zero, exact in its digits for a small `x`, where `exp(x) - 1`
/// would lose them. Below 0.1 it is the series `x (1 + x/2 (1 + x/3 (1 + x/4 (1 + x/5))))`; above,
/// `exp(x) - 1`. The series is taken of `x` only below 0.1, so it stays finite for any `x`.
fn expm1(g: &GroupBuilder<'_>, x: Ref) -> Ref {
    let scaled = g.op("mul", (g.op("abs", x).first(), 10.0)).first();
    let large = g.op("floor", g.op("min", (scaled, 1.0)).first()).first();
    let small = g.op("mul", (x, g.op("sub", (1.0, large)).first())).first();
    let mut poly = g
        .op("add", (1.0, g.op("div", (small, 5.0)).first()))
        .first();
    for d in [4.0, 3.0, 2.0] {
        let step = g.op("mul", (g.op("div", (small, d)).first(), poly)).first();
        poly = g.op("add", (1.0, step)).first();
    }
    let series = g.op("mul", (small, poly)).first();
    let exact = g.op("sub", (g.op("exp", x).first(), 1.0)).first();
    let gap = g.op("sub", (exact, series)).first();
    g.op("add", (series, g.op("mul", (large, gap)))).first()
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

/// The taps of a Gaussian walk over `count` iterations, from the centre outwards: iteration `j`
/// takes the taps `j` steps either side of it. The centre is iteration 0, whose two taps are the
/// same one, so each of its samples counts half. `tap` reads the colour at a place.
/// Returns the weighted sum and the total of the weights.
fn walk_taps(
    g: &GroupBuilder<'_>,
    tap: impl Fn(Ref) -> Ref,
    direction: Ref,
    stride: Ref,
    gauss: Gaussian,
    count: Ref,
) -> (Ref, Ref) {
    let taps = g.repeat(
        count,
        vec![
            RepeatItem::new("sum", WgslType::Vec4f, g.constant(WgslType::Vec4f, 0.0)),
            RepeatItem::new("total", WgslType::F32, 0.0),
            RepeatItem::new("f", WgslType::F32, 1.0),
            RepeatItem::new("a", WgslType::F32, gauss.start_ratio()),
        ],
        |body| {
            let j = g.op("to-float", body.iteration()).first();
            let scale = g
                .op("add", (0.5, g.op("mul", (0.5, g.op("min", (j, 1.0))))))
                .first();
            let w = g
                .op("mul", (gauss.weight(g, body.state("f")), scale))
                .first();
            let offset = g.op("mul", (direction, g.op("mul", (j, stride)))).first();
            let forward = tap(g.op("add", (uv(g), offset)).first());
            let backward = tap(g.op("sub", (uv(g), offset)).first());
            let pair = g.op("add", (forward, backward)).first();
            body.set(
                "sum",
                g.op("add", (body.state("sum"), g.op("mul", (pair, w)))),
            );
            body.set(
                "total",
                g.op("add", (body.state("total"), g.op("mul", (w, 2.0)))),
            );
            let (f, a) = gauss.advance(g, body.state("f"), body.state("a"));
            body.set("f", f);
            body.set("a", a);
        },
    );
    (taps.get("sum"), taps.get("total"))
}

/// Taps `-n..=n` along `direction` (one pixel in UV apart, scaled by the
/// stride), `n` the taps' reach rounded up, each weighted by a Gaussian walk
/// out from the centre.
///
/// `premultiplied` makes the output premultiplied, which a `paired`
/// pass reads as it is. A paired pass pairs the taps outwards from the centre, one sample
/// between each pair, while they are a pixel apart and the edges aren't
/// transparent: a sample at the border would blend in the clamped edge texel,
/// so the transparent taps stay single. Without pairing, a pass reads
/// straight colour and premultiplies each tap.
fn build_1d(g: &GroupBuilder<'_>) {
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
    let gauss = Gaussian::new(g, spacing.taps);
    let reach = g.op("ceil", spacing.taps).first();
    let zero = g.constant(WgslType::F32, 0.0).first();
    let one = g.constant(WgslType::F32, 1.0).first();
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
            walk_taps(
                g,
                |at| premultiplied_tap(g, texture, at, edges),
                direction,
                spacing.stride,
                gauss,
                g.op("add", (reach, 1.0)).first(),
            )
        },
    );
    let paired_taps = g.frame(
        Frame::new("Taps").note(
            "One sample per tap along the direction, weighted, from premultiplied colour.\nWhile taps are a pixel apart, each pair of neighbours takes one sample between them.",
        ),
        || {
            let (single_sum, single_total) = walk_taps(
                g,
                |at| stored_tap(g, texture, at, edges),
                direction,
                spacing.stride,
                gauss,
                g.op("mul", (g.op("add", (reach, 1.0)), g.op("sub", (1.0, pairing)))).first(),
            );
            // Taps 2j+1 and 2j+2 on each side of the centre. A pair's weights are its taps' own,
            // and the taps on the far side are the same weights, so one sample serves both sides.
            // The walk is at tap 2j when the iteration starts.
            let pairs = g.repeat(
                g.op("mul", (g.op("ceil", g.op("mul", (reach, 0.5))), pairing)).first(),
                vec![
                    RepeatItem::new("sum", WgslType::Vec4f, single_sum),
                    RepeatItem::new("total", WgslType::F32, single_total),
                    RepeatItem::new("f", WgslType::F32, 1.0),
                    RepeatItem::new("a", WgslType::F32, gauss.start_ratio()),
                ],
                |body| {
                    let j = g.op("to-float", body.iteration()).first();
                    let near = g.op("add", (g.op("mul", (j, 2.0)), 1.0)).first();
                    let far = g.op("add", (near, 1.0)).first();
                    let (f_near, a_near) =
                        gauss.advance(g, body.state("f"), body.state("a"));
                    let (f_far, a_far) = gauss.advance(g, f_near, a_near);
                    let a = gauss.weight(g, f_near);
                    let b = gauss.weight(g, f_far);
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
                    body.set("f", f_far);
                    body.set("a", a_far);
                },
            );
            // The centre tap, which pairs leave alone, weighted only while they're in use.
            let centre_weight = g.op("mul", (pairing, gauss.weight(g, one))).first();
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
            build_1d,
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
