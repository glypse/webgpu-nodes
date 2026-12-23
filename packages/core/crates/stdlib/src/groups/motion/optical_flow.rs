//! Pyramidal Lucas-Kanade optical flow. Flow textures are rgba16float: the
//! vector in rg (UV units, y up), the confidence in b.

use shader_graph::passes::TextureFormat;
use shader_graph::types::{InputValue, WgslType};
use shader_graph::zones::DEFAULT_MAX_ITERATIONS;

use super::{op1, op2, op3, sample_clamped, vec_of};
use crate::builder::{
    Frame, GroupBuilder, GroupSpec, Input, Operand, Output, Ref, RenderItem, RenderOptions,
    RepeatBody, RepeatItem,
};
use crate::groups::helpers::{compare, resolution, uv};

const SAMPLE_CUBIC: &str = "std-sample-cubic";
pub const LUCAS_KANADE_STEP: &str = "std-lucas-kanade-step";

/// The most taps on either side of a window's centre that a repeat zone's iterations can run.
const MAX_REACH: f64 = ((DEFAULT_MAX_ITERATIONS - 1) / 2) as f64;

/// A window whose determinant is under this fraction of its trace squared has
/// texture along one direction only, or none: it can't tell its motion. A
/// fraction, as the sums shrink with the square of the image's contrast.
const MIN_CONDITION: f64 = 1e-5;

/// The most a step moves a pixel, in pixels of its level.
const MAX_STEP: f64 = 1.0;

/// Scales luma so the products of its gradients keep their precision in half floats.
const GAIN: f64 = 4.0;

fn lucas_kanade_step_body(g: &GroupBuilder<'_>) {
    let previous = g.input(
        "previous",
        Input::new(WgslType::Texture).label("Previous Luma"),
    );
    let current = g.input(
        "current",
        Input::new(WgslType::Texture).label("Current Luma"),
    );
    let flow = g.input("flow", Input::new(WgslType::Texture).label("Flow"));
    let level = g.input(
        "level",
        Input::new(WgslType::I32).label("Level").default(0).min(0.0),
    );
    let window = g.input(
        "window",
        Input::new(WgslType::F32)
            .label("Window")
            .default(5.0)
            .min(0.0),
    );
    let damping = g.input(
        "damping",
        Input::new(WgslType::F32)
            .label("Damping")
            .default(0.0005)
            .min(0.0),
    );
    let mip = op1(g, "to-float", level);

    // The pass is the size of every flow texture it reads.
    let per_pass = || -> (Ref, Ref) {
        let at = uv(g);
        let texel = op2(g, "div", 1.0, resolution(g));
        (at, texel)
    };
    // The pixel's own texel, rows down, rather than filtered 4 loads at a time.
    let pixel = || -> Ref {
        let at = g.op("separate-vector", uv(g));
        let (u, v) = (at.out("x"), at.out("y"));
        let size = g.op("separate-vector", resolution(g));
        let (width, height) = (size.out("x"), size.out("y"));
        let scaled_u = op2(g, "mul", u, width);
        let column = op1(g, "floor", scaled_u);
        let x = op1(g, "to-int", column);
        let flipped = op2(g, "sub", 1.0, v);
        let scaled_v = op2(g, "mul", flipped, height);
        let row = op1(g, "floor", scaled_v);
        let y = op1(g, "to-int", row);
        vec_of(g, WgslType::Vec2i, (x, y))
    };
    let texel_at = |texture: Ref, base: Ref, offset: Ref| -> Ref {
        let texel = op2(g, "add", base, offset);
        g.node("load-texel")
            .input("texture", texture)
            .input("texel", texel)
            .input("level", 0)
            .add()
            .first()
    };
    // The flow a step starts from: smoothed, or the errors of a step that the next one's
    // window can't see would grow with every iteration. A binomial 3x3, which four bilinear
    // samples between the texels give: what changes from one pixel to the next is smoothed
    // away entirely.
    let start = || -> Ref {
        let (at, texel) = per_pass();
        let corner = |x: f64, y: f64| -> Ref {
            let half = g
                .constant(WgslType::Vec2f, InputValue::vector(&[x, y]))
                .first();
            let shift = op2(g, "mul", texel, half);
            let point = op2(g, "add", at, shift);
            let split = g.op("separate-vector", sample_clamped(g, flow, point, 0.0));
            vec_of(g, WgslType::Vec2f, (split.out("x"), split.out("y")))
        };
        let above = op2(g, "add", corner(-0.5, 0.5), corner(0.5, 0.5));
        let below = op2(g, "add", corner(-0.5, -0.5), corner(0.5, -0.5));
        let total = op2(g, "add", above, below);
        op2(g, "div", total, 4.0)
    };

    let products = g.frame(
        Frame::new("Products").note(
            "The gradients of the previous frame moved by the flow so far, averaged with\nthe current frame's, and the change in brightness left over. The residual reads the moved\nframe by cubic interpolation. Every pass of a level is the flow's size, its texel one over that size.",
        ),
        || {
            let (at, texel) = per_pass();
            let texel_split = g.op("separate-vector", texel);
            let (step_x, step_y) = (texel_split.out("x"), texel_split.out("y"));
            let scaled = |colour: Ref| -> Ref {
                let split = g.op("separate-vector", colour);
                op2(g, "mul", split.out("x"), GAIN)
            };
            let luma_at = |texture: Ref, point: Ref| -> Ref {
                let colour = sample_clamped(g, texture, point, mip);
                scaled(colour)
            };
            let here = start();
            // The point `sign` steps along (dx, dy), in UV, y up.
            let along = |dx: f64, dy: f64, sign: f64| -> Ref {
                let x: Operand = if dx == 0.0 {
                    Operand::from(0.0)
                } else {
                    op2(g, "mul", step_x, sign * dx).into()
                };
                let y: Operand = if dy == 0.0 {
                    Operand::from(0.0)
                } else {
                    op2(g, "mul", step_y, sign * dy).into()
                };
                let shift = vec_of(g, WgslType::Vec2f, (x, y));
                op2(g, "add", at, shift)
            };
            // The previous frame carried to that point.
            let warped = |dx: f64, dy: f64, sign: f64| -> Ref {
                let point = along(dx, dy, sign);
                let carried = op2(g, "sub", point, here);
                luma_at(previous, carried)
            };
            let slope = |dx: f64, dy: f64| -> Ref {
                let warped_forward = warped(dx, dy, 1.0);
                let warped_back = warped(dx, dy, -1.0);
                let warped_change = op2(g, "sub", warped_forward, warped_back);
                let current_forward_at = along(dx, dy, 1.0);
                let current_forward = luma_at(current, current_forward_at);
                let current_back_at = along(dx, dy, -1.0);
                let current_back = luma_at(current, current_back_at);
                let current_change = op2(g, "sub", current_forward, current_back);
                let sum = op2(g, "add", warped_change, current_change);
                op2(g, "div", sum, 4.0)
            };
            // What the flow takes from outside the frame has nothing to match: it counts for nothing,
            // or its errors would spread inwards with every iteration.
            let from = op2(g, "sub", at, here);
            let from_split = g.op("separate-vector", from);
            let within = |t: Ref| -> Ref {
                let above_zero = op2(g, "step", 0.0, t);
                let below_one = op2(g, "step", t, 1.0);
                op2(g, "mul", above_zero, below_one)
            };
            let inside_x = within(from_split.out("x"));
            let inside_y = within(from_split.out("y"));
            let inside = op2(g, "mul", inside_x, inside_y);
            let x_slope = slope(1.0, 0.0);
            let gx = op2(g, "mul", x_slope, inside);
            let y_slope = slope(0.0, 1.0);
            let gy = op2(g, "mul", y_slope, inside);
            // The one value the update is the residual of, read without the flattening of bilinear reads.
            let moved_uv = op2(g, "sub", at, here);
            let cubic = g
                .call(SAMPLE_CUBIC)
                .input("texture", previous)
                .input("uv", moved_uv)
                .input("level", level)
                .add()
                .out("color");
            let centre = scaled(cubic);
            let current_here = luma_at(current, at);
            let residual = op2(g, "sub", current_here, centre);
            let dt = op2(g, "mul", residual, inside);

            let value = vec_of(g, WgslType::Vec4f, (gx, gy, dt, 1.0));
            g.render_texture(
                vec![RenderItem::new("g", value).format(TextureFormat::Rgba16Float)],
                RenderOptions {
                    like: Some(flow.into()),
                    ..Default::default()
                },
            )
            .get("g")
        },
    );

    // What the window sums at a texel, formed from its gradients here rather than
    // by the products pass, which would have to write, and this one read, twice as much.
    let products_at = |base: Ref, offset: Ref| -> (Ref, Ref) {
        let gradients = g.op("separate-vector", texel_at(products, base, offset));
        let (gx, gy, dt) = (gradients.out("x"), gradients.out("y"), gradients.out("z"));
        let gx_sq = op2(g, "mul", gx, gx);
        let gx_gy = op2(g, "mul", gx, gy);
        let gy_sq = op2(g, "mul", gy, gy);
        let a = vec_of(g, WgslType::Vec4f, (gx_sq, gx_gy, gy_sq, dt));
        let gx_dt = op2(g, "mul", gx, dt);
        let gy_dt = op2(g, "mul", gy, dt);
        let b = vec_of(g, WgslType::Vec4f, (gx_dt, gy_dt, gx, gy));
        (a, b)
    };

    // A tent of `window` pixels along x: taps a pixel apart, read at their own
    // texels. A box would turn some frequencies of the flow's errors around, which
    // iterating then amplifies. A window past what a repeat zone can run is cut to it.
    let window_mean = |sample: &dyn Fn(Ref, Ref) -> (Ref, Ref)| -> (Ref, Ref) {
        let base = pixel();
        let radius = op2(g, "min", window, MAX_REACH);
        let reach = op1(g, "ceil", radius);
        let doubled = op2(g, "mul", reach, 2.0);
        let count = op2(g, "add", doubled, 1.0);
        let zero_a = g.constant(WgslType::Vec4f, 0.0);
        let zero_b = g.constant(WgslType::Vec4f, 0.0);
        let zone = g.repeat(
            count,
            vec![
                RepeatItem::new("a", WgslType::Vec4f, zero_a),
                RepeatItem::new("b", WgslType::Vec4f, zero_b),
                RepeatItem::new("total", WgslType::F32, 0.0),
            ],
            |body: &RepeatBody<'_>| {
                let iteration = op1(g, "to-float", body.iteration());
                let k = op2(g, "sub", iteration, reach);
                let step = op1(g, "to-int", k);
                let offset = vec_of(g, WgslType::Vec2i, (step, 0.0));
                let weight = {
                    let radius_plus = op2(g, "add", radius, 1.0);
                    let distance = op1(g, "abs", k);
                    let difference = op2(g, "sub", radius_plus, distance);
                    op2(g, "max", difference, 0.0)
                };
                let (a_sample, b_sample) = sample(base, offset);
                let a_weighted = op2(g, "mul", a_sample, weight);
                let a_next = op2(g, "add", body.state("a"), a_weighted);
                let b_weighted = op2(g, "mul", b_sample, weight);
                let b_next = op2(g, "add", body.state("b"), b_weighted);
                let total_next = op2(g, "add", body.state("total"), weight);
                body.set("a", a_next);
                body.set("b", b_next);
                body.set("total", total_next);
            },
        );
        let (a, b, total) = (zone.get("a"), zone.get("b"), zone.get("total"));
        (op2(g, "div", a, total), op2(g, "div", b, total))
    };

    let across = g.frame(
        Frame::new("Window means").note(
            "A tent of `window` pixels at the level: along x here, along y in the solve,\nwhich reads these rows itself rather than have a pass of its own write the result.",
        ),
        || {
            let (a, b) = window_mean(&products_at);
            let rendered = g.render_texture(
                vec![
                    RenderItem::new("a", a).format(TextureFormat::Rgba16Float),
                    RenderItem::new("b", b).format(TextureFormat::Rgba16Float),
                ],
                RenderOptions {
                    like: Some(flow.into()),
                    ..Default::default()
                },
            );
            (rendered.get("a"), rendered.get("b"))
        },
    );

    // The same tent along y, over rows that filter: two rows at a time, by one linear sample
    // between them, nearer to the one that weighs more.
    let paired_mean = |rows: (Ref, Ref)| -> (Ref, Ref) {
        let (at, texel) = per_pass();
        let texel_split = g.op("separate-vector", texel);
        let step_y = texel_split.out("y");
        let radius = op2(g, "min", window, MAX_REACH);
        let reach = op1(g, "ceil", radius);
        let count = op2(g, "add", reach, 1.0);
        let zero_a = g.constant(WgslType::Vec4f, 0.0);
        let zero_b = g.constant(WgslType::Vec4f, 0.0);
        let zone = g.repeat(
            count,
            vec![
                RepeatItem::new("a", WgslType::Vec4f, zero_a),
                RepeatItem::new("b", WgslType::Vec4f, zero_b),
                RepeatItem::new("total", WgslType::F32, 0.0),
            ],
            |body: &RepeatBody<'_>| {
                let iteration = op1(g, "to-float", body.iteration());
                let twice = op2(g, "mul", iteration, 2.0);
                let first = op2(g, "sub", twice, reach);
                let second = op2(g, "add", first, 1.0);
                let weight = |k: Ref| -> Ref {
                    let radius_plus = op2(g, "add", radius, 1.0);
                    let distance = op1(g, "abs", k);
                    let difference = op2(g, "sub", radius_plus, distance);
                    op2(g, "max", difference, 0.0)
                };
                let near = weight(first);
                // The last pair's second row is past the window.
                let within = op2(g, "step", second, reach);
                let far = op2(g, "mul", weight(second), within);
                let both = op2(g, "add", near, far);
                let guarded = op2(g, "max", both, 1e-6);
                let part = op2(g, "div", far, guarded);
                let rows_down = op2(g, "add", first, part);
                let up = op2(g, "mul", rows_down, step_y);
                let y = op2(g, "sub", 0.0, up);
                let shift = vec_of(g, WgslType::Vec2f, (0.0, y));
                let point = op2(g, "add", at, shift);
                let a_sample = sample_clamped(g, rows.0, point, 0.0);
                let b_sample = sample_clamped(g, rows.1, point, 0.0);
                let a_weighted = op2(g, "mul", a_sample, both);
                let a_next = op2(g, "add", body.state("a"), a_weighted);
                let b_weighted = op2(g, "mul", b_sample, both);
                let b_next = op2(g, "add", body.state("b"), b_weighted);
                let total_next = op2(g, "add", body.state("total"), both);
                body.set("a", a_next);
                body.set("b", b_next);
                body.set("total", total_next);
            },
        );
        let (a, b, total) = (zone.get("a"), zone.get("b"), zone.get("total"));
        (op2(g, "div", a, total), op2(g, "div", b, total))
    };

    let solved = g.frame(
        Frame::new("Solve").note(
            "(Σ∇∇ᵀ) d = -Σ∇·It for the step d in pixels, y up, about the window's means, so\nan offset of brightness counts for nothing. Damping keeps the flow where there's less\ntexture than noise. Confidence is the smaller eigenvalue.",
        ),
        || {
            let (_, texel) = per_pass();
            let (sum_a, sum_b) = paired_mean(across);
            let a = g.op("separate-vector", sum_a);
            let (xx, xy, yy, t) = (a.out("x"), a.out("y"), a.out("z"), a.out("w"));
            let b = g.op("separate-vector", sum_b);
            let (xt, yt, x, y) = (b.out("x"), b.out("y"), b.out("z"), b.out("w"));
            let covariance = |mean: Ref, p: Ref, q: Ref| -> Ref {
                let product = op2(g, "mul", p, q);
                op2(g, "sub", mean, product)
            };
            let damped = op2(g, "mul", damping, GAIN * GAIN);
            let sxx_raw = covariance(xx, x, x);
            let sxx = op2(g, "add", sxx_raw, damped);
            let syy_raw = covariance(yy, y, y);
            let syy = op2(g, "add", syy_raw, damped);
            let sxy = covariance(xy, x, y);
            let sxt = covariance(xt, x, t);
            let syt = covariance(yt, y, t);
            let sxx_syy = op2(g, "mul", sxx, syy);
            let sxy_sq = op2(g, "mul", sxy, sxy);
            let det = op2(g, "sub", sxx_syy, sxy_sq);
            let trace = op2(g, "add", sxx, syy);
            let trace_sq = op2(g, "mul", trace, trace);
            let threshold = op2(g, "mul", trace_sq, MIN_CONDITION);
            let solvable = compare(g, det, threshold, ">");
            let safe = op3(g, "switch", solvable, 1.0, det);
            let dx_a = op2(g, "mul", syy, sxt);
            let dx_b = op2(g, "mul", sxy, syt);
            let dx_num = op2(g, "sub", dx_a, dx_b);
            let dx_quot = op2(g, "div", dx_num, safe);
            let dx = op1(g, "negate", dx_quot);
            let dy_a = op2(g, "mul", sxx, syt);
            let dy_b = op2(g, "mul", sxy, sxt);
            let dy_num = op2(g, "sub", dy_a, dy_b);
            let dy_quot = op2(g, "div", dy_num, safe);
            let dy = op1(g, "negate", dy_quot);
            // A step longer than the window can see is a guess: its errors would grow from one
            // iteration to the next. The pyramid leaves each level less than this to find.
            let pixels = vec_of(g, WgslType::Vec2f, (dx, dy));
            let pixels_length = op1(g, "length", pixels);
            let guarded = op2(g, "max", pixels_length, 1e-6);
            let ratio = op2(g, "div", MAX_STEP, guarded);
            let capped = op2(g, "min", ratio, 1.0);
            let limited = op2(g, "mul", pixels, capped);
            let step = op2(g, "mul", limited, texel);
            let start_here = start();
            let zero = g.constant(WgslType::Vec2f, 0.0).first();
            let guarded_step = op3(g, "switch", solvable, zero, step);
            let moved = op2(g, "add", start_here, guarded_step);
            let trace_squared = op2(g, "mul", trace, trace);
            let four_det = op2(g, "mul", det, 4.0);
            let discriminant = op2(g, "sub", trace_squared, four_det);
            let non_negative = op2(g, "max", discriminant, 0.0);
            let spread = op1(g, "sqrt", non_negative);
            let moved_split = g.op("separate-vector", moved);
            let (mx, my) = (moved_split.out("x"), moved_split.out("y"));
            let trace_less = op2(g, "sub", trace, spread);
            let halved = op2(g, "div", trace_less, 2.0);
            let smaller = op2(g, "sub", halved, damped);
            let scaled_smaller = op2(g, "div", smaller, GAIN * GAIN);
            let confidence = op2(g, "max", scaled_smaller, 0.0);
            let value = vec_of(g, WgslType::Vec4f, (mx, my, confidence, 1.0));
            g.render_texture(
                vec![RenderItem::new("flow", value).format(TextureFormat::Rgba16Float)],
                RenderOptions {
                    like: Some(flow.into()),
                    ..Default::default()
                },
            )
            .get("flow")
        },
    );
    g.output("flow", solved, Output::inferred().label("Flow"));
}

pub fn all() -> Vec<GroupSpec> {
    vec![
        GroupSpec::new(
            LUCAS_KANADE_STEP,
            "Lucas-Kanade Step",
            "texture",
            &["previous", "current", "flow", "level", "window", "damping"],
            &["flow"],
            lucas_kanade_step_body,
        )
        .helper(&["Motion"]),
    ]
}
